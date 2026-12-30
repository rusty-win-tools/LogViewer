use crate::{
    LOG, PAGE_ROWS, SAVED, Viewer,
    export::Rows,
    filter::{Level, Preview, Query, Severity},
    reader::{Command, Navigate},
};
use pulse_ui::{
    self as kit, Palette, bold,
    egui::{self, *},
    small,
};

const ROW: f32 = 31.;
const DETAIL_BYTES: usize = 12 * 1024;

fn color(t: Palette, level: Level) -> Color32 {
    match level {
        Level::Trace | Level::Other => t.sub,
        Level::Debug => t.series[1],
        Level::Info => t.series[2],
        Level::Warn => t.warning,
        Level::Error | Level::Fatal => t.danger,
    }
}

fn excerpt(ui: &Ui, rect: Rect, t: Palette, row: &Preview) {
    let mut job = egui::text::LayoutJob::default();
    let mut append = |s: &str, highlight| {
        if !s.is_empty() {
            job.append(
                s,
                0.,
                TextFormat {
                    font_id: FontId::monospace(13.5),
                    color: if highlight { t.contrast } else { t.ink },
                    background: if highlight {
                        t.accent
                    } else {
                        Color32::TRANSPARENT
                    },
                    ..Default::default()
                },
            );
        }
    };
    if let Some(m) = &row.highlight {
        append(&row.excerpt[..m.start], false);
        append(&row.excerpt[m.clone()], true);
        append(&row.excerpt[m.end..], false);
    } else {
        append(&row.excerpt, false);
    }
    job.wrap.max_width = rect.width().max(1.);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    let at = Align2::LEFT_CENTER
        .align_size_within_rect(galley.size(), rect)
        .min;
    ui.painter().with_clip_rect(rect).galley(at, galley, t.ink);
}

