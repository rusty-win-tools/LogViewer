use crate::{
    filter::{Detail, Filter, Preview, Query},
    lines::{Index, Stream},
    source::{Source, Stamp},
};
use anyhow::{Context, Result, ensure};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

pub const PAGE_ROWS: u64 = 128;

#[derive(Default)]
pub struct Page {
    pub rows: Vec<Preview>,
    pub detail: Option<Arc<Detail>>,
}

#[derive(Default)]
pub struct Snapshot {
    pub generation: u64,
    pub stamp: Option<Arc<Stamp>>,
    pub first: u64,
    pub page: Arc<Page>,
}

pub struct Log {
    path: PathBuf,
    source: Option<Source>,
    stream: Stream,
    target: Option<u64>,
    cached_page: Option<(u64, Arc<Page>)>,
    pub filter: Filter,
    pub index: Index,
    pub selected: u64,
    pub follow: bool,
    pub paused: bool,
    pub notice: Option<String>,
}

impl Log {
    pub fn open(path: PathBuf) -> Result<Self> {
        let source = Source::open(&path)?;
        Ok(Self {
            path,
            source: Some(source),
            stream: Stream::new(),
            target: None,
            cached_page: None,
            filter: Filter::compile(&Query::default()).map_err(anyhow::Error::msg)?,
            index: Index::default(),
            selected: 0,
            follow: true,
            paused: false,
            notice: None,
        })
    }

    pub fn position(&self) -> u64 {
        self.stream.position
    }

