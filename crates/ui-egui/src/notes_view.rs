// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Local notes. Keep the text in the mailbox, including while switching modules.

use crate::{
    MailApp,
    theme::{Tokens, regular, semibold},
};
use egui::{Align2, Color32, Frame, Sense, Stroke, Ui, vec2};
use mailcraft_engine::cmd::notes;
use mailcraft_model::{Id, Note};
use serde_json::json;
use std::sync::Arc;

#[derive(Clone)]
struct Rows {
    rev: u64,
    query: String,
    ids: Arc<Vec<Id>>,
}

fn rows(app: &MailApp, ui: &Ui) -> Arc<Vec<Id>> {
    let slot = egui::Id::unique("note_rows").with(app.session.openings());
    let rev = app.session.rev();
    let query = &app.session.view.note_search;
    if let Some(old) = ui.data(|d| d.get_temp::<Rows>(slot))
        && old.rev == rev
        && old.query == *query
    {
        return old.ids;
    }
    let ids = Arc::new(notes::matching(&app.session, query).into_iter().map(|n| n.id).collect::<Vec<_>>());
    ui.data_mut(|d| d.insert_temp(slot, Rows { rev, query: query.clone(), ids: ids.clone() }));
    ids
}

fn ink(t: &Tokens, color: &str) -> Color32 {
    match color {
        "blue" => t.blue,
        "green" => t.icon_green,
        "pink" => t.red.lerp_to_gamma(t.icon_purple, 0.5),
        "white" => t.ink_on_dark,
        _ => t.icon_yellow,
    }
}

pub fn show(app: &mut MailApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let ids = rows(app, ui);
    let focus = app.note_focus.take().is_some_and(|(opening, id)| opening == app.session.openings() && Some(id) == app.session.sel.note);
    egui::Panel::left("notes_list").default_size(300.0).size_range(180.0..=460.0).resizable(true).frame(Frame::NONE.fill(t.panel)).show(ui, |ui| {
        crate::nav::module_foot(app, ui);
        Frame::NONE.inner_margin(12).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading(tl!("Notes"));
                if !app.session.view.note_search.is_empty() && ui.button(tl!("Clear search")).clicked() {
                    let _ = app.run("notes.search", json!({"query":""}));
                }
            });
        });
        if ids.is_empty() && !app.session.view.note_search.is_empty() {
            ui.label(tl!("No matching notes"));
        }
        let scroll = egui::ScrollArea::vertical().id_salt("note_list");
        let scroll = if focus { scroll.vertical_scroll_offset(0.0) } else { scroll };
        scroll.show_rows(ui, 68.0, ids.len(), |ui, range| {
            for &id in ids.get(range).unwrap_or_default() {
                let Some(note) = app.session.mailbox.notes.get(&id) else { continue };
                let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 68.0), Sense::click());
                app.hit.add("note", id, r);
                let selected = app.session.sel.note == Some(id);
                let p = ui.painter_at(r.shrink(3.0));
                let color = ink(&t, &note.color);
                let fill = if selected {
                    t.selection
                } else if response.hovered() {
                    t.hover
                } else {
                    t.surface.lerp_to_gamma(color, 0.09)
                };
                p.rect_filled(r.shrink(3.0), 5.0, fill);
                p.rect_filled(egui::Rect::from_min_size(r.min + vec2(7.0, 9.0), vec2(5.0, 50.0)), 2.0, color);
                let preview: String = note.text.chars().take(320).collect();
                let mut lines = preview.lines().map(str::trim).filter(|line| !line.is_empty());
                let title = lines.next().unwrap_or(tl!("Untitled note"));
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
                p.text(r.min + vec2(22.0, 12.0), Align2::LEFT_TOP, title, semibold(15.0), t.text);
                p.text(r.min + vec2(22.0, 37.0), Align2::LEFT_TOP, lines.next().unwrap_or_default(), regular(13.0), t.text_dim);
                if response.clicked() {
                    let _ = app.run("notes.select", json!({"id":id}));
                }
            }
        });
    });
    egui::CentralPanel::default().frame(Frame::NONE.fill(t.canvas).inner_margin(16)).show(ui, |ui| {
        if let Some(note) = app.session.sel.note.and_then(|id| app.session.mailbox.notes.get(&id)).cloned() {
            ui.push_id((app.session.openings(), app.session.restored(), note.id), |ui| editor(app, ui, &note, &t, focus));
        } else {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.32);
                ui.heading(if ids.is_empty() { tl!("No notes to display") } else { tl!("Select a note") });
                let new = ui.button(tl!("New Note"));
                app.hit.add("noteNew", 0, new.rect);
                if new.clicked() {
                    let _ = app.run("notes.new", json!({}));
                }
            });
        }
    });
}

