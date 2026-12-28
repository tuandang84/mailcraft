// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! A separately owned read-only archive session; workers never save an old working snapshot.
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use egui::{RichText, Ui};
use mailcraft_engine::{Session, archive as engine};
use serde_json::{Value, json};

use crate::{MailApp, Services};

#[derive(Default)]
pub(crate) struct State {
    copying: Option<Receiver<Result<engine::Receipt, String>>>,
    saving: Option<(engine::Receipt, u64)>,
    pub(crate) opening: Option<Receiver<Result<engine::Opened, String>>>,
    pub(crate) viewer: Option<Viewer>,
    open_wanted: bool,
    continue_run: bool,
    pub(super) last_input: f64,
    retry_after: f64,
    pub(crate) last_report: Option<Value>,
    search: Option<Search>,
}

struct Search {
    progress: Option<Receiver<(usize, Vec<mailcraft_model::Id>)>>,
    scanned: usize,
    query: String,
    ready_at: Option<f64>,
    pending: Option<Receiver<Result<engine::Searched, String>>>,
    cancel: Arc<AtomicBool>,
    found: engine::Searched,
}

impl Search {
    fn waiting(query: String, ready_at: f64) -> Self {
        Self {
            progress: None,
            scanned: 0,
            query,
            ready_at: Some(ready_at),
            pending: None,
            cancel: Arc::default(),
            found: engine::Searched { ids: Vec::new(), unreadable: 0 },
        }
    }

