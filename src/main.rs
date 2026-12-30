#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bookmarks;
mod export;
mod filter;
mod lines;
mod reader;
mod source;
mod views;

use bookmarks::Bookmarks;
use export::{Export, Rows};
use filter::{Detail, Query};
use pulse_ui::{
    Shell, eframe,
    egui::{Context, Event, Id, Key, Modifiers},
};
use reader::{Command, Navigate, PAGE_ROWS, Snapshot, Worker};
use std::{path::PathBuf, sync::Arc, time::Duration};

const LOG: usize = 0;
const SAVED: usize = 1;

fn main() {
    pulse_ui::run("LogViewer", |cc, shell| Viewer::new(&cc.egui_ctx, shell));
}

struct Viewer {
    shell: Shell,
    section: usize,
    worker: Option<Worker>,
    failure: Option<String>,
    path: Option<PathBuf>,
    revision: u64,
    data: Snapshot,
    follow: bool,
    paused: bool,
    query: Query,
    focus: Option<&'static str>,
    go: String,
    scroll: bool,
    clicked: Option<u64>,
    marks: Bookmarks,
    scroll_marks: bool,
    details: bool,
    prefer_json: bool,
    detail_offset: usize,
    detail_key: Option<(u64, u64, bool)>,
    export: Option<Export>,
}

impl Viewer {
    fn new(ctx: &Context, shell: Shell) -> Self {
        let worker = Worker::spawn(ctx);
        let failure = worker
            .as_ref()
            .err()
            .map(|e| format!("Cannot start reader: {e}. Restart Log Viewer to retry."));
        Self {
            shell,
            section: LOG,
            worker: worker.ok(),
            failure,
            path: None,
            revision: 0,
            data: Snapshot::default(),
            follow: true,
            paused: false,
            query: Query::default(),
            focus: None,
            go: String::new(),
            scroll: true,
            clicked: None,
            marks: Bookmarks::default(),
            scroll_marks: true,
            details: false,
            prefer_json: false,
            detail_offset: 0,
            detail_key: None,
            export: None,
        }
    }

    fn send(&mut self, command: Command) {
        if let Some(worker) = &self.worker
            && worker.commands.send(command).is_err()
        {
            self.failure = Some("The file reader stopped. Restart Log Viewer to retry.".into());
        }
    }

    fn pick(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Open a local log")
            .add_filter(
                "Log and text files",
                &["log", "txt", "jsonl", "ndjson", "json", "out"],
            )
            .add_filter("All files", &["*"])
            .pick_file()
        {
            self.open(path);
        }
    }

    fn invalidate(&mut self) {
        self.revision += 1;
        self.data = Snapshot::default();
        self.scroll = true;
        self.clicked = None;
        self.detail_key = None;
    }

    fn open(&mut self, path: PathBuf) {
        self.section = LOG;
        self.path = Some(path.clone());
        self.query = Query::default();
        self.follow = true;
        self.paused = false;
        self.details = false;
        self.go.clear();
        self.focus = None;
        self.invalidate();
        self.send(Command::Open(self.revision, path));
    }

    fn close(&mut self) {
        self.path = None;
        self.focus = None;
        self.invalidate();
        self.send(Command::Close(self.revision));
    }

    fn refresh(&mut self) {
        self.invalidate();
        self.send(Command::Refresh(self.revision));
    }

    fn filter(&mut self) {
        self.invalidate();
        self.send(Command::Filter(self.revision, self.query.clone()));
    }

    fn pause(&mut self) {
        self.paused = !self.paused;
        self.send(Command::Pause(self.paused));
    }

    fn follow(&mut self, follow: bool) {
        self.follow = follow;
        self.clicked = None;
        self.scroll |= follow;
        self.send(Command::Follow(follow));
    }

    fn navigate(&mut self, nav: Navigate) {
        if self.section == SAVED {
            let current = self.marks.selected;
            let last = self.marks.items.len().saturating_sub(1);
            self.marks.selected = match nav {
                Navigate::Move(delta) => current.saturating_add_signed(delta as isize),
                Navigate::Page(delta) => current.saturating_add_signed((delta * 8) as isize),
                Navigate::Ordinal(value) => value as usize,
                Navigate::Line(_) => current,
            }
            .min(last);
            self.scroll_marks = true;
        } else {
            self.follow = false;
            self.clicked = None;
            self.scroll = true;
            self.send(Command::Navigate(nav));
        }
    }

