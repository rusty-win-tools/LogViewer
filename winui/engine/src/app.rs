use anyhow::{Context, Result, bail, ensure};
use rusty_logviewer_engine::{
    bookmarks::Bookmarks,
    export::{Export, Rows},
    filter::{Detail, Preview, Query, Severity},
    reader::{Log, PAGE_ROWS, Snapshot},
};
use serde_json::{Value, json};
use std::{io::ErrorKind, path::PathBuf};

#[derive(Default)]
pub struct Engine {
    log: Option<Log>,
    generation: u64,
    view: Snapshot,
    marks: Bookmarks,
    export: Option<Export>,
    interrupted: bool,
}

#[derive(serde::Serialize)]
struct Row<'a> {
    number: u64,
    level: &'static str,
    excerpt: &'a str,
    pending: bool,
    marked: bool,
    start: usize,
    length: usize,
}

impl<'a> Row<'a> {
    fn new(row: &'a Preview, marked: bool) -> Self {
        let range = row.highlight.clone().unwrap_or(0..0);
        Self {
            number: row.number,
            level: row.level.name(),
            excerpt: &row.excerpt,
            pending: !row.span.complete,
            marked,
            start: row.excerpt[..range.start].encode_utf16().count(),
            length: row.excerpt[range].encode_utf16().count(),
        }
    }
}

fn detail(d: &Detail) -> Value {
    json!({
        "number": d.number, "level": d.level.name(), "offset": d.span.offset, "bytes": d.span.len,
        "clipped": d.span.clipped(), "lossy": d.lossy, "pending": !d.span.complete,
        "raw": d.raw, "json": d.json
    })
}

fn local_path(value: &Value) -> Result<PathBuf> {
    let path = PathBuf::from(value.as_str().context("Choose a local file.")?);
    ensure!(crate::store::local(&path), "Choose a local drive path.");
    Ok(path)
}

impl Engine {
    fn open(&mut self, r: &Value) -> Result<Value> {
        ensure!(
            self.export.is_none(),
            "Finish the export before changing logs."
        );
        let input = if let Some(paths) = r.get("paths") {
            let Some([file]) = paths.as_array().map(Vec::as_slice) else {
                bail!("Choose one UTF-8 log at a time.");
            };
            ensure!(r.get("path").is_none(), "Choose one log.");
            file
        } else {
            &r["path"]
        };
        // Read a bounded first page, including source validation, before replacing the active log.
        let mut log = Log::open(local_path(input)?)?;
        log.paused = r["paused"] == true;
        log.advance()?;
        let view = log.snapshot(self.generation + 1)?;
        self.generation = view.generation;
        self.view = view;
        self.log = Some(log);
        self.interrupted = false;
        self.describe()
    }

    fn frame(&mut self) -> Result<Value> {
        let log = self.log.as_mut().context("Open a log first.")?;
        self.interrupted = true;
        log.advance()?;
        self.view = log.snapshot(self.generation)?;
        self.interrupted = false;
        self.describe()
    }

    fn describe(&mut self) -> Result<Value> {
        let log = self.log.as_mut().context("Open a log first.")?;
        let stamp = self.view.stamp.as_ref().context("Refresh the log.")?;
        let page = &self.view.page;
        let rows: Vec<_> = page
            .rows
            .iter()
            .map(|row| Row::new(row, self.marks.index(self.generation, row.number).is_some()))
            .collect();
        Ok(json!({
            "generation": self.generation, "path": stamp.path, "bytes": stamp.len,
            "position": log.position(), "total": log.index.lines, "matches": log.index.count,
            "clipped": log.index.clipped, "partial":log.index.pending.is_some(), "first": self.view.first, "selected": log.selected,
            "follow": log.follow, "paused": log.paused, "scanning": log.scanning(),
            "rows": rows, "detail": page.detail.as_deref().map(detail),
            "notice": log.notice.take(), "bookmarks": self.marks.items.len()
        }))
    }

    fn selected(&self, r: &Value) -> Result<&Detail> {
        ensure!(
            !self.interrupted,
            "Refresh the log before using this selection."
        );
        self.view
            .page
            .detail
            .as_deref()
            .filter(|d| r["generation"] == self.view.generation && r["number"] == d.number)
            .context("The selection changed. Review the line and retry.")
    }

    fn mark_index(&self, r: &Value) -> Result<usize> {
        self.marks
            .index(
                r["generation"].as_u64().context("Choose a bookmark.")?,
                r["number"].as_u64().context("Choose a line.")?,
            )
            .context("That bookmark has been removed.")
    }