    fn running(&self) -> bool {
        self.ready_at.is_some() || self.pending.is_some()
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub(crate) struct Viewer {
    pub(crate) app: Box<MailApp>,
    layer: Option<egui::LayerId>,
    lease: Arc<engine::Lease>,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        // Drop its entire session, cached list and resident content before releasing store metadata.
        if let Some(ctx) = &self.app.ctx {
            crate::reading::forget_place(ctx, PLACE);
        }
        self.app.archive.search = None;
        self.app.session.replace_mailbox(Default::default());
    }
}

const PLACE: crate::reading::Place = crate::reading::Place::Window(u64::MAX - 1);

pub(crate) fn has_keyboard(app: &MailApp, ctx: &egui::Context) -> bool {
    app.archive.viewer.as_ref().is_some_and(|viewer| {
        viewer.layer == Some(crate::keys::active(ctx)) || (viewer.app.dialog.is_some() && crate::keys::active(ctx) == crate::keys::dialog_layer())
    })
}

pub(crate) fn busy(app: &MailApp) -> bool {
    app.archive.copying.is_some() || app.archive.saving.is_some()
}

pub(crate) fn in_use(app: &MailApp) -> bool {
    busy(app) || app.archive.opening.is_some() || app.archive.viewer.is_some()
}

pub(crate) fn command(app: &mut MailApp, id: &str, params: &Value) -> Option<Result<Value, String>> {
    Some(match id {
        "ui.openArchive" => open(app),
        "ui.closeArchive" => {
            if crate::local_archive::rolling(app).is_some() {
                app.local_archive = None;
            }
            app.archive.viewer = None;
            app.archive.open_wanted = false;
            // A pending open is allowed to deliver, then discarded by poll. Its lease must not
            // vanish on a thread whose result still keeps the archive metadata alive.
            app.archive.continue_run = false;
            Ok(json!({"closed": true}))
        }
        "ui.archiveView" => view_command(app, params),
        "archive.run" => start(app),
        _ => return None,
    })
}

fn ready(app: &MailApp) -> Result<(), String> {
    if busy(app) || app.archive.opening.is_some() || app.archive.viewer.is_some() {
        return Err(tl!("Close the archive and wait for its current task to finish first").into());
    }
    if app.compacting_pst.is_some() || app.session.importing_pst() || app.after_save.is_some() || app.closing_after_save.is_some() {
        return Err(tl!("Wait for PST maintenance or import to finish before archiving").into());
    }
    if app.session.rev() != app.saved_rev || app.services.saver.as_ref().is_some_and(|s| s.progress().is_some()) {
        return Err(tl!("Wait for the working mailbox to finish saving before archiving").into());
    }
    Ok(())
}

fn start(app: &mut MailApp) -> Result<Value, String> {
    ready(app)?;
    let job = engine::plan(&app.session)?;
    let count = job.ids.len();
    if count == 0 {
        if let Some(policy) = &mut app.session.mailbox.archive_policy {
            policy.last_completed = job.now;
        }
        app.session.mailbox_changed();
        app.archive.continue_run = false;
        app.archive.last_report = Some(json!({"archived": 0, "remaining": 0}));
        return Ok(json!({"archived": 0, "remaining": 0}));
    }
    let worker = app.services.archive_copy.as_ref().ok_or_else(|| tl!("Archive workers are not available here").to_string())?;
    app.archive.copying = Some(worker(job));
    app.archive.continue_run = true;
    app.status(tl!("Archiving older mail… The working mailbox remains available."));
    Ok(json!({"pending": "archive", "batch": count}))
}

fn open(app: &mut MailApp) -> Result<Value, String> {
    if crate::local_archive::rolling(app).is_some() {
        return crate::local_archive::command(app, "ui.localArchive");
    }
    if app.archive.viewer.is_some() {
        return Ok(json!({"opened": true}));
    }
    if app.archive.opening.is_some() {
        return Ok(json!({"pending": "openArchive"}));
    }
    if busy(app) {
        return Err(tl!("Wait for the archive batch to finish before opening it").into());
    }
    let policy = app.session.mailbox.archive_policy.clone().ok_or_else(|| tl!("Configure an archive first").to_string())?;
    let source = app.session.path.clone().ok_or_else(|| tl!("Open a working PST first").to_string())?;
    let worker = app.services.archive_open.as_ref().ok_or_else(|| tl!("Archive workers are not available here").to_string())?;
    app.archive.opening = Some(worker(source, policy));
    app.archive.open_wanted = true;
    app.archive.continue_run = false;
    app.status(tl!("Opening archive…"));
    Ok(json!({"pending": "openArchive"}))
}

fn view_command(app: &mut MailApp, params: &Value) -> Result<Value, String> {
    let viewer = app.archive.viewer.as_mut().ok_or_else(|| tl!("Open the archive first").to_string())?;
    let s = &mut viewer.app.session;
    if let Some(folder) = params.get("folder").and_then(Value::as_u64) {
        s.run("folder.select", &json!({"id": folder})).map_err(|e| e.to_string())?;
    }
    if let Some(search) = params.get("search").and_then(Value::as_str) {
        if search.len() > 4096 {
            return Err(tl!("Search is too long").into());
        }
        s.run("view.search", &json!({"query": search, "scope": "everywhere", "defer": true})).map_err(|e| e.to_string())?;
        if let Some(search) = &mut viewer.app.archive.search
            && search.ready_at.is_some()
        {
            search.ready_at = Some(0.0);
        }
    }
    if let Some(id) = params.get("message").and_then(Value::as_u64) {
        let m = s.mailbox.message(id).ok_or_else(|| tl!("Message not found in the archive").to_string())?;
        s.view.folder = m.folder;
        s.sel.messages = vec![id];
        s.load_for_display(id).map_err(|e| e.to_string())?;
    }
    let ids = rows(&mut viewer.app, &viewer.lease)?;
    Ok(json!({"messages": viewer.app.session.mailbox.messages.len(), "results": ids.len(), "folder": viewer.app.session.view.folder,
        "selected": viewer.app.session.sel.focus(), "readOnly": true, "searching": viewer.app.archive.search.as_ref().is_some_and(Search::running),
        "lastBatch": app.archive.last_report}))
}

fn rows(app: &mut MailApp, lease: &Arc<engine::Lease>) -> Result<Vec<mailcraft_model::Id>, String> {
    let query = app.session.view.search.clone();
    if mailcraft_model::search::Query::parse(&query).is_empty() {
        app.archive.search = None;
        return Ok(app.session.rows().iter().map(|r| r.id).collect());
    }
    if app.archive.search.as_ref().is_none_or(|s| s.query != query) {
        app.archive.search = Some(Search::waiting(query.clone(), 0.0));
    }
    let now = app.ctx.as_ref().map_or(0.0, |ctx| ctx.input(|input| input.time));
    if app.archive.search.as_ref().is_some_and(|search| search.ready_at.is_some_and(|ready_at| now >= ready_at)) {
        let worker = app.services.archive_search.as_ref().ok_or_else(|| tl!("Archive search is not available here").to_string())?;
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let job = engine::SearchJob {
            progress: Some(tx),
            lease: lease.clone(),
            path: app.session.path.clone().ok_or_else(|| tl!("Open the archive first").to_string())?,
            mailbox: app.session.mailbox.clone(),
            query: query.clone(),
            prefs: app.session.prefs.clone(),
            now: app.session.now(),
            zone: app.session.zone(),
            cancel: cancel.clone(),
        };
        if let Some(search) = &mut app.archive.search {
            search.pending = Some(worker(job));
            search.progress = Some(rx);
            search.cancel = cancel;
            search.ready_at = None;
        }
    }
    if let Some(search) = &mut app.archive.search {
        if let Some((done, ids)) = search.progress.as_ref().and_then(|rx| rx.try_recv().ok()) {
            search.scanned = done;
            search.found.ids = ids;
        }
        let result = search.pending.as_ref().and_then(|rx| match rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(tl!("Archive search stopped. Try the search again.").into())),
        });
        if let Some(result) = result {
            search.pending = None;
            search.progress = None;
            search.found.ids.clear();
            search.found = result?;
        }
        return Ok(search.found.ids.clone());
    }
    Ok(Vec::new())
}