    fn go_to_line(&mut self) {
        match self.go.trim().parse::<u64>() {
            Ok(n) if n > 0 => {
                self.navigate(Navigate::Line(n));
                self.go.clear();
            }
            _ => self
                .shell
                .notice("Enter an original line number starting at 1."),
        }
    }

    fn detail(&self) -> Option<&Arc<Detail>> {
        if self.section == SAVED {
            self.marks
                .items
                .get(self.marks.selected)
                .map(|mark| &mark.detail)
        } else {
            self.data.page.detail.as_ref()
        }
    }

    fn copy(&mut self, ctx: &Context) {
        if let Some(detail) = self.detail() {
            ctx.copy_text(detail.raw.clone());
            let message = if detail.span.clipped() || detail.lossy {
                "Copied the displayed text. Export the line to keep all original bytes."
            } else {
                "Line copied."
            };
            self.shell.notice(message);
        }
    }

    fn bookmark(&mut self) {
        if self.section == SAVED {
            self.marks.remove(self.marks.selected);
            self.scroll_marks = true;
        } else {
            self.scroll_marks = true;
            let message = self
                .marks
                .toggle(&self.data)
                .unwrap_or_else(|message| message);
            self.shell.notice(message);
        }
    }

    fn jump_to_bookmark(&mut self) {
        if let Some(mark) = self.marks.items.get(self.marks.selected)
            && self.data.stamp.is_some()
            && mark.generation == self.data.generation
        {
            let number = mark.detail.number;
            self.section = LOG;
            self.details = false;
            if self.query != Query::default() {
                self.query = Query::default();
                self.filter();
            }
            self.navigate(Navigate::Line(number));
        }
    }

    fn save_view(&mut self) {
        if self.data.can_export()
            && let (Some(stamp), Some(filter)) = (&self.data.stamp, &self.data.filter)
        {
            self.save(Rows::Matches(
                stamp.clone(),
                filter.clone(),
                self.data.count,
            ));
        } else {
            self.shell
                .notice("Wait for indexing and select a filter with matching lines.");
        }
    }

    fn save(&mut self, rows: Rows) {
        if self.export.is_some() {
            self.shell
                .notice("Finish or cancel the current export first.");
            return;
        }
        let filename = match &rows {
            Rows::Matches(..) => "filtered.log",
            Rows::Selected(..) => "line.log",
            Rows::Bookmarks(..) => "bookmarks.txt",
        };
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Export to a new local file")
            .set_file_name(filename)
            .save_file()
        {
            match Export::start(path, rows) {
                Ok(job) => self.export = Some(job),
                Err(e) => self.shell.notice(format!("Cannot start export: {e}")),
            }
        }
    }