    fn start_export(&mut self, r: &Value) -> Result<Value> {
        ensure!(self.export.is_none(), "An export is already running.");
        let path = local_path(&r["path"])?;
        ensure!(
            path.extension()
                .is_some_and(|ext| ext == "log" || ext == "txt"),
            "Choose a .log or .txt filename."
        );
        let rows = match r["kind"].as_str() {
            Some("bookmarks") => {
                ensure!(!self.marks.items.is_empty(), "Bookmark a line first.");
                self.marks.export()
            }
            Some("selected") => {
                let selected = self.selected(r)?;
                Rows::Selected(
                    self.view.stamp.clone().context("Open a log first.")?,
                    selected.span,
                )
            }
            Some("matches") => {
                let log = self.log.as_ref().context("Open a log first.")?;
                ensure!(!self.interrupted, "Refresh the log before exporting.");
                ensure!(
                    !log.scanning() && log.index.count > 0,
                    "Wait for indexing to finish and select a matching filter."
                );
                ensure!(
                    r["generation"] == self.generation && r["position"] == log.position(),
                    "The source changed. Review the latest matches."
                );
                Rows::Matches(
                    self.view.stamp.clone().context("Refresh the log.")?,
                    log.filter.clone(),
                    log.index.count,
                )
            }
            _ => bail!("Choose what to export."),
        };
        self.export = Some(Export::start(path, rows)?);
        Ok(json!(true))
    }

    fn progress(&mut self) -> Result<Value> {
        let job = self.export.as_mut().context("No export is running.")?;
        if let Some(outcome) = job.result() {
            let path = job.path.clone();
            self.export = None;
            return match outcome {
                Ok(count) => Ok(json!({"done":true,"count":count,"path":path})),
                Err(error) if error.kind() == ErrorKind::Interrupted => {
                    Ok(json!({"done":true,"cancelled":true}))
                }
                Err(error) => Err(error.into()),
            };
        }
        Ok(json!({"done":false,"fraction":job.fraction()}))
    }

    pub fn handle(&mut self, r: &Value) -> Result<Value> {
        let op = r["op"].as_str().context("Choose a command.")?;
        match op {
            "levels" => return Ok(json!(Severity::OPTIONS.map(Severity::name))),
            "open" => return self.open(r),
            "close" => {
                ensure!(
                    self.export.is_none(),
                    "Finish the export before closing the log."
                );
                self.log = None;
                self.view = Snapshot::default();
                self.interrupted = false;
                return Ok(json!(true));
            }
            "export" => return self.start_export(r),
            "progress" => return self.progress(),
            "cancel" => {
                if let Some(job) = &self.export {
                    job.cancel();
                }
                return Ok(json!(true));
            }
            "bookmark" => {
                self.selected(r)?;
                let message = self.marks.toggle(&self.view).map_err(anyhow::Error::msg)?;
                let mut state = self.describe()?;
                state["notice"] = json!(message);
                return Ok(state);
            }
            "bookmarks" => {
                return Ok(Value::Array(self.marks.items.iter().map(|mark| {
                    json!({
                        "generation":mark.generation, "path":mark.path, "row":Row::new(&mark.preview,true),
                        "current":self.log.is_some() && mark.generation == self.generation
                    })
                }).collect()));
            }
            "saved" => return Ok(detail(&self.marks.items[self.mark_index(r)?].detail)),
            "remove" => {
                let index = self.mark_index(r)?;
                self.marks.remove(index);
                return Ok(json!(self.marks.items.len()));
            }
            "reveal" => {
                let item = &self.marks.items[self.mark_index(r)?];
                ensure!(
                    item.generation == self.generation,
                    "This bookmark belongs to an earlier log."
                );
                let log = self.log.as_mut().context("The source is closed.")?;
                log.set_filter(Query::default())?;
                log.jump(item.detail.number);
                return self.frame();
            }
            _ => {}
        }
        let log = self.log.as_mut().context("Open a log first.")?;
        match op {
            "watch" => {
                if (self.interrupted || !log.scanning())
                    && !log
                        .poll(self.interrupted && !log.paused, &mut self.generation)
                        .inspect_err(|_| self.interrupted = true)?
                {
                    return Ok(json!({"same":true}));
                }
            }
            "view" => {}
            "refresh" => {
                log.poll(true, &mut self.generation)
                    .inspect_err(|_| self.interrupted = true)?;
            }
            "filter" => {
                let level = r["severity"].as_u64().context("Choose a level.")?;
                log.set_filter(Query {
                    text: r["text"].as_str().unwrap_or_default().into(),
                    regex: r["regex"] == true,
                    case: r["case"] == true,
                    severity: *Severity::OPTIONS
                        .get(usize::try_from(level)?)
                        .context("Invalid severity.")?,
                })?;
            }
            "pause" => {
                log.paused = !log.paused;
                if !log.paused && !log.scanning() {
                    log.poll(self.interrupted, &mut self.generation)
                        .inspect_err(|_| {
                            self.interrupted = true;
                            log.paused = true;
                        })?;
                }
            }
            "follow" => {
                if r["enabled"] == false {
                    log.select(log.selected);
                } else {
                    log.follow_latest();
                }
            }
            "move" => {
                let delta = r["delta"].as_i64().context("Choose a direction.")?;
                ensure!(matches!(delta, -1 | 1), "Move one match at a time.");
                log.select(log.selected.saturating_add_signed(delta));
            }
            "line" => log.jump(
                r["number"]
                    .as_u64()
                    .context("Enter an original line number.")?,
            ),
            "select" => {
                ensure!(
                    r["generation"] == self.generation,
                    "The source changed. Select a line again."
                );
                log.select(r["ordinal"].as_u64().context("Choose a visible line.")?);
            }
            "page" => {
                let next = (log.selected / PAGE_ROWS)
                    .saturating_add_signed(r["delta"].as_i64().context("Choose a direction.")?);
                log.select(next.saturating_mul(PAGE_ROWS));
            }
            _ => bail!("Unknown Log Viewer command."),
        }
        self.frame()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};