pub(crate) fn poll(app: &mut MailApp, ctx: &egui::Context) {
    let copied = app.archive.copying.as_ref().and_then(|rx| match rx.try_recv() {
        Ok(result) => Some(result),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(Err(tl!("Archive task stopped; working mail was kept").into())),
    });
    if let Some(result) = copied {
        app.archive.copying = None;
        match result.and_then(|receipt| engine::apply(&mut app.session, &receipt).map(|removed| (receipt, removed))) {
            Ok((receipt, removed)) => {
                app.archive.last_report = Some(json!({"archived": removed, "verified": receipt.verified.len(), "remaining": receipt.remaining}));
                // Submit the *current* mailbox, including all changes made during the copy.
                if let Some(saver) = &app.services.saver {
                    saver.submit(&receipt.source, &app.session.mailbox, app.session.rev());
                }
                app.archive.continue_run = receipt.remaining > 0 || removed != receipt.verified.len();
                let staging = removed == 0 && receipt.remaining > 0;
                app.archive.saving = Some((receipt, app.session.rev()));
                if staging {
                    app.status(tl!("Copying an older conversation to the archive. Its messages stay here until the whole conversation is verified."));
                } else {
                    app.status(tln!(
                        removed,
                        "Archived {n} message. Saving the working mailbox…",
                        "Archived {n} messages. Saving the working mailbox…"
                    ));
                }
            }
            Err(error) => {
                app.archive.continue_run = false;
                app.archive.retry_after = crate::now_ms() + 60_000.0;
                app.status(crate::i18n::fmt(tl!("Couldn't archive mail: {error}"), &[("error", &error)]));
            }
        }
    }
    let opened = app.archive.opening.as_ref().and_then(|rx| match rx.try_recv() {
        Ok(result) => Some(result),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(Err(tl!("The archive could not be opened").into())),
    });
    if let Some(result) = opened {
        app.archive.opening = None;
        match result {
            Ok(opened) => {
                if !app.archive.open_wanted {
                    drop(opened.mailbox);
                    return;
                }
                let mut session = Session::new(opened.mailbox);
                session.path = Some(opened.path.clone());
                session.content_source = Some(std::sync::Arc::new(mailcraft_engine::store::Content));
                session.prefs = app.session.prefs.clone();
                session.interface_language = app.session.interface_language;
                session.date_region = app.session.date_region.clone();
                session.prefs.mark_read_on_open = false;
                session.view.conversations = false;
                select_initial_folder(&mut session, app.session.view.folder);
                let mut viewer = MailApp::new(session, Services::default());
                viewer.read_only = true;
                viewer.autosave = false;
                viewer.ui.attachment_previews = app.ui.attachment_previews;
                viewer.ui.attachment_preview_without_warning = app.ui.attachment_preview_without_warning.clone();
                // Only this worker reads the separately locked archive, never a mail server.
                viewer.services.archive_search = app.services.archive_search.clone();
                let lease = Arc::new(opened.lease);
                lease.warm(viewer.session.mailbox.clone());
                app.archive.viewer = Some(Viewer { app: Box::new(viewer), layer: None, lease });
                app.status(tl!("Archive open for reading. Mail continues in the working mailbox."));
            }
            Err(error) => app.status(error),
        }
    }
    if app.archive.copying.is_some() || app.archive.opening.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
    }
}

