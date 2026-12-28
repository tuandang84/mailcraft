// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Independent of the PST, including its server-backed Archive folder.
use crate::MailApp;
use mailcraft_archive::{Entry, Store};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

fn config() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("MailCraft/archive-zstd.path"))
}
pub(super) fn configured() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| config().is_some_and(|p| p.is_file()))
}
pub(super) fn rolling(app: &MailApp) -> Option<&str> {
    app.session.mailbox.archive_policy.as_ref().map(|p| p.path.as_str()).filter(|p| mailcraft_engine::archive::compressed(std::path::Path::new(p)))
}
pub(super) struct Browser {
    pub(super) layer: Option<egui::LayerId>,
    store: Store,
    native: bool,
    rows: Vec<Entry>,
    folders: BTreeMap<String, usize>,
    filter: String,
    folder: String,
    visible: Vec<usize>,
    error: String,
}
impl Browser {
    fn load(path: &std::path::Path) -> Result<Self, String> {
        let store = Store::open(path, false).map_err(|e| e.to_string())?;
        let native = store.is_native().map_err(|e| e.to_string())?;
        let rows = store.list().map_err(|e| e.to_string())?;
        let mut folders = BTreeMap::new();
        for row in &rows {
            *folders.entry(row.folder.clone()).or_default() += 1;
        }
        Ok(Self {
            layer: None,
            store,
            native,
            visible: (0..rows.len()).collect(),
            rows,
            folders,
            filter: String::new(),
            folder: String::new(),
            error: String::new(),
        })
    }
    fn filter(&mut self) {
        let q = self.filter.trim().to_lowercase();
        self.visible = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                (self.folder.is_empty() || r.folder == self.folder)
                    && (q.is_empty() || r.subject.to_lowercase().contains(&q) || r.sender.to_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect();
    }
    fn open(&self, app: &mut MailApp, id: i64) -> Result<(), String> {
        if self.native {
            let data = self.store.native(id).map_err(|e| e.to_string())?;
            let mut msg: mailcraft_model::Message = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
            if self.store.lookup(&mailcraft_engine::pst_store::message_fingerprint(&msg)?).map_err(|e| e.to_string())? != Some(id) {
                return Err(tl!("Damaged archive message").into());
            }
            let bytes = if let Some(raw) = msg.original_bytes().filter(|_| !msg.parts_removed) {
                raw.to_vec()
            } else {
                mailcraft_mime_model::write(
                    &msg,
                    &mailcraft_mime_model::WriteOptions { include_bcc: false, offset_minutes: app.session.offset_at(msg.date) },
                )
            };
            msg.id = 0;
            msg.account = 0;
            msg.folder = 0;
            app.windows.add_file(Arc::new(msg), Arc::new(bytes))?;
            return Ok(());
        }
        let bytes = self.store.eml(id).map_err(|e| e.to_string())?;
        let msg = mailcraft_engine::io::parse_unfiled("archive.eml", &bytes).map_err(|e| e.to_string())?;
        app.windows.add_file(Arc::new(msg), Arc::new(bytes))?;
        Ok(())
    }
}
pub(super) fn command(app: &mut MailApp, id: &str) -> Result<Value, String> {
    if id == "ui.localArchive"
        && let Some(path) = rolling(app)
        && (std::path::Path::new(path).exists() || !configured())
    {
        let view = Browser::load(std::path::Path::new(path))?;
        let policy = app.session.mailbox.archive_policy.as_ref().ok_or_else(|| tl!("Configure an archive first").to_string())?;
        view.store.check_owner(&policy.key).map_err(|e| e.to_string())?;
        let count = view.rows.len();
        app.local_archive = Some(view);
        app.ui.backstage = false;
        return Ok(json!({"messages":count}));
    }
    let path = config()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| p.is_absolute())
        .ok_or_else(|| tl!("No local archive configured").to_string())?;
    let copying = id == "ui.copyToLocalArchive";
    if copying {
        let r = app.execute("file.exportMessage", json!({}))?;
        let bytes = r
            .get("data")
            .and_then(Value::as_str)
            .and_then(crate::files::base64_lite::decode)
            .ok_or_else(|| tl!("Could not export this message").to_string())?;
        Store::open(&path, true).and_then(|mut s| s.copy_eml(&bytes)).map_err(|e| e.to_string())?;
    }
    let mut view = Browser::load(&path)?;
    if copying {
        view.folder = "MailCraft".into();
        view.filter();
    }
    let count = view.rows.len();
    app.local_archive = Some(view);
    app.ui.backstage = false;
    Ok(json!({"messages":count}))
}
pub(super) fn show(app: &mut MailApp, ctx: &egui::Context) {
    let Some(mut view) = app.local_archive.take() else { return };
    let mut open = true;
    let mut selected = None;
    let mut copy = false;
    let mut switch = None;
    let response = egui::Window::new(tl!("Archive · Zstd 6"))
        .open(&mut open)
        .default_size(egui::vec2(950.0, 610.0))
        .min_size(egui::vec2(540.0, 300.0))
        .show(ctx, |ui| {
            if rolling(app).is_some() && configured() {
                ui.horizontal(|ui| {
                    if ui.selectable_label(view.native, tl!("MailCraft")).clicked() {
                        switch = Some("ui.localArchive");
                    }
                    if ui.selectable_label(!view.native, tl!("Thunderbird")).clicked() {
                        switch = Some("legacy");
                    }
                });
            }
            ui.horizontal_wrapped(|ui| {
                let mut changed =
                    ui.add(egui::TextEdit::singleline(&mut view.filter).hint_text(tl!("Search subject or sender")).desired_width(260.0)).changed();
                egui::ComboBox::from_id_salt("compressed_folders")
                    .selected_text(if view.folder.is_empty() { tl!("All folders").to_string() } else { view.folder.clone() })
                    .show_ui(ui, |ui| {
                        changed |= ui.selectable_value(&mut view.folder, String::new(), tl!("All folders")).changed();
                        for (folder, n) in &view.folders {
                            changed |= ui.selectable_value(&mut view.folder, folder.clone(), format!("{folder} ({n})")).changed();
                        }
                    });
                if changed {
                    view.filter();
                }
                ui.label(format!("{} / {}", view.visible.len(), view.rows.len()));
                if !view.native {
                    copy =
                        ui.button(tl!("Copy selected mail from mailbox")).on_hover_text(tl!("Keeps the original in the working mailbox")).clicked();
                }
            });
            if !view.error.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &view.error);
            }
            ui.separator();
            egui::ScrollArea::vertical().id_salt(("zstd", &view.folder, &view.filter)).show_rows(ui, 46.0, view.visible.len(), |ui, range| {
                for i in range {
                    let Some(row) = view.visible.get(i).and_then(|&j| view.rows.get(j)) else { continue };
                    let date = if row.date == 0 { String::new() } else { app.session.local(row.date).date.iso() };
                    let subject = if row.subject.is_empty() { tl!("(No subject)").to_string() } else { row.subject.clone() };
                    let label = format!("{date}   ·   {}   ·   {} KB   ·   {}", row.folder, row.bytes.div_ceil(1024), row.sender);
                    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 46.0), egui::Sense::click());
                    let paint = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                    if response.hovered() || response.has_focus() {
                        paint.rect_filled(rect, 4.0, ui.visuals().widgets.hovered.bg_fill);
                    }
                    paint.text(
                        rect.min + egui::vec2(6.0, 4.0),
                        egui::Align2::LEFT_TOP,
                        subject,
                        egui::FontId::proportional(15.0),
                        ui.visuals().text_color(),
                    );
                    paint.text(
                        rect.min + egui::vec2(6.0, 25.0),
                        egui::Align2::LEFT_TOP,
                        label,
                        egui::FontId::proportional(12.0),
                        ui.visuals().weak_text_color(),
                    );
                    if response.clicked() {
                        selected = Some(row.id);
                    }
                }
            });
        });
    view.layer = response.map(|r| r.response.layer_id);
    if let Some(id) = selected {
        view.error = view.open(app, id).err().unwrap_or_default();
    }
    if open {
        app.local_archive = Some(view);
        if let Some(id) = switch
            && let Err(e) = command(app, id)
        {
            app.status(e);
        }
    }
    if copy {
        let _ = app.run("ui.copyToLocalArchive", json!({}));
    }
}
#[cfg(windows)]
mod desktop;
#[cfg(windows)]
pub use desktop::ArchiveDesk;
#[cfg(test)]
#[path = "local_archive_tests.rs"]
mod tests;
