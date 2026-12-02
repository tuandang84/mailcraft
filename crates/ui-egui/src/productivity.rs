// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Small forms for saved searches, Quick Steps, templates and recipient groups.
use crate::{MailApp, theme::Tokens};
use egui::{RichText, Ui, vec2};
use mailcraft_model::{FolderKind, Id};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Searches,
    Steps,
    Templates,
    Groups,
}
impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Searches => "searchFolders",
            Self::Steps => "quickSteps",
            Self::Templates => "templates",
            Self::Groups => "contactGroups",
        }
    }
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Searches => tl_later!("Search Folders"),
            Self::Steps => tl_later!("Action Shortcuts"),
            Self::Templates => tl_later!("Mail Templates"),
            Self::Groups => tl_later!("Contact Groups"),
        }
    }
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "searchFolders" => Some(Self::Searches),
            "quickSteps" => Some(Self::Steps),
            "templates" => Some(Self::Templates),
            "contactGroups" => Some(Self::Groups),
            _ => None,
        }
    }
}

pub struct Dialog {
    pub(crate) kind: Kind,
    selected: Option<String>,
    name: String,
    query: String,
    scope: String,
    folder: Id,
    mark_read: Option<bool>,
    flagged: Option<bool>,
    category: String,
    destination: String,
    move_folder: Id,
    members: String,
    field: String,
    error: String,
}
impl Dialog {
    pub(crate) fn new(kind: Kind, app: &MailApp) -> Self {
        Self {
            kind,
            selected: None,
            name: String::new(),
            query: if app.session.view.search.is_empty() { "is:unread".into() } else { app.session.view.search.clone() },
            scope: "mailbox".into(),
            folder: app.session.view.folder,
            mark_read: Some(true),
            flagged: None,
            category: String::new(),
            destination: "none".into(),
            move_folder: app.session.view.folder,
            members: String::new(),
            field: "to".into(),
            error: String::new(),
        }
    }
    fn names(&self, app: &MailApp) -> Vec<String> {
        let p = &app.session.mailbox.productivity;
        match self.kind {
            Kind::Searches => p.searches.iter().map(|x| x.name.clone()).collect(),
            Kind::Steps => p.quick_steps.iter().map(|x| x.name.clone()).collect(),
            Kind::Templates => p.templates.iter().map(|x| x.name.clone()).collect(),
            Kind::Groups => p.groups.iter().map(|x| x.name.clone()).collect(),
        }
    }
    fn select(&mut self, app: &MailApp, name: &str) {
        self.name = name.into();
        self.selected = Some(name.into());
        self.error.clear();
        let p = &app.session.mailbox.productivity;
        match self.kind {
            Kind::Searches => {
                if let Some(x) = p.searches.iter().find(|x| x.name == name) {
                    self.query = x.query.clone();
                    self.folder = x.folder;
                    self.scope = serde_json::to_value(x.scope).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| "mailbox".into());
                }
            }
            Kind::Steps => {
                if let Some(x) = p.quick_steps.iter().find(|x| x.name == name) {
                    self.mark_read = x.mark_read;
                    self.flagged = x.flagged;
                    self.category = x.category.clone().unwrap_or_default();
                    self.move_folder = x.folder.unwrap_or(self.folder);
                    self.destination = if x.archive {
                        "archive"
                    } else if x.folder.is_some() {
                        "move"
                    } else {
                        "none"
                    }
                    .into();
                }
            }
            Kind::Groups => {
                if let Some(x) = p.groups.iter().find(|x| x.name == name) {
                    self.members = mailcraft_model::format_list(&x.members);
                }
            }
            Kind::Templates => {}
        }
    }
    fn execute(&mut self, app: &mut MailApp, command: &str, params: Value) -> bool {
        match app.run(command, params) {
            Ok(_) => {
                self.error.clear();
                true
            }
            Err(e) => {
                self.error = e;
                false
            }
        }
    }
    pub(crate) fn show(&mut self, app: &mut MailApp, ui: &mut Ui) -> bool {
        let t = Tokens::get(ui.ctx());
        let mut done = false;
        let names = self.names(app);
        if names.is_empty() {
            ui.label(tl!("No saved items yet. Create one below."));
        } else {
            egui::ScrollArea::vertical().id_salt("productivity_items").max_height(135.0).show(ui, |ui| {
                for (index, name) in names.iter().enumerate() {
                    let b = ui.selectable_label(self.selected.as_ref() == Some(name), name);
                    app.hit.add("productivityItem", index as u64, b.rect);
                    if b.clicked() {
                        self.select(app, name);
                    }
                }
            });
        }
        ui.horizontal(|ui| {
            if ui.button(tl!("New")).clicked() {
                let kind = self.kind;
                *self = Self::new(kind, app);
            }
            let b = ui.add_enabled(self.selected.is_some(), egui::Button::new(tl!("Delete Saved Item")));
            app.hit.add("productivityDelete", 0, b.rect);
            if b.clicked()
                && let Some(name) = self.selected.clone()
            {
                let command = match self.kind {
                    Kind::Searches => "searchFolders.remove",
                    Kind::Steps => "quickSteps.remove",
                    Kind::Templates => "templates.remove",
                    Kind::Groups => "contactGroups.remove",
                };
                if self.execute(app, command, json!({"name": name})) {
                    self.selected = None;
                    self.name.clear();
                }
            }
        });
        ui.separator();
        ui.label(tl!("Name"));
        let name = ui.add(egui::TextEdit::singleline(&mut self.name).char_limit(200).desired_width(f32::INFINITY));
        app.hit.add("productivityName", 0, crate::text_menu::field(name).rect);
        match self.kind {
            Kind::Searches => {
                ui.label(tl!("Search query"));
                let q = ui.add(egui::TextEdit::singleline(&mut self.query).char_limit(2000).desired_width(f32::INFINITY));
                app.hit.add("productivityQuery", 0, crate::text_menu::field(q).rect);
                ui.horizontal_wrapped(|ui| {
                    for (label, query) in [(tl!("Unread"), "is:unread"), (tl!("Flagged"), "is:flagged"), (tl!("Has Attachments"), "has:attachment")] {
                        if ui.small_button(label).clicked() {
                            self.query = query.into();
                        }
                    }
                });
                ui.label(tl!("Look in"));
                folder_picker(ui, app, "search_source", &mut self.folder);
                egui::ComboBox::from_id_salt("saved_search_scope").selected_text(scope_label(&self.scope)).show_ui(ui, |ui| {
                    for value in ["folder", "subfolders", "mailbox", "everywhere"] {
                        ui.selectable_value(&mut self.scope, value.into(), scope_label(value));
                    }
                });
                ui.label(
                    RichText::new(tl!("Search Folders show matching mail as it changes. Removing a search never deletes mail."))
                        .small()
                        .color(t.text_dim),
                );
            }
            Kind::Steps => {
                egui::ComboBox::from_id_salt("quick_step_read").selected_text(read_label(self.mark_read)).show_ui(ui, |ui| {
                    for value in [None, Some(true), Some(false)] {
                        ui.selectable_value(&mut self.mark_read, value, read_label(value));
                    }
                });
                egui::ComboBox::from_id_salt("quick_step_flag").selected_text(flag_label(self.flagged)).show_ui(ui, |ui| {
                    for value in [None, Some(true), Some(false)] {
                        ui.selectable_value(&mut self.flagged, value, flag_label(value));
                    }
                });
                ui.label(tl!("Category (optional; use an existing category)"));
                ui.add(egui::TextEdit::singleline(&mut self.category).char_limit(200).desired_width(f32::INFINITY));
                egui::ComboBox::from_id_salt("quick_step_action").selected_text(destination_label(&self.destination)).show_ui(ui, |ui| {
                    for value in ["none", "move", "archive"] {
                        ui.selectable_value(&mut self.destination, value.into(), destination_label(value));
                    }
                });
                if self.destination == "move" {
                    folder_picker(ui, app, "quick_step_folder", &mut self.move_folder);
                }
                ui.label(
                    RichText::new(tl!("Runs on the selected mail as one Undo step. Move stays within the same account.")).small().color(t.text_dim),
                );
            }
            Kind::Templates => {
                ui.label(tl!("Save the message you are writing as a reusable template, including formatting and files."));
                if let Some(c) = &app.session.compose {
                    ui.label(format!("{}: {}", tl!("Subject"), c.subject));
                } else {
                    ui.label(RichText::new(tl!("Start a new message to create a template.")).color(t.text_dim));
                }
            }
            Kind::Groups => {
                ui.label(tl!("Members (email addresses separated by semicolons)"));
                let r = ui.add(egui::TextEdit::multiline(&mut self.members).char_limit(32_000).desired_rows(3).desired_width(f32::INFINITY));
                app.hit.add("productivityMembers", 0, crate::text_menu::field(r).rect);
                ui.horizontal(|ui| {
                    ui.label(tl!("Recipient line"));
                    egui::ComboBox::from_id_salt("group_recipient_line").selected_text(&self.field).show_ui(ui, |ui| {
                        for value in ["to", "cc", "bcc"] {
                            ui.selectable_value(&mut self.field, value.into(), value.to_ascii_uppercase());
                        }
                    });
                });
                ui.label(
                    RichText::new(tl!("Members expand into explicit addresses before sending. Choose Bcc to hide members from each other."))
                        .small()
                        .color(t.text_dim),
                );
            }
        }
        if !self.error.is_empty() {
            ui.label(RichText::new(&self.error).color(t.red));
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            let save_label = if self.kind == Kind::Templates { tl!("Save Current Message as Template") } else { tl!("Save") };
            let can_save = !self.name.trim().is_empty() && (self.kind != Kind::Templates || app.session.compose.is_some());
            let save = ui.add_enabled(can_save, egui::Button::new(save_label));
            app.hit.add("productivitySave", 0, save.rect);
            if save.clicked() {
                let (command, mut params) = match self.kind {
                    Kind::Searches => ("searchFolders.save", json!({"query": self.query, "folder": self.folder, "scope": self.scope})),
                    Kind::Steps => {
                        let mut v = json!({});
                        if let Some(value) = self.mark_read {
                            v["markRead"] = json!(value);
                        }
                        if let Some(value) = self.flagged {
                            v["flagged"] = json!(value);
                        }
                        if !self.category.trim().is_empty() {
                            v["category"] = json!(self.category);
                        }
                        if self.destination == "move" {
                            v["folder"] = json!(self.move_folder);
                        }
                        if self.destination == "archive" {
                            v["archive"] = json!(true);
                        }
                        ("quickSteps.new", v)
                    }
                    Kind::Templates => ("templates.save", json!({})),
                    Kind::Groups => ("contactGroups.save", json!({"members": self.members.replace(['\r', '\n'], "; ")})),
                };
                params["name"] = json!(self.name);
                if self.execute(app, command, params) {
                    self.selected = Some(self.name.clone());
                }
            }
            let action = match self.kind {
                Kind::Searches => tl!("Open Search"),
                Kind::Steps => tl!("Run on Selected Mail"),
                Kind::Templates => tl!("New from Template"),
                Kind::Groups => tl!("New Email to Group"),
            };
            let b = ui.add_enabled(self.selected.is_some(), egui::Button::new(action));
            app.hit.add("productivityRun", 0, b.rect);
            if b.clicked()
                && let Some(name) = self.selected.clone()
            {
                let command = match self.kind {
                    Kind::Searches => "searchFolders.open",
                    Kind::Steps => "quickSteps.run",
                    Kind::Templates => "templates.new",
                    Kind::Groups => "contactGroups.email",
                };
                let params = if self.kind == Kind::Groups { json!({"name": name, "field": self.field}) } else { json!({"name": name}) };
                done = self.execute(app, command, params);
            }
            if self.kind == Kind::Groups {
                let b = ui.add_enabled(self.selected.is_some() && app.session.compose.is_some(), egui::Button::new(tl!("Insert in Current Message")));
                if b.clicked()
                    && let Some(name) = self.selected.clone()
                {
                    done = self.execute(app, "contactGroups.insert", json!({"name": name, "field": self.field}));
                }
            }
            if ui.button(tl!("Close")).clicked() {
                done = true;
            }
        });
        done
    }
}
fn scope_label(value: &str) -> &'static str {
    match value {
        "folder" => tl!("Current Folder"),
        "subfolders" => tl!("Subfolders"),
        "everywhere" => tl!("All Mailboxes"),
        _ => tl!("Current Mailbox"),
    }
}
fn destination_label(value: &str) -> &'static str {
    match value {
        "move" => tl!("Move to Folder"),
        "archive" => tl!("Archive"),
        _ => tl!("Keep in Current Folder"),
    }
}
fn read_label(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => tl!("Mark as Read"),
        Some(false) => tl!("Mark as Unread"),
        None => tl!("Keep Read Status"),
    }
}
fn flag_label(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => tl!("Flag for Follow Up"),
        Some(false) => tl!("Clear Flag"),
        None => tl!("Keep Flag Status"),
    }
}
fn folder_picker(ui: &mut Ui, app: &MailApp, salt: &str, id: &mut Id) {
    let folders: Vec<_> = app
        .session
        .mailbox
        .folders
        .iter()
        .filter(|f| f.kind != FolderKind::Outbox)
        .take(40_000)
        .map(|f| {
            let account = app.session.mailbox.account(f.account).map_or("", |a| a.email.as_str());
            (f.id, format!("{} — {}", account, crate::nav::folder_path(&app.session.mailbox, f.id)))
        })
        .collect();
    let selected = folders.iter().find(|(key, _)| key == id).map_or(tl!("Choose Folder"), |(_, name)| name.as_str());
    egui::ComboBox::from_id_salt(salt).selected_text(selected).width(430.0).show_ui(ui, |ui| {
        for (key, name) in &folders {
            ui.selectable_value(id, *key, name);
        }
    });
}

pub(crate) fn pane(app: &mut MailApp, ui: &mut Ui) {
    let folders = app.session.mailbox.productivity.searches.clone();
    for (index, folder) in folders.iter().enumerate() {
        let current = mailcraft_engine::cmd::productivity::current_search(&app.session).is_some_and(|f| f.name == folder.name);
        let b = ui.add_sized(vec2(ui.available_width() - 8.0, 24.0), egui::Button::new(&folder.name).selected(current));
        app.hit.add("searchFolder", index as u64, b.rect);
        if b.clicked() {
            let _ = app.run("searchFolders.open", json!({"name": folder.name}));
        }
    }
    let manage = ui.small_button(tl!("Manage Search Folders…"));
    app.hit.add("searchFoldersManage", 0, manage.rect);
    if manage.clicked() {
        let _ = app.run("ui.dialog", json!({"name": "searchFolders"}));
    }
}