pub(crate) fn tick(app: &mut MailApp, ctx: &egui::Context) {
    if app.archive.saving.as_ref().is_some_and(|(_, rev)| app.saved_rev >= *rev) {
        app.archive.saving = None;
    }
    let now = crate::now_ms();
    if app.archive.last_input == 0.0 || crate::owner_input(ctx) {
        app.archive.last_input = now;
    }
    if !app.read_only && app.session.mailbox.archive_policy.as_ref().is_some_and(|p| p.enabled) {
        ctx.request_repaint_after(std::time::Duration::from_secs(30));
    }
    let due = app.session.mailbox.archive_policy.as_ref().is_some_and(|p| p.enabled && app.session.now().saturating_sub(p.last_completed) >= 86_400);
    if app.read_only
        || (!due && !app.archive.continue_run)
        || now < app.archive.retry_after
        || app.archive.viewer.is_some()
        || app.archive.opening.is_some()
        || busy(app)
        || app.opening.is_some()
        || app.closing_after_save.is_some()
        || app.data_removed
        || app.syncing()
        || app.session.all_composing().next().is_some()
        || now - app.archive.last_input < 15_000.0
    {
        return;
    }
    if ready(app).is_ok() {
        let _ = start(app);
    }
    ctx.request_repaint_after(std::time::Duration::from_secs(30));
}

pub(crate) fn buttons(app: &mut MailApp, ui: &mut Ui) {
    if app.read_only {
        return;
    }
    let Some(policy) = app.session.mailbox.archive_policy.clone() else { return };
    ui.label(RichText::new(tl!("Mail Archive")).strong());
    let active = app.archive.viewer.is_some() || (crate::local_archive::rolling(app).is_some() && app.local_archive.is_some());
    let label = if active { tl!("Close Archive") } else { tl!("Open Archive") };
    ui.horizontal_wrapped(|ui| {
        let b = ui.add_enabled(!busy(app) && app.archive.opening.is_none(), egui::Button::new(label));
        app.hit.add("archiveToggle", 0, b.rect);
        if b.clicked() {
            let id = if active { "ui.closeArchive" } else { "ui.openArchive" };
            if let Err(e) = app.run(id, json!({})) {
                app.status(e);
            }
        }
        let b = ui.add_enabled(ready(app).is_ok(), egui::Button::new(tl!("Archive Older Mail Now")));
        app.hit.add("archiveNow", 0, b.rect);
        if b.clicked()
            && let Err(e) = app.run("archive.run", json!({}))
        {
            app.status(e);
        }
    });
    ui.label(crate::i18n::fmt(
        tl!("Keep {months} months in the working mailbox. Open the archive only when needed."),
        &[("months", &policy.keep_months.to_string())],
    ));
    ui.label(tl!("A recent reply keeps the entire conversation in the working mailbox."));
    ui.label(RichText::new(policy.path).small());
}

fn select_initial_folder(session: &mut Session, working_folder: mailcraft_model::Id) {
    let counts = session.folder_counts();
    let populated = |id| counts.total(id) > 0;
    let account = session.mailbox.folder(working_folder).map(|f| f.account);
    let folder = session
        .mailbox
        .folder(working_folder)
        .filter(|f| populated(f.id))
        .or_else(|| session.mailbox.folders.iter().find(|f| Some(f.account) == account && populated(f.id)))
        .or_else(|| {
            session
                .mailbox
                .accounts_in_order()
                .into_iter()
                .find_map(|a| session.mailbox.folders.iter().find(|f| f.account == a.id && populated(f.id)))
        });
    if let Some(folder) = folder {
        session.view.folder = folder.id;
    }
}