fn editor(app: &mut MailApp, ui: &mut Ui, n: &Note, t: &Tokens, focus: bool) {
    ui.horizontal_wrapped(|ui| {
        for (i, (code, label)) in
            [("yellow", tl!("Yellow")), ("green", tl!("Green")), ("blue", tl!("Blue")), ("pink", tl!("Pink")), ("white", tl!("White"))]
                .into_iter()
                .enumerate()
        {
            let (r, resp) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
            app.hit.add("noteColor", i as u64, r);
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
            ui.painter().circle(r.center(), 10.0, ink(t, code), Stroke::new(1.0, t.border_strong));
            if code == n.color || resp.has_focus() || resp.hovered() {
                ui.painter().circle_stroke(r.center(), 13.0, Stroke::new(2.0, t.accent_text));
            }
            if resp.on_hover_text(label).clicked() && n.color != code {
                let _ = app.run("notes.edit", json!({"id": n.id,"color":code}));
            }
        }
        ui.menu_button(tl!("Categories"), |ui| {
            let slot = ui.scope_id().with("note_category");
            let mut name = ui.data(|d| d.get_temp::<String>(slot)).unwrap_or_default();
            let mut toggle = None;
            ui.horizontal(|ui| {
                let field = ui.add(egui::TextEdit::singleline(&mut name).char_limit(mailcraft_model::MAX_NAME).hint_text(tl!("Category name")));
                if (ui.button(tl!("Add")).clicked() || field.lost_focus() && crate::keys::enter(ui.ctx(), ui.layer_id())) && !name.trim().is_empty() {
                    if !n.categories.iter().any(|c| c.to_lowercase() == name.trim().to_lowercase()) {
                        toggle = Some(name.trim().to_owned());
                    }
                    name.clear();
                }
            });
            ui.data_mut(|d| d.insert_temp(slot, name));
            egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                let mut seen = std::collections::HashSet::new();
                for c in n.categories.iter().chain(app.session.mailbox.categories.iter().map(|c| &c.name)).take(512) {
                    if seen.insert(c.to_lowercase()) && ui.selectable_label(n.categories.contains(c), c).clicked() {
                        toggle = Some(c.clone());
                    }
                }
            });
            if let Some(name) = toggle {
                if let Err(e) = app.run("notes.edit", json!({"id":n.id,"toggleCategory":name})) {
                    app.status(e);
                }
                ui.close();
            }
        });
        if n.modified != 0 {
            ui.weak(crate::dates::medium_time(app.session.local(n.modified), app.session.prefs.twelve_hour));
        }
    });
    if !n.categories.is_empty() {
        ui.label(n.categories.iter().take(16).map(|s| s.chars().take(80).collect::<String>()).collect::<Vec<_>>().join(", "));
    }
    ui.add_space(10.0);
    let color = ink(t, &n.color);
    let paper = if n.color == "white" { t.surface } else { t.surface.lerp_to_gamma(color, 0.14) };
    Frame::NONE.fill(paper).inner_margin(16).corner_radius(7).show(ui, |ui| {
        ui.set_min_size(ui.available_size());
        egui::ScrollArea::vertical().show(ui, |ui| {
            if n.text.chars().nth(notes::MAX_BODY).is_some() {
                ui.label(tl!("This note is too long to edit. Showing a preview."));
                ui.label(n.text.chars().take(notes::MAX_BODY).collect::<String>());
                return;
            }
            let mut body = n.text.clone();
            let edit = egui::TextEdit::multiline(&mut body)
                .font(regular(17.0))
                .text_color(t.text)
                .frame(Frame::NONE)
                .hint_text(tl!("Write a note…"))
                .char_limit(notes::MAX_BODY)
                .desired_width(f32::INFINITY)
                .desired_rows(10);
            let response = ui.add_sized(ui.available_size_before_wrap(), edit);
            if focus {
                response.request_focus();
            }
            app.hit.add("noteBody", n.id, response.rect);
            if response.changed()
                && body != n.text
                && let Err(e) = app.run("notes.edit", json!({"id":n.id,"body":body}))
            {
                app.status(e);
            }
        });
    });
}