    #[test]
    fn highlight_counts_utf16_units_and_bookmarks_outlive_the_log() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join(format!("session-{}.log", std::process::id()));
        fs::File::create_new(&path)
            .unwrap()
            .write_all("🌱 ERROR {\"code\":42}\r\n".as_bytes())
            .unwrap();
        let mut e = Engine::default();
        let first = e.handle(&json!({"op":"open","path":path})).unwrap();
        let matches = e
            .handle(&json!({"op":"filter","text":"error","severity":2}))
            .unwrap();
        assert_eq!(matches["rows"][0]["start"], 3);
        assert_eq!(matches["rows"][0]["length"], 5);
        assert!(
            matches["detail"]["json"]
                .as_str()
                .unwrap()
                .contains("\"code\": 42")
        );
        let mut request = json!({"op":"bookmark","generation":first["generation"],"number":1});
        e.handle(&request).unwrap();
        e.handle(&json!({"op":"close"})).unwrap();
        fs::remove_file(path).unwrap();
        request["op"] = json!("saved");
        assert_eq!(e.handle(&request).unwrap()["raw"], "🌱 ERROR {\"code\":42}");
        request["op"] = json!("reveal");
        assert!(e.handle(&request).is_err());
    }

    #[test]
    fn rotation_gap_blocks_stale_selection_and_recovers_on_next_watch() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join(format!("rotate-{}.log", std::process::id()));
        fs::File::create_new(&path)
            .unwrap()
            .write_all(b"first\npartial")
            .unwrap();
        let mut e = Engine::default();
        let first = e.handle(&json!({"op":"open","path":path})).unwrap();
        let bookmark = json!({"op":"bookmark","generation":first["generation"],"number":2});
        e.handle(&bookmark).unwrap();
        let watch = json!({"op":"watch"});
        fs::remove_file(&path).unwrap();
        assert!(e.handle(&watch).is_err());
        assert!(e.handle(&bookmark).is_err());
        assert_eq!(e.marks.items.len(), 1);
        fs::File::create_new(&path)
            .unwrap()
            .write_all(b"replacement\n")
            .unwrap();
        let next = e.handle(&watch).unwrap();
        assert_ne!(next["generation"], first["generation"]);
        assert_eq!(next["detail"]["raw"], "replacement");
        assert_eq!(e.marks.items[0].detail.raw, "partial");
        e.handle(&json!({"op":"close"})).unwrap();
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn handoff_stages_one_log_and_rejected_replacements_keep_the_selection() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join(format!("handoff-{}.log", std::process::id()));
        fs::File::create_new(&path)
            .unwrap()
            .write_all("INFO line\n".repeat(140).as_bytes())
            .unwrap();
        let mut e = Engine::default();
        let first = e
            .handle(&json!({"op":"open","paths":[path],"paused":true}))
            .unwrap();
        assert_eq!(first["paused"], true);
        e.handle(&json!({"op":"select","ordinal":127,"generation":first["generation"]}))
            .unwrap();
        for paths in [
            json!([]),
            json!([path, path]),
            json!([path.parent()]),
            json!([r"\\host\share\bad.log"]),
        ] {
            assert!(e.handle(&json!({"op":"open","paths":paths})).is_err());
        }
        let next = e.handle(&json!({"op":"move","delta":1})).unwrap();
        assert_eq!(next["generation"], first["generation"]);
        assert_eq!(next["first"], 128);
        assert_eq!(next["detail"]["number"], 129);
        assert_eq!(
            e.handle(&json!({"op":"move","delta":-1})).unwrap()["first"],
            0
        );
        let end = e.handle(&json!({"op":"follow"})).unwrap();
        assert_eq!(end["follow"], true);
        assert_eq!(end["detail"]["number"], 140);
        assert_eq!(
            e.handle(&json!({"op":"follow","enabled":false})).unwrap()["follow"],
            false
        );
        e.handle(&json!({"op":"close"})).unwrap();
        fs::remove_file(path).unwrap();
    }
}