pub(crate) fn show(app: &mut MailApp, ctx: &egui::Context) {
    let Some(mut viewer) = app.archive.viewer.take() else { return };
    viewer.app.ctx = Some(ctx.clone());
    viewer.app.hit.clear();
    viewer.app.driven = app.driven;
    viewer.app.by_hand = app.by_hand;
    // The host's file dialogs and safe attachment opener serve the viewer only while it draws;
    // sync, credentials, pictures and autosave services never enter its session.
    std::mem::swap(&mut viewer.app.services.file_dialog, &mut app.services.file_dialog);
    std::mem::swap(&mut viewer.app.services.open_file, &mut app.services.open_file);
    std::mem::swap(&mut viewer.app.services.attachment_preview, &mut app.services.attachment_preview);
    let _ = crate::files::poll(&mut viewer.app);
    crate::attachment_preview::poll(&mut viewer.app, ctx);
    let mut open = true;
    let response = egui::Window::new(tl!("Mail Archive — Read Only"))
        .id(egui::Id::unique("mail_archive_viewer"))
        .open(&mut open)
        .default_size(egui::vec2(1120.0, 700.0))
        .min_size(egui::vec2(650.0, 400.0))
        .show(ctx, |ui| {
            if crate::keys::active(ctx) == ui.layer_id() {
                crate::keys::global_shortcuts(&mut viewer.app, ctx);
            }
            viewer_ui(&mut viewer.app, ui, &viewer.lease);
        });
    viewer.layer = response.map(|r| r.response.layer_id);
    if viewer.app.dialog.is_some() {
        app.windows.dialog_shown = true;
    }
    crate::dialogs::show(&mut viewer.app, ctx);
    std::mem::swap(&mut viewer.app.services.file_dialog, &mut app.services.file_dialog);
    std::mem::swap(&mut viewer.app.services.open_file, &mut app.services.open_file);
    std::mem::swap(&mut viewer.app.services.attachment_preview, &mut app.services.attachment_preview);
    if open {
        app.archive.viewer = Some(viewer);
    }
}

