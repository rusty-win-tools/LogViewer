use crate::{
    filter::{Detail, Filter, Preview, Query},
    lines::{Index, Stream},
    source::{Source, Stamp},
};
use pulse_ui::{Latest, egui::Context};
use std::{
    io,
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

pub const PAGE_ROWS: u64 = 128;
const POLL: Duration = Duration::from_millis(650);

pub enum Navigate {
    Move(i64),
    Page(i64),
    Ordinal(u64),
    Line(u64),
}

pub enum Command {
    Open(u64, PathBuf),
    Close(u64),
    Filter(u64, Query),
    Refresh(u64),
    Navigate(Navigate),
    Follow(bool),
    Pause(bool),
}

#[derive(Default)]
pub struct Page {
    pub first: u64,
    pub selected: u64,
    pub rows: Vec<Preview>,
    pub detail: Option<Arc<Detail>>,
}

#[derive(Default)]
pub struct Snapshot {
    pub revision: u64,
    pub generation: u64,
    pub stamp: Option<Arc<Stamp>>,
    pub filter: Option<Filter>,
    pub page: Arc<Page>,
    pub position: u64,
    pub lines: u64,
    pub count: u64,
    pub clipped: u64,
    pub pending: bool,
    pub issue: Option<String>,
    pub filter_error: Option<String>,
}

impl Snapshot {
    pub fn scanning(&self) -> bool {
        self.filter_error.is_none()
            && self.issue.is_none()
            && self.stamp.as_ref().is_some_and(|s| self.position < s.len)
    }

    pub fn can_export(&self) -> bool {
        self.count > 0 && self.issue.is_none() && self.filter.is_some() && !self.scanning()
    }
}

struct Reader {
    revision: u64,
    generation: u64,
    path: Option<PathBuf>,
    source: Option<Source>,
    opened: bool,
    paused: bool,
    follow: bool,
    filter: Result<Filter, String>,
    stream: Stream,
    index: Index,
    selected: u64,
    target: Option<u64>,
    cache: Option<Arc<Page>>,
    path_error: Option<String>,
    read_error: Option<String>,
    notice: Option<String>,
}

impl Reader {
    fn new() -> Self {
        Self {
            revision: 0,
            generation: 0,
            path: None,
            source: None,
            opened: false,
            paused: false,
            follow: true,
            filter: Filter::compile(&Query::default()),
            stream: Stream::new(),
            index: Index::default(),
            selected: 0,
            target: None,
            cache: None,
            path_error: None,
            read_error: None,
            notice: None,
        }
    }

    fn reset(&mut self) {
        self.stream = Stream::new();
        self.index = Index::default();
        self.selected = 0;
        self.target = None;
        self.cache = None;
        self.read_error = None;
    }

    fn watch(&self) -> bool {
        !self.paused && self.opened
    }

    fn poll(&mut self, force: bool) -> bool {
        let Some(path) = &self.path else { return false };
        if self.paused && !force {
            return false;
        }
        let next = match Source::open(path) {
            Ok(source) => source,
            Err(e) => {
                let prefix = if self.watch() {
                    "Waiting for log"
                } else {
                    "Cannot open file"
                };
                let message = format!("{prefix}: {e}");
                let changed = self.path_error.as_ref() != Some(&message);
                self.path_error = Some(message);
                // A delete-and-recreate writer can be waiting for this last
                // handle to close before Windows lets it reuse the name.
                if self.source.take().is_some() {
                    self.reset();
                }
                return changed;
            }
        };
        let recovered = self.path_error.take().is_some();
        let unchanged = if let Some(previous) = &self.source {
            match previous.stamp.still_matches(&next.file) {
                Ok(same) => same,
                Err(e) => {
                    self.path_error = Some(format!("Could not check the file: {e}"));
                    return true;
                }
            }
        } else {
            false
        };
        if !unchanged {
            if self.opened {
                self.notice = Some("Log replaced, rewritten or truncated. Reading from line 1; saved bookmarks are unchanged.".into());
            }
            self.generation += 1;
            self.reset();
        } else if force {
            self.reset();
        } else if let Some(previous) = &self.source {
            if previous.stamp.len == next.stamp.len {
                return recovered;
            }
            // The old provisional hit may no longer match after more bytes arrive.
            self.index.retract_pending();
            self.cache = None;
        }
        self.opened = true;
        self.source = Some(next);
        true
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Open(revision, path) => {
                self.revision = revision;
                self.path = Some(path);
                self.source = None;
                self.opened = false;
                self.follow = true;
                self.paused = false;
                self.filter = Filter::compile(&Query::default());
                self.reset();
                self.poll(true);
            }
            Command::Close(revision) => {
                self.revision = revision;
                self.path = None;
                self.source = None;
                self.opened = false;
                self.path_error = None;
                self.reset();
            }
            Command::Filter(revision, query) => {
                self.revision = revision;
                self.filter = Filter::compile(&query);
                self.reset();
            }
            Command::Refresh(revision) => {
                self.revision = revision;
                self.poll(true);
            }
            Command::Pause(pause) => {
                self.paused = pause;
                if !pause && !self.busy() {
                    self.poll(false);
                }
            }
            Command::Follow(follow) => {
                self.follow = follow;
                self.target = None;
                self.settle();
            }
            Command::Navigate(nav) => {
                self.follow = false;
                self.target = None;
                match nav {
                    Navigate::Move(delta) => {
                        self.selected = self.selected.saturating_add_signed(delta)
                    }
                    Navigate::Page(delta) => {
                        self.selected = (self.selected / PAGE_ROWS)
                            .saturating_add_signed(delta)
                            .saturating_mul(PAGE_ROWS);
                    }
                    Navigate::Ordinal(value) => self.selected = value,
                    Navigate::Line(number) => self.target = Some(number),
                }
                self.settle();
            }
        }
    }

    fn busy(&self) -> bool {
        self.filter.is_ok()
            && self.read_error.is_none()
            && self
                .source
                .as_ref()
                .is_some_and(|s| self.stream.position < s.stamp.len)
    }

    fn settle(&mut self) {
        let last = self.index.count.saturating_sub(1);
        self.selected = if self.follow {
            last
        } else {
            self.selected.min(last)
        };
        if let Some(number) = self.target
            && (number <= self.index.lines || !self.busy())
        {
            self.target = None;
            if let Some(hit) = self.index.ordinal(number) {
                self.selected = hit;
            } else if number == 0 || number > self.index.lines {
                self.notice = Some(format!(
                    "Line {number} is outside this log ({} lines).",
                    self.index.lines
                ));
            } else {
                self.notice = Some(format!(
                    "Line {number} is hidden by the filters. Reset them and retry."
                ));
            }
        }
    }

    fn step(&mut self) {
        let (Some(source), Ok(filter)) = (&self.source, &self.filter) else {
            return;
        };
        let result = self.stream.step(&source.file, source.stamp.len, |line| {
            self.index.push(line.span, filter.matches(line))
        });
        if let Err(e) = result {
            self.read_error = Some(format!("Index interrupted: {e} Refresh to retry."));
        }
        self.settle();
    }

    fn page(&mut self) -> io::Result<Arc<Page>> {
        let (Some(source), Ok(filter)) = (&self.source, &self.filter) else {
            return Ok(Arc::default());
        };
        let first = self.selected / PAGE_ROWS * PAGE_ROWS;
        let end = (first + PAGE_ROWS).min(self.index.count);
        if let Some(page) = &self.cache
            && page.selected == self.selected
            && first + page.rows.len() as u64 == end
        {
            return Ok(page.clone());
        }
        if !source.stamp.still_matches(&source.file)? {
            return Err(io::Error::other(
                "The snapshot changed on disk. Resume or refresh to read it again.",
            ));
        }
        let mut page = Page {
            first,
            selected: self.selected,
            ..Page::default()
        };
        self.index.visit(&source.file, first..end, |number, line| {
            let row = filter.preview(number, line);
            if first + page.rows.len() as u64 == self.selected {
                page.detail = Some(Arc::new(Detail::new(&row, line)));
            }
            page.rows.push(row);
        })?;
        let page = Arc::new(page);
        self.cache = Some(page.clone());
        Ok(page)
    }

    fn snapshot(&mut self) -> Snapshot {
        let (page, issue) = match self.page() {
            Ok(page) => (
                page,
                self.read_error.clone().or_else(|| self.path_error.clone()),
            ),
            Err(e) => (Arc::default(), Some(e.to_string())),
        };
        Snapshot {
            revision: self.revision,
            generation: self.generation,
            stamp: self.source.as_ref().map(|s| s.stamp.clone()),
            filter: self.filter.as_ref().ok().cloned(),
            page,
            position: self.stream.position,
            lines: self.index.lines,
            count: self.index.count,
            pending: self.index.pending.is_some(),
            clipped: self.index.clipped,
            issue,
            filter_error: self.filter.as_ref().err().cloned(),
        }
    }
}

