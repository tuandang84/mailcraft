// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Dedicated read-only Windows search window. No mailbox path, saver, or network services.
use super::{Browser, MailApp, PathBuf};
use crate::Services;

pub struct ArchiveDesk {
    app: MailApp,
    sources: Vec<Browser>,
    results: Vec<(usize, usize)>,
    query: String,
    source: Option<usize>,
    folder: String,
    focus: bool,
    error: String,
}

impl ArchiveDesk {
    pub fn new(paths: Vec<PathBuf>, services: Services) -> Self {
        let mut app = MailApp::new(mailcraft_engine::Session::new(Default::default()), services);
        app.autosave = false;
        app.read_only = true;
        app.fresh_prefs();
        let mut sources = Vec::new();
        let mut error = String::new();
        for path in paths {
            if !path.is_absolute() || !path.is_file() {
                error = tl!("Archive file not found").into();
                continue;
            }
            match Browser::load(&path) {
                Ok(b) => sources.push(b),
                Err(e) => error = e,
            }
        }
        if sources.is_empty() && error.is_empty() {
            error = tl!("No local archive configured").into();
        }
        let mut desk = Self { app, sources, results: Vec::new(), query: String::new(), source: None, folder: String::new(), focus: true, error };
        desk.search();
        desk
    }
    fn search(&mut self) {
        self.results.clear();
        for (i, b) in self.sources.iter_mut().enumerate() {
            if self.source.is_some_and(|s| s != i) {
                continue;
            }
            b.filter.clone_from(&self.query);
            b.folder.clone_from(&self.folder);
            b.filter();
            self.results.extend(b.visible.iter().map(|&j| (i, j)));
        }
        self.results.sort_by_key(|&(i, j)| std::cmp::Reverse(self.sources.get(i).and_then(|b| b.rows.get(j)).map(|r| r.date)));
    }
    pub fn logic(&mut self, ctx: &egui::Context) {
        self.app.logic(ctx);
    }
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.app.apply_language();
        if self.app.fonts_frames < 2 {
            self.app.fonts_frames += 1;
            ctx.request_repaint();
            return;
        }
        self.app.hit.clear();
        self.app.by_hand = crate::owner_input(&ctx);
        crate::keys::gate_main(&mut self.app, &ctx);
        crate::windows::show(&mut self.app, &ctx);
        let name = |b: &Browser| if b.native { "MailCraft" } else { "Thunderbird" };
        egui::CentralPanel::default().show(ui, |ui| {
            ui.add_space(6.0);
            let mut changed = false;
            ui.horizontal_wrapped(|ui| {
                ui.heading("MailCraft Archive");
                ui.separator();
                changed |= ui.selectable_value(&mut self.source, None, tl!("All archives")).changed();
                for (i, b) in self.sources.iter().enumerate() {
                    changed |= ui.selectable_value(&mut self.source, Some(i), format!("{} ({})", name(b), b.rows.len())).changed();
                }
            });
            if changed {
                self.folder.clear();
            }
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                let input = ui.add(egui::TextEdit::singleline(&mut self.query).hint_text(tl!("Search subject or sender")).desired_width(380.0));
                if std::mem::take(&mut self.focus) || ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F)) {
                    input.request_focus();
                }
                changed |= input.changed();
                if ui.button(tl!("Clear")).clicked() {
                    self.query.clear();
                    self.folder.clear();
                    changed = true;
                    input.request_focus();
                }
                egui::ComboBox::from_id_salt("archive_folder")
                    .selected_text(if self.folder.is_empty() { tl!("All folders").to_string() } else { self.folder.clone() })
                    .show_ui(ui, |ui| {
                        changed |= ui.selectable_value(&mut self.folder, String::new(), tl!("All folders")).changed();
                        for (i, b) in self.sources.iter().enumerate() {
                            if self.source.is_some_and(|s| s != i) {
                                continue;
                            }
                            for (f, n) in &b.folders {
                                changed |= ui.selectable_value(&mut self.folder, f.clone(), format!("{f} ({n})")).changed();
                            }
                        }
                    });
                if changed {
                    self.search();
                }
                ui.label(format!("{} / {}", self.results.len(), self.sources.iter().map(|b| b.rows.len()).sum::<usize>()));
            });
            if !self.error.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &self.error);
            }
            ui.separator();
            let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
            if changed {
                area = area.vertical_scroll_offset(0.0);
            }
            area.show_rows(ui, 49.0, self.results.len(), |ui, range| {
                for pos in range {
                    let Some(&(i, j)) = self.results.get(pos) else { continue };
                    let Some(b) = self.sources.get(i) else { continue };
                    let Some(row) = b.rows.get(j) else { continue };
                    let date = if row.date == 0 { String::new() } else { self.app.session.local(row.date).date.iso() };
                    let title = if row.subject.is_empty() { tl!("(No subject)").to_string() } else { row.subject.clone() };
                    let detail = format!("{date}   ·   {}   ·   {}   ·   {}", name(b), row.sender, row.folder);
                    let (rect, res) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 49.0), egui::Sense::click());
                    let paint = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                    if res.hovered() || res.has_focus() {
                        paint.rect_filled(rect, 4.0, ui.visuals().widgets.hovered.bg_fill);
                    }
                    for (y, text, size, color) in
                        [(4.0, title, 15.0, ui.visuals().text_color()), (26.0, detail, 12.0, ui.visuals().weak_text_color())]
                    {
                        paint.text(rect.min + egui::vec2(7.0, y), egui::Align2::LEFT_TOP, text, egui::FontId::proportional(size), color);
                    }
                    if res.clicked() {
                        if let Err(e) = b.open(&mut self.app, row.id) {
                            self.error = e;
                        }
                        ctx.request_repaint();
                    }
                }
            });
        });
        if !std::mem::take(&mut self.app.windows.dialog_shown) {
            crate::dialogs::show(&mut self.app, &ctx);
        }
        self.app.by_hand = false;
    }
}