fn viewer_ui(app: &mut MailApp, ui: &mut Ui, lease: &Arc<engine::Lease>) {
    let t = crate::theme::Tokens::get(ui.ctx());
    let counts = app.session.folder_counts();
    ui.label(tl!("Read, search and open attachments here. Your working mailbox continues to send and receive."));
    let total = app.session.mailbox.messages.len();
    if total > 0 && lease.indexed() < total {
        ui.horizontal(|ui| {
            ui.label(tl!("Indexed"));
            ui.label(format!("{} / {total}", lease.indexed()));
        });
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    }
    ui.horizontal(|ui| {
        ui.label(tl!("Search archive:"));
        let mut query = app.session.view.search.clone();
        let edit = ui.add(egui::TextEdit::singleline(&mut query).char_limit(4096).desired_width(420.0));
        app.hit.add("archiveSearch", 0, edit.rect);
        if edit.changed() {
            let _ = app.session.run("view.search", &json!({"query": query, "scope": "everywhere", "defer": true}));
            // Give a run of keystrokes one worker. Dropping the previous search cancels its scan,
            // while its completed word-index entries remain available to the next worker.
            app.archive.search = Some(Search::waiting(app.session.view.search.clone(), ui.input(|input| input.time) + 0.25));
        }
        if (edit.has_focus() || edit.lost_focus())
            && crate::keys::enter(ui.ctx(), ui.layer_id())
            && let Some(search) = &mut app.archive.search
            && search.ready_at.is_some()
        {
            search.ready_at = Some(0.0);
        }
        if ui.button(tl!("Clear")).clicked() {
            let _ = app.session.run("view.clearSearch", &json!({}));
        }
        if ui.add_enabled(app.session.sel.focus().is_some(), egui::Button::new(tl!("View Source"))).clicked() {
            let _ = app.run("mail.viewSource", json!({}));
        }
    });
    ui.separator();
    if let Some((said, _)) = &app.status_msg {
        ui.colored_label(t.text_dim, said);
    }
    let height = ui.available_height().max(250.0);
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(egui::vec2(200.0, height), egui::Layout::top_down(egui::Align::Min), |ui| {
            egui::ScrollArea::vertical().id_salt("archive_folders").show(ui, |ui| {
                let accounts: Vec<_> = app.session.mailbox.accounts_in_order().into_iter().cloned().collect();
                for a in accounts {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(if a.name.is_empty() { &a.email } else { &a.name }).strong());
                        ui.label(RichText::new(counts.account(a.id).total.to_string()).color(t.text_dim));
                    });
                    let mut todo: Vec<_> =
                        app.session.mailbox.folders.iter().filter(|f| f.account == a.id && f.parent.is_none()).map(|f| (f.clone(), 0usize)).collect();
                    todo.reverse();
                    let mut seen = std::collections::HashSet::new();
                    while let Some((folder, depth)) = todo.pop() {
                        if !seen.insert(folder.id) || depth > mailcraft_model::MAX_FOLDER_DEPTH {
                            continue;
                        }
                        ui.horizontal(|ui| {
                            ui.add_space(depth as f32 * 12.0);
                            let label = format!("{} ({})", folder.name, counts.total(folder.id));
                            let row = ui.selectable_label(app.session.view.folder == folder.id, label);
                            app.hit.add("archiveFolder", folder.id, row.rect);
                            if row.clicked() {
                                let _ = app.session.run("folder.select", &json!({"id": folder.id}));
                            }
                        });
                        for child in app.session.mailbox.folders.iter().rev().filter(|f| f.parent == Some(folder.id) && f.account == a.id) {
                            todo.push((child.clone(), depth.saturating_add(1)));
                        }
                    }
                    ui.add_space(8.0);
                }
            });
        });
        ui.separator();
        ui.allocate_ui_with_layout(egui::vec2(300.0, height), egui::Layout::top_down(egui::Align::Min), |ui| {
            let rows = match rows(app, lease) {
                Ok(rows) => rows,
                Err(error) => {
                    app.status(error);
                    Vec::new()
                }
            };
            ui.label(tln!(rows.len(), "{n} message", "{n} messages"));
            if rows.is_empty() && mailcraft_model::search::Query::parse(&app.session.view.search).is_empty() {
                ui.colored_label(t.text_dim, tl!("No messages have been archived in this folder. Check the counts beside the other folders."));
            }
            if let Some(search) = &app.archive.search {
                if search.running() {
                    ui.label(tl!("Searching all archive message text…"));
                    ui.add(egui::ProgressBar::new(search.scanned as f32 / total.max(1) as f32).show_percentage());
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                }
                if search.found.unreadable > 0 {
                    ui.colored_label(
                        t.text_dim,
                        tln!(search.found.unreadable, "{n} message could not be searched", "{n} messages could not be searched"),
                    );
                }
            }
            egui::ScrollArea::vertical().id_salt("archive_messages").show_rows(ui, 62.0, rows.len(), |ui, range| {
                for i in range {
                    let Some(id) = rows.get(i) else { continue };
                    let Some(m) = app.session.mailbox.messages.get(id).cloned() else { continue };
                    let subject = if m.subject.trim().is_empty() { tl!("(no subject)") } else { &m.subject };
                    let label = format!("{}\n{}\n{}", m.from.display(), subject, app.session.local(m.date).date.iso());
                    let b = ui.add_sized([ui.available_width(), 60.0], egui::Button::new(label).selected(app.session.sel.focus() == Some(m.id)));
                    if b.clicked() {
                        app.session.sel.messages = vec![m.id];
                    }
                }
            });
        });
        ui.separator();
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), height), egui::Layout::top_down(egui::Align::Min), |ui| {
            if let Some(id) = app.session.sel.focus() {
                if let Err(error) = app.session.load_for_display(id) {
                    app.status(error.to_string());
                }
                if let Some(m) = app.session.mailbox.messages.get(&id).cloned() {
                    crate::reading::show_file_message(app, ui, &m, PLACE);
                }
            } else {
                ui.colored_label(t.text_dim, tl!("Select an archived message to read"));
            }
        });
    });
}