pub struct Worker {
    pub commands: mpsc::Sender<Command>,
    pub updates: Arc<Latest<Snapshot>>,
    pub notices: Arc<Latest<String>>,
}

impl Worker {
    pub fn spawn(ctx: &Context) -> io::Result<Self> {
        let (commands, input) = mpsc::channel();
        let updates = Latest::new(ctx);
        let notices = Latest::new(ctx);
        let out = updates.clone();
        let messages = notices.clone();
        thread::Builder::new()
            .name("Log reader".into())
            .spawn(move || {
                let mut reader = Reader::new();
                let mut deadline = Instant::now() + POLL;
                let mut last = Instant::now();
                loop {
                    let command = if reader.busy() {
                        match input.try_recv() {
                            Ok(command) => Some(command),
                            Err(mpsc::TryRecvError::Empty) => None,
                            Err(mpsc::TryRecvError::Disconnected) => return,
                        }
                    } else if reader.watch() {
                        match input.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                        {
                            Ok(command) => Some(command),
                            Err(mpsc::RecvTimeoutError::Timeout) => None,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        }
                    } else {
                        let Ok(command) = input.recv() else { return };
                        Some(command)
                    };
                    let interactive = command.is_some();
                    let mut dirty = interactive;
                    if let Some(command) = command {
                        reader.handle(command);
                        for c in input.try_iter() {
                            reader.handle(c);
                        }
                    }
                    if !reader.busy() && reader.watch() && Instant::now() >= deadline {
                        dirty |= reader.poll(false);
                        deadline = Instant::now() + POLL;
                    }
                    let start = Instant::now();
                    while reader.busy() && start.elapsed() < Duration::from_millis(18) {
                        reader.step();
                        dirty = true;
                    }
                    if dirty
                        && (interactive
                            || !reader.busy()
                            || last.elapsed() >= Duration::from_millis(150))
                    {
                        out.post(reader.snapshot());
                        last = Instant::now();
                    }
                    if let Some(message) = reader.notice.take() {
                        messages.post(message);
                    }
                }
            })?;
        Ok(Self {
            commands,
            updates,
            notices,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture::Fixture, lines::CHUNK};
    use std::{
        fs::{self, OpenOptions},
        io::Write,
        path::Path,
    };

    fn append(path: &Path, data: &[u8]) {
        OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(data)
            .unwrap();
    }

    fn finish(r: &mut Reader) -> Snapshot {
        while r.busy() {
            r.step();
        }
        let snap = r.snapshot();
        assert!(snap.issue.is_none(), "{:?}", snap.issue);
        snap
    }

    #[test]
    fn split_utf8_crlf_and_an_evolving_final_match() {
        let dir = Fixture::new();
        let path = dir.path.join("stream.log");
        fs::write(&path, b"\xef\xbb\xbfINFO one\r\nWARN caf\xc3").unwrap();
        let mut reader = Reader::new();
        reader.handle(Command::Open(1, path.clone()));
        let first = finish(&mut reader);
        assert_eq!(first.lines, 2);
        assert_eq!(first.page.rows[0].excerpt, "INFO one");
        assert!(first.pending);
        let generation = first.generation;
        reader.handle(Command::Filter(
            2,
            Query {
                regex: true,
                text: "^WARN café$".into(),
                ..Default::default()
            },
        ));
        assert_eq!(finish(&mut reader).count, 0);
        append(&path, b"\xa9\r");
        reader.poll(false);
        let partial = finish(&mut reader);
        assert_eq!(partial.count, 1);
        assert_eq!(partial.lines, 2);
        assert_eq!(partial.page.detail.as_ref().unwrap().raw, "WARN café");
        append(&path, b"\nWARN caf\xc3\xa9");
        reader.poll(false);
        let pair = finish(&mut reader);
        assert_eq!((pair.count, pair.lines), (2, 3));
        assert!(pair.page.rows[0].span.complete);
        append(&path, b" again\n");
        reader.poll(false);
        let last = finish(&mut reader);
        assert!(!last.pending);
        assert_eq!((last.count, last.lines), (1, 3));
        assert_eq!(last.generation, generation);
        assert_eq!(last.page.detail.as_ref().unwrap().number, 2);
    }

    #[test]
    fn pause_then_rotation_gap_same_length_replacement_and_regrown_truncation() {
        let dir = Fixture::new();
        let path = dir.path.join("live.log");
        fs::write(&path, "first\n").unwrap();
        let mut r = Reader::new();
        r.handle(Command::Open(1, path.clone()));
        let original = finish(&mut r);
        r.handle(Command::Pause(true));
        append(&path, b"second\n");
        assert!(!r.poll(false));
        assert_eq!(finish(&mut r).lines, 1);
        r.handle(Command::Pause(false));
        let resumed = finish(&mut r);
        assert_eq!(resumed.lines, 2);
        assert_eq!(resumed.generation, original.generation);
        fs::rename(&path, dir.path.join("archive.log")).unwrap();
        r.poll(false);
        assert!(r.snapshot().issue.is_some());
        fs::write(&path, "first\nsecond\n").unwrap();
        r.poll(false);
        let replaced = finish(&mut r);
        assert_ne!(replaced.generation, original.generation);
        fs::write(&path, "a different and longer record\n").unwrap();
        r.poll(false);
        let regrown = finish(&mut r);
        assert_eq!(regrown.lines, 1);
        assert_ne!(regrown.generation, replaced.generation);
        fs::write(&path, "").unwrap();
        r.poll(false);
        let empty = finish(&mut r);
        assert_eq!((empty.count, empty.lines), (0, 0));
        append(&path, b"\n\n");
        r.poll(false);
        let blanks = finish(&mut r);
        assert_eq!(blanks.lines, 2);
        assert!(blanks.page.rows.iter().all(|row| row.excerpt.is_empty()));
        fs::remove_file(&path).unwrap();
        r.poll(false);
        assert!(r.watch());
        assert!(r.source.is_none());
        fs::write(&path, "restored\n").unwrap();
        r.poll(false);
        assert_eq!(finish(&mut r).page.rows[0].excerpt, "restored");
        r.handle(Command::Close(2));
        assert!(!r.watch() && !r.busy());
        assert!(r.snapshot().stamp.is_none());
    }

    #[test]
    fn sparse_large_log_jump_pages_and_retry_after_invalid_regex() {
        let dir = Fixture::new();
        let path = dir.path.join("large.log");
        let mut out = io::BufWriter::new(fs::File::create(&path).unwrap());
        for n in 1..=150_000 {
            writeln!(
                out,
                "{} event {n}",
                if n % 997 == 0 { "WARN" } else { "INFO" }
            )
            .unwrap();
        }
        drop(out);
        let mut r = Reader::new();
        r.handle(Command::Open(1, path));
        r.step();
        let early = r.snapshot();
        assert!(early.scanning());
        assert_eq!(early.page.detail.as_ref().unwrap().number, early.lines);
        r.handle(Command::Navigate(Navigate::Line(149_900)));
        let full = finish(&mut r);
        assert_eq!(full.lines, 150_000);
        assert_eq!(full.page.detail.as_ref().unwrap().raw, "INFO event 149900");
        r.handle(Command::Filter(
            2,
            Query {
                regex: true,
                text: "[".into(),
                ..Default::default()
            },
        ));
        assert!(r.snapshot().filter_error.is_some());
        r.handle(Command::Filter(
            3,
            Query {
                text: "warn".into(),
                ..Default::default()
            },
        ));
        let first = finish(&mut r);
        assert_eq!(first.count, 150);
        assert_eq!(first.page.rows.len(), PAGE_ROWS as usize);
        for (i, row) in first.page.rows.iter().enumerate() {
            assert_eq!(row.number, (i as u64 + 1) * 997);
        }
        r.handle(Command::Navigate(Navigate::Page(1)));
        let last_page = finish(&mut r);
        assert_eq!(last_page.page.first, PAGE_ROWS);
        assert_eq!(last_page.page.rows.len() as u64, first.count - PAGE_ROWS);
        r.handle(Command::Navigate(Navigate::Line(3)));
        assert!(r.notice.as_deref().unwrap().contains("hidden"));
        r.handle(Command::Navigate(Navigate::Line(997 * 130)));
        let target = finish(&mut r);
        assert_eq!(target.page.selected, 129);
        assert_eq!(
            target.page.detail.as_ref().unwrap().raw,
            "WARN event 129610"
        );
    }

    #[test]
    fn chunk_boundary_and_oversize_records_have_exact_byte_spans() {
        let dir = Fixture::new();
        let path = dir.path.join("long.log");
        let first = format!("{}\r\n", "x".repeat(CHUNK - 1));
        let last = "y".repeat(3 * CHUNK);
        fs::write(&path, format!("{first}middle\n{last}")).unwrap();
        let mut r = Reader::new();
        r.handle(Command::Open(1, path.clone()));
        let snap = finish(&mut r);
        assert_eq!(snap.clipped, 2);
        assert_eq!(snap.lines, 3);
        assert_eq!(snap.page.rows[1].span.offset, first.len() as u64);
        assert_eq!(snap.page.rows[1].excerpt, "middle");
        assert_eq!(snap.page.detail.as_ref().unwrap().raw.len(), CHUNK);
        assert_eq!(
            snap.page.detail.as_ref().unwrap().span.len,
            last.len() as u64
        );
        append(&path, b"\nend");
        r.poll(false);
        let later = finish(&mut r);
        assert_eq!(later.lines, 4);
        assert_eq!(later.clipped, 2);
        assert_eq!(later.page.detail.as_ref().unwrap().raw, "end");
    }
}