    fn receive(&mut self, ctx: &Context) {
        if let Some(worker) = &self.worker {
            if let Some(next) = worker.updates.take()
                && next.revision == self.revision
            {
                self.scroll |= (self.data.page.selected != next.page.selected
                    && self.clicked != Some(next.page.selected))
                    || self.data.generation != next.generation;
                if self.clicked == Some(next.page.selected) {
                    self.clicked = None;
                }
                self.data = next;
            }
            if let Some(message) = worker.notices.take() {
                self.shell.notice(message);
            }
        }
        if let Some(job) = &mut self.export {
            if let Some(result) = job.result() {
                match result {
                    Ok(count) => self
                        .shell
                        .notice(format!("Exported {count} lines to {}", job.path.display())),
                    Err(e) => self.shell.notice(format!("Export: {e}")),
                }
                self.export = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
    }

    fn keys(&mut self, ctx: &Context) {
        let key = |mods, key| ctx.input_mut(|i| i.consume_key(mods, key));
        if key(Modifiers::CTRL, Key::O) {
            self.pick();
        }
        if self.path.is_some() {
            if self.section == LOG && key(Modifiers::CTRL, Key::W) {
                self.close();
                return;
            }
            for (button, field) in [(Key::F, "filter"), (Key::G, "goto")] {
                if key(Modifiers::CTRL, button) {
                    self.section = LOG;
                    self.focus = Some(field);
                }
            }
            if key(Modifiers::NONE, Key::F5) {
                self.refresh();
            }
        }
        if self.section > SAVED {
            if key(Modifiers::NONE, Key::Escape) {
                self.section = LOG;
            }
            return;
        }
        if key(Modifiers::NONE, Key::F4) {
            self.details = !self.details;
        }
        if key(Modifiers::CTRL, Key::D) {
            self.bookmark();
        }
        let copy = ctx.input_mut(|input| {
            let shortcut = input.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::C);
            let before = input.events.len();
            if input.modifiers.ctrl && input.modifiers.shift {
                input.events.retain(|e| !matches!(e, Event::Copy));
            }
            shortcut || before != input.events.len()
        });
        if copy {
            self.copy(ctx);
        }
        if key(Modifiers::CTRL, Key::S) {
            if self.section == SAVED {
                if !self.marks.items.is_empty() {
                    self.save(self.marks.export());
                }
            } else {
                self.save_view();
            }
        }
        let focused = ctx.memory(|m| m.focused());
        let filter = focused == Some(Id::new("filter"));
        let go = focused == Some(Id::new("goto"));
        if key(Modifiers::NONE, Key::Escape) {
            if filter || go {
                if filter {
                    self.query = Query::default();
                    self.filter();
                } else {
                    self.go.clear();
                }
                if let Some(id) = focused {
                    ctx.memory_mut(|m| m.surrender_focus(id));
                }
            } else if self.details {
                self.details = false;
            } else {
                self.section = LOG;
            }
            return;
        }
        if key(Modifiers::SHIFT, Key::F3) {
            self.navigate(Navigate::Move(-1));
        } else if key(Modifiers::NONE, Key::F3) {
            self.navigate(Navigate::Move(1));
        }
        if filter || go {
            if key(Modifiers::NONE, Key::Enter) {
                if go {
                    self.go_to_line();
                } else {
                    self.navigate(Navigate::Move(1));
                }
                if let Some(id) = focused {
                    ctx.memory_mut(|m| m.surrender_focus(id));
                }
            }
            return;
        }
        if key(Modifiers::NONE, Key::ArrowUp) {
            self.navigate(Navigate::Move(-1));
        } else if key(Modifiers::NONE, Key::ArrowDown) {
            self.navigate(Navigate::Move(1));
        } else if key(Modifiers::NONE, Key::Home) {
            self.navigate(Navigate::Ordinal(0));
        } else if key(Modifiers::NONE, Key::End) {
            if self.section == LOG {
                self.follow(true);
            } else {
                self.navigate(Navigate::Ordinal(u64::MAX));
            }
        } else if key(Modifiers::NONE, Key::PageUp) {
            self.navigate(Navigate::Page(-1));
        } else if key(Modifiers::NONE, Key::PageDown) {
            self.navigate(Navigate::Page(1));
        } else if focused.is_none() && key(Modifiers::NONE, Key::Space) && self.section == LOG {
            self.pause();
        } else if focused.is_none() && key(Modifiers::NONE, Key::Enter) {
            self.details = !self.details;
        }
    }
}

impl eframe::App for Viewer {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.receive(ctx);
        self.shell.nav(
            ctx,
            &mut self.section,
            &[
                ("\u{e8a5}", "Log"),
                ("\u{e735}", "Bookmarks"),
                ("\u{e897}", "Shortcuts"),
            ],
            "Ctrl+O    Open file\nCtrl+F    Filter\nCtrl+G    Go to line",
        );
        let dropped = pulse_ui::dropped(ctx);
        match dropped.len() {
            0 => {}
            1 => self.open(dropped[0].clone()),
            _ => self.shell.notice("Drop one local log at a time."),
        }
        self.keys(ctx);
        pulse_ui::body(self.shell.t).show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 7.;
            if let Some(error) = &self.failure {
                ui.colored_label(self.shell.t.danger, error);
            }
            self.export_status(ui);
            match self.section {
                LOG => self.log(ui),
                SAVED => self.saved(ui),
                _ => self.shortcuts(ui),
            }
        });
        self.shell.finish(ctx);
    }
}

#[cfg(test)]
mod fixture {
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    pub struct Fixture {
        pub path: PathBuf,
    }

    impl Fixture {
        pub fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("src")
                .join(format!(
                    ".log-test-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
            fs::create_dir(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.path).unwrap();
        }
    }
}