    pub fn scanning(&self) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| self.position() < source.stamp.len)
    }

    fn reset(&mut self) {
        self.stream = Stream::new();
        self.index = Index::default();
        self.target = None;
        self.cached_page = None;
        self.selected = 0;
    }

    pub fn set_filter(&mut self, query: Query) -> Result<()> {
        ensure!(
            query.text.chars().count() <= 512,
            "Filters are limited to 512 characters."
        );
        self.filter = Filter::compile(&query).map_err(anyhow::Error::msg)?;
        self.reset();
        Ok(())
    }

    pub fn poll(&mut self, force: bool, generation: &mut u64) -> Result<bool> {
        if !force && self.paused {
            return Ok(false);
        }
        let next = match Source::open(&self.path) {
            Ok(next) => next,
            Err(error) => {
                // Release the old handle so a rotate-and-recreate writer can reuse the path.
                self.source = None;
                self.reset();
                return Err(error).context("Log unavailable. Resume or refresh to retry.");
            }
        };
        if let Some(previous) = &self.source
            && previous.stamp.still_matches(&next.file)?
        {
            if force {
                self.reset();
            } else if next.stamp.len == previous.stamp.len {
                return Ok(false);
            } else {
                self.index.retract_pending();
                self.cached_page = None;
            }
        } else {
            *generation += 1;
            self.reset();
            self.notice = Some(
                "Log replaced or truncated. Reading from line 1; bookmarks are unchanged.".into(),
            );
        }
        self.source = Some(next);
        Ok(true)
    }

    pub fn jump(&mut self, number: u64) {
        self.follow = false;
        self.target = Some(number);
    }

    pub fn select(&mut self, ordinal: u64) {
        self.follow = false;
        self.target = None;
        self.selected = ordinal;
    }

    pub fn follow_latest(&mut self) {
        self.target = None;
        self.follow = true;
    }

    // Keep each pipe request bounded so pause, navigation and close can interrupt a large scan.
    pub fn advance(&mut self) -> Result<()> {
        let source = self.source.as_ref().context("Refresh to reopen the log.")?;
        let start = Instant::now();
        for _ in 0..16 {
            if self.stream.position == source.stamp.len {
                break;
            }
            self.stream.step(&source.file, source.stamp.len, |line| {
                self.index.push(line.span, self.filter.matches(line))
            })?;
            if start.elapsed() >= Duration::from_millis(35) {
                break;
            }
        }
        let last = self.index.count.saturating_sub(1);
        self.selected = if self.follow {
            last
        } else {
            self.selected.min(last)
        };
        if let Some(number) = self.target
            && (number <= self.index.lines || !self.scanning())
        {
            self.target = None;
            if let Some(ordinal) = self.index.ordinal(number) {
                self.selected = ordinal;
            } else {
                self.notice = Some(if number == 0 || number > self.index.lines {
                    format!(
                        "Line {number} is outside the log ({} lines).",
                        self.index.lines
                    )
                } else {
                    format!("Line {number} is hidden by your filters.")
                });
            }
        }
        Ok(())
    }

    pub fn snapshot(&mut self, generation: u64) -> Result<Snapshot> {
        let source = self.source.as_ref().context("Refresh to reopen the log.")?;
        ensure!(
            source.stamp.still_matches(&source.file)?,
            "Source changed while indexing. Refresh to rebuild the index."
        );
        let first = self.selected / PAGE_ROWS * PAGE_ROWS;
        let end = (first + PAGE_ROWS).min(self.index.count);
        if let Some((selected, page)) = &self.cached_page
            && *selected == self.selected
            && first + page.rows.len() as u64 == end
        {
            return Ok(Snapshot {
                generation,
                stamp: Some(source.stamp.clone()),
                first,
                page: page.clone(),
            });
        }
        let mut page = Page::default();
        self.index.visit(&source.file, first..end, |number, line| {
            let row = self.filter.preview(number, line);
            if first + page.rows.len() as u64 == self.selected {
                page.detail = Some(Arc::new(Detail::new(&row, line)));
            }
            page.rows.push(row);
        })?;
        let page = Arc::new(page);
        self.cached_page = Some((self.selected, page.clone()));
        Ok(Snapshot {
            generation,
            stamp: Some(source.stamp.clone()),
            first,
            page,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bookmarks::Bookmarks, filter::Severity, fixture::Fixture};
    use std::{
        fs::{self, OpenOptions},
        io::Write,
    };

    #[test]
    fn pause_retracts_the_old_tail_only_on_resume_and_preserves_snapshots() {
        let fixture = Fixture::new();
        let path = fixture.path.join("tail.log");
        fs::write(&path, "INFO start\r\nWARN par").unwrap();
        let mut log = Log::open(path.clone()).unwrap();
        let mut generation = 1;
        log.advance().unwrap();
        let mut saved = Bookmarks::default();
        saved.toggle(&log.snapshot(generation).unwrap()).unwrap();
        log.paused = true;
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"tial\nERR next\n")
            .unwrap();
        assert!(!log.poll(false, &mut generation).unwrap());
        assert!(log.index.pending.is_some());
        log.paused = false;
        assert!(log.poll(false, &mut generation).unwrap());
        log.advance().unwrap();
        assert_eq!(log.index.lines, 3);
        assert_eq!(
            log.snapshot(generation).unwrap().page.rows[1].excerpt,
            "WARN partial"
        );
        assert_eq!(saved.items[0].detail.raw, "WARN par");
        fs::write(path, "new\n").unwrap();
        log.poll(false, &mut generation).unwrap();
        log.advance().unwrap();
        assert_eq!(generation, 2);
        assert_eq!(log.index.count, 1);
        assert_eq!(saved.index(generation, 2), None);
    }

    #[test]
    fn page_and_jump_use_original_line_numbers_with_regex_and_severity() {
        let fixture = Fixture::new();
        let path = fixture.path.join("query.log");
        fs::write(&path, "INFO x\nWARN y\nERR x\n".repeat(140)).unwrap();
        let mut log = Log::open(path).unwrap();
        log.set_filter(Query {
            severity: Severity::WarnPlus,
            text: "x$".into(),
            regex: true,
            ..Default::default()
        })
        .unwrap();
        log.jump(393);
        log.advance().unwrap();
        let view = log.snapshot(1).unwrap();
        assert_eq!(log.index.count, 140);
        assert_eq!(view.first, 128);
        assert_eq!(view.page.detail.as_ref().unwrap().number, 393);
        log.jump(392);
        log.advance().unwrap();
        assert!(log.notice.unwrap().contains("hidden"));
    }
}