fn row(ui: &mut Ui, t: Palette, item: &Preview, selected: bool, marked: bool) -> Response {
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::SelectableLabel,
            true,
            selected,
            format!(
                "Line {}, {}, {}",
                item.number,
                item.level.name(),
                item.excerpt
            ),
        )
    });
    let paint = ui.painter();
    let fill = if selected {
        t.hover
    } else if response.hovered() || response.has_focus() {
        t.surface
    } else {
        t.panel
    };
    paint.rect_filled(r, 5, fill);
    if selected {
        paint.rect_filled(
            Rect::from_min_size(r.min + vec2(0., 4.), vec2(3., ROW - 8.)),
            2,
            t.accent,
        );
    }
    let y = r.center().y;
    if marked {
        paint.text(
            pos2(r.left() + 14., y),
            Align2::CENTER_CENTER,
            "\u{e735}",
            kit::symbol(12.),
            t.warning,
        );
    }
    let number = if item.span.complete {
        item.number.to_string()
    } else {
        format!("{}…", item.number)
    };
    paint.text(
        pos2(r.left() + 94., y),
        Align2::RIGHT_CENTER,
        number,
        FontId::monospace(12.),
        if selected {
            t.accent
        } else if item.span.complete {
            t.sub
        } else {
            t.warning
        },
    );
    paint.text(
        pos2(r.left() + 105., y),
        Align2::LEFT_CENTER,
        item.level.name(),
        bold(12.),
        color(t, item.level),
    );
    let bounds = Rect::from_min_max(r.min + vec2(156., 0.), r.max - vec2(8., 0.));
    if item.excerpt.is_empty() {
        kit::text(
            ui,
            bounds,
            "(empty line)",
            FontId::proportional(13.),
            t.sub,
            Align::Min,
        );
    } else {
        excerpt(ui, bounds, t, item);
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

fn icon(ui: &mut Ui, enabled: bool, glyph: &str, tip: &str) -> bool {
    ui.add_enabled(
        enabled,
        Button::new(RichText::new(glyph).font(kit::symbol(15.))).min_size(vec2(34., 34.)),
    )
    .on_hover_text(tip)
    .clicked()
}

impl Viewer {
    pub fn export_status(&self, ui: &mut Ui) {
        if let Some(job) = &self.export {
            ui.horizontal(|ui| {
                if ui.button("Cancel export").clicked() {
                    job.cancel();
                }
                ui.spinner();
                ui.add(
                    Label::new(small(
                        self.shell.t,
                        format!(
                            "Exporting {:.0}%   •   {}",
                            job.fraction() * 100.,
                            job.path.display()
                        ),
                    ))
                    .truncate(),
                );
            });
        }
    }

    fn heading(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        kit::header(ui, "Log", |ui| {
            if kit::primary(ui, t, "Open…")
                .on_hover_text("Open local log  (Ctrl+O)")
                .clicked()
            {
                self.pick();
            }
            if self.path.is_some() {
                let action = if self.paused { "Resume" } else { "Pause" };
                if ui
                    .button(action)
                    .on_hover_text("Stop or resume polling for new data  (Space)")
                    .clicked()
                {
                    self.pause();
                }
                if ui
                    .selectable_label(self.follow, "Follow")
                    .on_hover_text("Keep the latest matching line selected  (End)")
                    .clicked()
                {
                    self.follow(!self.follow);
                }
                ui.checkbox(&mut self.details, "Details")
                    .on_hover_text("Inspect a line or formatted JSON  (F4)");
            }
        });
    }

    fn path_bar(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ui.horizontal(|ui| {
            if kit::glyph_button(ui, "\u{e711}", "Close log and stop indexing  (Ctrl+W)").clicked()
            {
                self.close();
                return;
            }
            if kit::glyph_button(ui, "\u{e72c}", "Refresh or retry  (F5)").clicked() {
                self.refresh();
            }
            if let Some(stamp) = &self.data.stamp {
                kit::badge(ui, t, &kit::bytes(stamp.len));
            }
            if let Some(path) = &self.path {
                let label = path.display().to_string();
                ui.add(Label::new(small(t, &label)).truncate())
                    .on_hover_text(label);
            }
        });
    }

    fn field_focus(&mut self, name: &str, r: &Response) {
        if self.focus == Some(name) {
            self.focus = None;
            r.request_focus();
        }
    }

    fn filters(&mut self, ui: &mut Ui) {
        let previous = self.query.clone();
        ui.horizontal(|ui| {
            ui.spacing_mut().combo_width = 126.;
            let input = ui.add(
                TextEdit::singleline(&mut self.query.text)
                    .id(Id::new("filter"))
                    .hint_text("Filter lines…  Ctrl+F")
                    .char_limit(512)
                    .desired_width((ui.available_width() - 350.).max(110.))
                    .min_size(vec2(0., 36.))
                    .margin(Margin::symmetric(9, 7)),
            );
            self.field_focus("filter", &input);
            ui.toggle_value(&mut self.query.case, "Aa")
                .on_hover_text("Match case");
            ui.toggle_value(&mut self.query.regex, "Regex")
                .on_hover_text("Use Rust regular expressions");
            ComboBox::from_id_salt("severity")
                .width(126.)
                .selected_text(self.query.severity.name())
                .show_ui(ui, |ui| {
                    for level in Severity::OPTIONS {
                        ui.selectable_value(&mut self.query.severity, level, level.name());
                    }
                });
            if kit::glyph_button(ui, "\u{e711}", "Reset all filters").clicked() {
                self.query = Query::default();
            }
        });
        if previous != self.query {
            self.filter();
        }
    }

    fn status(&self, ui: &mut Ui) {
        let t = self.shell.t;
        let data = &self.data;
        ui.horizontal(|ui| {
            if data.revision != self.revision {
                ui.spinner();
                ui.label(small(t, "Reading log…"));
                return;
            }
            if let Some(issue) = &data.issue {
                ui.add(Label::new(small(t, issue).color(t.warning)).truncate()).on_hover_text(issue);
                return;
            }
            let mode = if self.paused { "Paused" } else if self.follow { "Following" } else { "Live" };
            let mode_color = if self.paused { t.warning } else { t.accent };
            ui.label(RichText::new(mode).font(bold(13.)).color(mode_color));
            if data.scanning() && let Some(stamp) = &data.stamp {
                ui.spinner();
                ui.label(small(t, format!("Indexing {:.0}%", 100. * data.position as f64 / stamp.len as f64)));
            }
            let mut summary = format!("{} matches   •   {} lines", data.count, data.lines);
            if data.pending { summary.push_str("   •   last line partial"); }
            if data.clipped > 0 { summary.push_str(&format!("   •   {} long lines", data.clipped)); }
            let ink = if data.clipped > 0 { t.warning } else { t.sub };
            ui.add(Label::new(small(t, &summary).color(ink)).truncate()).on_hover_text(
                format!("{summary}\nLong lines are searched and displayed through 256 KiB. Export keeps the entire line."));
        });
    }

    fn export_menu(&mut self, ui: &mut Ui) {
        ui.menu_button("Export…", |ui| {
            let count = self.data.count;
            if ui
                .add_enabled(
                    self.data.can_export(),
                    Button::new(format!("Matching lines ({count})   Ctrl+S")),
                )
                .on_disabled_hover_text(
                    "Wait for indexing to finish with at least one matching line.",
                )
                .clicked()
            {
                ui.close();
                self.save_view();
            }
            if ui
                .add_enabled(
                    self.data.page.detail.is_some() && self.data.issue.is_none(),
                    Button::new("Selected line only"),
                )
                .clicked()
                && let (Some(stamp), Some(detail)) = (&self.data.stamp, &self.data.page.detail)
            {
                ui.close();
                self.save(Rows::Selected(stamp.clone(), detail.span));
            }
            if ui
                .add_enabled(
                    !self.marks.items.is_empty(),
                    Button::new(format!("Bookmarks ({})", self.marks.items.len())),
                )
                .clicked()
            {
                ui.close();
                self.save(self.marks.export());
            }
        });
    }

    fn tools(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.;
            ui.spacing_mut().button_padding.x = 8.;
            let available = self.data.page.detail.is_some();
            let first = self.data.page.first;
            let count = self.data.count;
            if icon(ui, available, "\u{e892}", "First match  (Home)") {
                self.navigate(Navigate::Ordinal(0));
            }
            if icon(ui, first > 0, "\u{e76b}", "Previous page  (Page Up)") {
                self.navigate(Navigate::Page(-1));
            }
            if icon(
                ui,
                first + PAGE_ROWS < count,
                "\u{e76c}",
                "Next page  (Page Down)",
            ) {
                self.navigate(Navigate::Page(1));
            }
            if icon(ui, available, "\u{e893}", "Last match and follow  (End)") {
                self.follow(true);
            }
            let r = ui.add(
                TextEdit::singleline(&mut self.go)
                    .id(Id::new("goto"))
                    .hint_text("Line #")
                    .desired_width(77.)
                    .char_limit(20)
                    .min_size(vec2(0., 34.))
                    .margin(Margin::symmetric(7, 6)),
            );
            self.field_focus("goto", &r);
            if icon(
                ui,
                !self.go.is_empty(),
                "\u{e72a}",
                "Go to original line  (Ctrl+G, Enter)",
            ) {
                self.go_to_line();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(self.export.is_none(), |ui| self.export_menu(ui));
                if icon(
                    ui,
                    available,
                    "\u{e8c8}",
                    "Copy displayed line  (Ctrl+Shift+C)",
                ) {
                    self.copy(ui.ctx());
                }
                let marked =
                    self.data.page.detail.as_ref().is_some_and(|d| {
                        self.marks.index(self.data.generation, d.number).is_some()
                    });
                let glyph = if marked { "\u{e735}" } else { "\u{e734}" };
                if icon(ui, available, glyph, "Toggle bookmark  (Ctrl+D)") {
                    self.bookmark();
                }
                if count != 0 {
                    let caption = format!("{}–{}", first + 1, (first + PAGE_ROWS).min(count));
                    ui.add(Label::new(small(t, &caption)).truncate())
                        .on_hover_text(format!("Match positions {caption} of {count}"));
                }
            });
        });
    }

    fn list(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        let saved = self.section == SAVED;
        let page = &self.data.page;
        let (len, selected, scroll) = if saved {
            (
                self.marks.items.len(),
                self.marks.selected,
                &mut self.scroll_marks,
            )
        } else {
            (
                page.rows.len(),
                (page.selected - page.first) as usize,
                &mut self.scroll,
            )
        };
        ui.spacing_mut().item_spacing.y = 2.;
        let h = ui.available_height();
        let mut area = ScrollArea::vertical()
            .id_salt(("lines", saved))
            .max_height(h)
            .auto_shrink([false, false]);
        if std::mem::take(scroll) {
            let y = (selected as f32 + 0.5) * (ROW + 2.) - h / 2.;
            area = area.vertical_scroll_offset(y.max(0.));
        }
        let mut clicked = None;
        let output = area.show_rows(ui, ROW, len, |ui, range| {
            for i in range {
                let item = if saved {
                    &self.marks.items[i].preview
                } else {
                    &page.rows[i]
                };
                let marked = saved
                    || self
                        .marks
                        .index(self.data.generation, item.number)
                        .is_some();
                let r = row(ui, t, item, i == selected, marked);
                if r.clicked() || r.double_clicked() {
                    clicked = Some((i, r.double_clicked()));
                    r.surrender_focus();
                }
                let hint = if saved {
                    self.marks.items[i].path.display().to_string()
                } else {
                    "Double-click for details".to_owned()
                };
                r.on_hover_text(format!(
                    "Line {}   •   {}   •   {hint}",
                    item.number,
                    kit::bytes(item.span.len)
                ));
            }
        });
        if let Some((i, inspect)) = clicked {
            self.details |= inspect;
            if saved {
                self.marks.selected = i;
            } else {
                let ordinal = page.first + i as u64;
                self.follow = false;
                self.clicked = Some(ordinal);
                self.send(Command::Navigate(Navigate::Ordinal(ordinal)));
            }
        } else if !saved
            && self.follow
            && ui.rect_contains_pointer(output.inner_rect)
            && ui.input(|input| input.smooth_scroll_delta.y > 0.)
        {
            self.follow(false);
        }
    }

    fn inspector(&mut self, ui: &mut Ui, compact: bool) {
        let Some(detail) = self.detail().cloned() else {
            return;
        };
        let generation = if self.section == SAVED {
            self.marks.items[self.marks.selected].generation
        } else {
            self.data.generation
        };
        let key = (generation, detail.number, self.section == SAVED);
        let mut reset = self.detail_key != Some(key);
        self.detail_key = Some(key);
        let t = self.shell.t;
        let height = (ui.available_height() - 34.).max(60.);
        kit::panel(ui, t, |ui| {
            ui.set_min_height(height);
            ui.set_max_height(height);
            ui.horizontal(|ui| {
                if compact && ui.button("Rows").clicked() {
                    self.details = false;
                }
                ui.label(
                    RichText::new(format!("#{}", detail.number))
                        .font(bold(14.))
                        .color(t.accent),
                );
                ui.label(RichText::new(detail.level.name()).color(color(t, detail.level)));
                if let Some(json) = &detail.json {
                    if ui
                        .selectable_label(self.prefer_json, "JSON")
                        .on_hover_text("Toggle formatted JSON")
                        .clicked()
                    {
                        self.prefer_json = !self.prefer_json;
                        reset = true;
                    }
                    if self.prefer_json
                        && kit::glyph_button(ui, "\u{e8c8}", "Copy formatted JSON").clicked()
                    {
                        ui.ctx().copy_text(json.clone());
                        self.shell.notice("Formatted JSON copied.");
                    }
                }
            });
            let shown = if self.prefer_json {
                detail.json.as_deref().unwrap_or(&detail.raw)
            } else {
                &detail.raw
            };
            if reset || self.detail_offset >= shown.len() {
                self.detail_offset = 0;
            }
            self.detail_offset = shown.floor_char_boundary(self.detail_offset);
            if shown.len() > DETAIL_BYTES {
                ui.horizontal(|ui| {
                    if icon(
                        ui,
                        self.detail_offset > 0,
                        "\u{e76b}",
                        "Previous text segment",
                    ) {
                        self.detail_offset = shown
                            .ceil_char_boundary(self.detail_offset.saturating_sub(DETAIL_BYTES));
                        reset = true;
                    }
                    if icon(
                        ui,
                        self.detail_offset + DETAIL_BYTES < shown.len(),
                        "\u{e76c}",
                        "Next text segment",
                    ) {
                        self.detail_offset =
                            shown.floor_char_boundary(self.detail_offset + DETAIL_BYTES);
                        reset = true;
                    }
                    ui.label(small(
                        t,
                        format!(
                            "{} / {}",
                            kit::bytes(self.detail_offset as u64),
                            kit::bytes(shown.len() as u64)
                        ),
                    ));
                });
            }
            let mut area = ScrollArea::vertical()
                .id_salt("detail")
                .max_height(ui.available_height().max(32.));
            if reset {
                area = area.vertical_scroll_offset(0.);
            }
            area.show(ui, |ui| {
                ui.label(small(
                    t,
                    format!(
                        "{}   •   byte offset {}",
                        kit::bytes(detail.span.len),
                        detail.span.offset
                    ),
                ));
                if !detail.span.complete {
                    ui.label(small(t, "Partial line • no final newline").color(t.warning));
                }
                if detail.span.clipped() {
                    ui.label(
                        small(
                            t,
                            "Showing first 256 KiB. Export the line to retain all bytes.",
                        )
                        .color(t.warning),
                    );
                } else if detail.lossy {
                    ui.label(
                        small(
                            t,
                            "Invalid or incomplete UTF-8 is displayed as replacement characters.",
                        )
                        .color(t.warning),
                    );
                }
                ui.separator();
                if shown.is_empty() {
                    ui.label(small(t, "(empty line)"));
                } else {
                    let end = shown
                        .floor_char_boundary((self.detail_offset + DETAIL_BYTES).min(shown.len()));
                    ui.add(
                        Label::new(RichText::new(&shown[self.detail_offset..end]).monospace())
                            .wrap()
                            .selectable(true),
                    );
                }
            });
        });
    }

    fn workspace(&mut self, ui: &mut Ui) {
        let size = ui.available_size();
        if !self.details {
            self.list(ui);
        } else if size.x < 780. {
            self.inspector(ui, true);
        } else {
            ui.horizontal_top(|ui| {
                let width = (size.x - ui.spacing().item_spacing.x) * 0.58;
                ui.allocate_ui_with_layout(
                    vec2(width, size.y),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(width);
                        self.list(ui);
                    },
                );
                let remaining = ui.available_width();
                ui.allocate_ui_with_layout(
                    vec2(remaining, size.y),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(remaining);
                        self.inspector(ui, false);
                    },
                );
            });
        }
    }

    pub fn log(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        self.heading(ui);
        if self.path.is_none() {
            ui.add_space(24.);
            kit::empty(
                ui,
                t,
                "\u{e8a5}",
                "Drop a local log here",
                "Or press Ctrl+O to open a UTF-8 log, text file or JSON Lines stream. The original file is never modified.",
            );
            ui.add_space(8.);
            kit::panel(ui, t, |ui| {
                ui.label(kit::section("Read live or inspect a snapshot"));
                ui.label("Follow the latest line, pause updates or jump to a line number. Double-click any line to inspect its full text and available JSON.");
                ui.label(small(
                    t,
                    "Ctrl+D bookmarks a line for this session. Export saved lines before closing.",
                ));
                if ui.button("Keyboard shortcuts").clicked() {
                    self.section = 2;
                }
            });
            return;
        }
        self.path_bar(ui);
        if self.path.is_none() {
            return;
        }
        self.filters(ui);
        self.status(ui);
        self.tools(ui);
        if let Some(error) = &self.data.filter_error {
            ScrollArea::vertical().id_salt("invalid").show(ui, |ui| {
                kit::panel(ui, t, |ui| {
                    ui.colored_label(t.danger, "Cannot apply this filter");
                    ui.add(Label::new(RichText::new(error).monospace()).wrap());
                    ui.label(small(
                        t,
                        "Edit the expression or turn off Regex to search for literal text.",
                    ));
                });
            });
        } else if self.data.page.rows.is_empty() {
            let message = if self.data.issue.is_some() {
                "Check the path and read permissions, then refresh with F5 or open a different file."
            } else if self.data.scanning() || self.data.revision != self.revision {
                "Building the line index…"
            } else if self.data.lines == 0 && self.paused {
                "Empty snapshot. Resume to check for new lines."
            } else if self.data.lines == 0 {
                "This file is empty. Watching for new lines…"
            } else {
                "No matching lines. Edit the filter, choose another level or reset all filters."
            };
            kit::panel(ui, t, |ui| {
                ui.label(message);
            });
        } else {
            self.workspace(ui);
        }
    }

    pub fn saved(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        kit::header(ui, "Bookmarks", |ui| {
            if !self.marks.items.is_empty() {
                if ui
                    .add_enabled(self.export.is_none(), Button::new("Export all…"))
                    .clicked()
                {
                    self.save(self.marks.export());
                }
                ui.checkbox(&mut self.details, "Details");
            }
        });
        if self.marks.items.is_empty() {
            kit::empty(
                ui,
                t,
                "\u{e735}",
                "No saved lines yet",
                "Select a line in Log and press Ctrl+D. Snapshots survive rotation but are cleared when the app closes.",
            );
            if ui.button("Back to log").clicked() {
                self.section = LOG;
            }
            return;
        }
        let current = &self.marks.items[self.marks.selected];
        let path = current.path.display().to_string();
        let jump = current.generation == self.data.generation && self.data.stamp.is_some();
        ui.add(Label::new(small(t, &path)).truncate())
            .on_hover_text(path);
        ui.horizontal(|ui| {
            kit::badge(ui, t, &format!("{} saved", self.marks.items.len()));
            if ui
                .add_enabled(jump, Button::new("Show in log"))
                .on_hover_text("Go to original line and clear filters")
                .on_disabled_hover_text("This snapshot belongs to a previous file or rotation.")
                .clicked()
            {
                self.jump_to_bookmark();
            }
            if ui.button("Copy").clicked() {
                self.copy(ui.ctx());
            }
            if ui.button("Remove").clicked() {
                self.bookmark();
            }
        });
        ui.label(small(
            t,
            "Snapshots are kept for this session only. Export before closing.",
        ));
        if !self.marks.items.is_empty() && self.section == SAVED {
            self.workspace(ui);
        }
    }

    pub fn shortcuts(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        kit::header(ui, "Shortcuts", |ui| {
            if ui.button("Back to log").clicked() {
                self.section = LOG;
            }
        });
        ScrollArea::vertical().id_salt("guide").show(ui, |ui| {
            kit::panel(ui, t, |ui| {
                for (key, action) in [
                    ("Ctrl+O", "Open one local file"), ("Ctrl+W", "Close log and stop indexing"),
                    ("Ctrl+F", "Filter the entire log"),
                    ("Ctrl+G, Enter", "Jump to an original line number"),
                    ("Up / Down", "Previous / next matching line"), ("Shift+F3 / F3", "Previous / next result while filtering"),
                    ("Page Up / Down", "Previous / next page of matches"),
                    ("Home / End", "First match / follow latest"), ("Space", "Pause or resume polling"),
                    ("F4 / double-click", "Inspect text and JSON"), ("F5", "Refresh or retry"),
                    ("Ctrl+D", "Add or remove a bookmark"), ("Ctrl+Shift+C", "Copy the displayed line"),
                    ("Ctrl+S", "Export all matches or all bookmarks"), ("Ctrl+B", "Toggle sidebar"),
                    ("Esc", "Reset focused filter, close details or return to log"),
                ] { kit::property(ui, t, key, action); }
            });
            kit::panel(ui, t, |ui| {
                ui.label(kit::section("Live reading"));
                ui.label("Navigating turns Follow off, but Live still checks for appends. Pause freezes the read boundary. An ellipsis beside the line number means a final newline has not arrived.");
                ui.label("Filters use the first 256 KiB of each line. Export retains the entire matching record. Bookmarks are text snapshots, not pointers into a rotating file.");
                ui.label(small(t, "Warn + includes warnings, errors and fatal lines. Error + includes errors and fatal lines. Level detection is heuristic."));
            });
        });
    }
}
