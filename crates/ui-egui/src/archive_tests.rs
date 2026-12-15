// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(clippy::unwrap_used)]

use crate::{MailApp, Services, archive};
use mailcraft_engine::{Session, archive as engine, store};
use mailcraft_model::{Attachment, FolderKind, Mailbox, Message};
use serde_json::json;
use std::sync::{Mutex, mpsc};

fn fixture() -> (tempfile::TempDir, MailApp) {
    let dir = tempfile::tempdir().unwrap();
    let mut mailbox = Mailbox::with_local_account("Invented owner", "owner@example.org");
    let account = mailbox.accounts.first().unwrap().id;
    let folder = mailbox.folder_of_kind(account, FolderKind::Inbox).unwrap();
    mailbox
        .add_message(Message {
            account,
            folder,
            subject: "Archive regression example".into(),
            date: 1_600_000_000,
            received: 1_600_000_000,
            body: mailcraft_model::Body {
                text: "Thư giả để kiểm tra kho và clipboard.".into(),
                html: Some("<p>Thư giả để kiểm tra kho và clipboard.</p>".into()),
            },
            attachments: vec![Attachment::new("synthetic.txt", "text/plain", b"invented attachment".to_vec())],
            ..Message::default()
        })
        .unwrap();
    let path = dir.path().join("working.pst");
    store::save(&path, &mailbox).unwrap();
    let mut session = Session::at(store::open(&path).unwrap().mailbox, 1_796_371_200, 0);
    session.path = Some(path.clone());
    engine::configure(&mut session, &dir.path().join("archive.pst"), 9, true).unwrap();
    store::save(&path, &session.mailbox).unwrap();
    let services = Services {
        archive_search: Some(std::sync::Arc::new(|job| {
            let (tx, rx) = mpsc::channel();
            tx.send(engine::search(job)).unwrap();
            rx
        })),
        ..Services::default()
    };
    (dir, MailApp::new(session, services))
}

fn open_viewer(app: &mut MailApp) {
    let receipt = engine::copy(engine::plan(&app.session).unwrap()).unwrap();
    drop(receipt);
    app.services.archive_open = Some(Box::new(|source, policy| {
        let (tx, rx) = mpsc::channel();
        tx.send(engine::open(&source, &policy)).unwrap();
        rx
    }));
    app.execute("ui.openArchive", json!({})).unwrap();
    archive::poll(app, &egui::Context::default());
}

#[test]
fn archive_rendering_copies_text_and_attachments_and_keeps_main_shortcuts_out() {
    let (_dir, mut app) = fixture();
    app.autosave = false;
    open_viewer(&mut app);
    let id = *app.session.mailbox.messages.keys().next().unwrap();
    app.session.run("mail.select", &json!({"id": id})).unwrap();
    app.execute("ui.archiveView", json!({"message": id})).unwrap();
    let archive_path = std::path::PathBuf::from(&app.session.mailbox.archive_policy.as_ref().unwrap().path);
    let disk_before = std::fs::read(&archive_path).unwrap();
    let mut h = egui_kittest::Harness::builder()
        .with_accessibility_check(false)
        .allow_missing_glyphs()
        .with_size(egui::vec2(1440.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut MailApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(8);
    assert!(archive::has_keyboard(h.state(), &h.ctx));
    h.key_press(egui::Key::Delete);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::N);
    h.run_steps(3);
    assert_eq!(h.state().session.mailbox.messages.len(), 1);
    assert_eq!(h.state().session.composing_count(), 0);
    let viewer = &mut h.state_mut().archive.viewer.as_mut().unwrap().app;
    viewer.execute("ui.selectAllInMessage", json!({"window": u64::MAX - 1})).unwrap();
    let copied = viewer.execute("ui.copySelection", json!({"window": u64::MAX - 1})).unwrap();
    assert!(copied["chars"].as_u64().unwrap() > 25);
    let saved = viewer.execute("mail.saveAttachment", json!({"id": id, "index": 0})).unwrap();
    assert_eq!(crate::files::base64_lite::decode(saved["data"].as_str().unwrap()).unwrap(), b"invented attachment");
    assert_eq!(std::fs::read(&archive_path).unwrap(), disk_before, "reading never saves the archive");
    let resident = std::sync::Arc::downgrade(viewer.session.mailbox.messages.get(&id).unwrap());
    h.state_mut().execute("ui.closeArchive", json!({})).unwrap();
    assert!(resident.upgrade().is_none(), "closing releases the session and egui's body layouts");
}

#[test]
fn archive_cancelled_open_and_failed_copy_keep_main_mail_available() {
    let (_dir, mut app) = fixture();
    let before = app.session.mailbox.clone();
    app.services.archive_copy = Some(Box::new(|_| {
        let (tx, rx) = mpsc::channel();
        tx.send(Err("Synthetic disk-full failure".into())).unwrap();
        rx
    }));
    app.execute("archive.run", json!({})).unwrap();
    archive::poll(&mut app, &egui::Context::default());
    assert_eq!(app.session.mailbox, before);
    assert!(!archive::busy(&app));
    let receipt = engine::copy(engine::plan(&app.session).unwrap()).unwrap();
    let path = receipt.archive.clone();
    drop(receipt);
    let (tx, rx) = mpsc::channel();
    let holder = Mutex::new(Some(rx));
    app.services.archive_open = Some(Box::new(move |_, _| holder.lock().unwrap().take().unwrap()));
    app.execute("ui.openArchive", json!({})).unwrap();
    app.execute("ui.closeArchive", json!({})).unwrap();
    tx.send(engine::open(app.session.path.as_ref().unwrap(), app.session.mailbox.archive_policy.as_ref().unwrap())).unwrap();
    archive::poll(&mut app, &egui::Context::default());
    assert!(app.archive.viewer.is_none());
    assert!(engine::Lease::acquire(&path).is_ok());
    assert_eq!(app.session.mailbox, before);
}

#[test]
fn archive_daily_schedule_waits_for_idle_and_catches_up_after_a_gap() {
    let (_dir, mut app) = fixture();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let called = calls.clone();
    app.services.archive_copy = Some(Box::new(move |_| {
        called.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (_tx, rx) = mpsc::channel();
        rx
    }));
    let ctx = egui::Context::default();
    archive::tick(&mut app, &ctx);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    app.archive.last_input = crate::now_ms() - 20_000.0;
    archive::tick(&mut app, &ctx);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(archive::busy(&app));
}

#[test]
fn archive_worker_result_preserves_concurrent_mail_and_account_edits() {
    let (_dir, mut app) = fixture();
    let job = engine::plan(&app.session).unwrap();
    let (tx, rx) = mpsc::channel();
    let holder = Mutex::new(Some(rx));
    app.services.archive_copy = Some(Box::new(move |_| holder.lock().unwrap().take().unwrap()));
    app.execute("archive.run", json!({})).unwrap();
    assert!(archive::busy(&app));
    assert!(!app.close_requested());
    assert!(app.execute("file.new", json!({})).is_err());
    app.session.mailbox.accounts.first_mut().unwrap().name = "Changed during copy".into();
    let mut recent = Message::clone(app.session.mailbox.messages.values().next().unwrap());
    recent.id = 0;
    recent.subject = "Unrelated concurrent message".into();
    recent.message_id = "concurrent-new@example.org".into();
    recent.date = app.session.now();
    recent.received = app.session.now();
    let recent_id = app.session.mailbox.add_message(recent).unwrap();
    tx.send(engine::copy(job)).unwrap();
    archive::poll(&mut app, &egui::Context::default());
    assert!(archive::busy(&app), "the archive stays locked until the working save is acknowledged");
    assert!(app.session.mailbox.message(recent_id).is_some());
    assert_eq!(app.session.mailbox.messages.len(), 1);
    assert_eq!(app.session.mailbox.accounts.first().unwrap().name, "Changed during copy");
    assert!(app.session.dirty && app.session.rev() != app.saved_rev);
    store::save(app.session.path.as_ref().unwrap(), &app.session.mailbox).unwrap();
    app.saved_rev = app.session.rev();
    archive::tick(&mut app, &egui::Context::default());
    assert!(!archive::busy(&app));
}

#[test]
fn archive_viewer_is_separate_read_only_and_releases_lock_on_close() {
    let (_dir, mut app) = fixture();
    let receipt = engine::copy(engine::plan(&app.session).unwrap()).unwrap();
    let archive_path = receipt.archive.clone();
    drop(receipt);
    let opened = engine::open(app.session.path.as_ref().unwrap(), app.session.mailbox.archive_policy.as_ref().unwrap()).unwrap();
    let (tx, rx) = mpsc::channel();
    tx.send(Ok(opened)).unwrap();
    let holder = Mutex::new(Some(rx));
    app.services.archive_open = Some(Box::new(move |_, _| holder.lock().unwrap().take().unwrap()));
    let working = app.session.mailbox.clone();
    app.execute("ui.openArchive", json!({})).unwrap();
    archive::poll(&mut app, &egui::Context::default());
    let result = app.execute("ui.archiveView", json!({"search": "regression"})).unwrap();
    assert_eq!(result["results"], 1);
    assert_eq!(app.session.mailbox, working);
    assert!(engine::Lease::acquire(&archive_path).is_err());
    let viewer = app.archive.viewer.as_mut().unwrap();
    for id in ["mail.delete", "mail.markRead", "mail.removeAttachment", "compose.new", "file.save", "sync.request"] {
        assert!(!viewer.app.enabled(id));
        assert!(viewer.app.run(id, json!({})).is_err());
        assert!(viewer.app.execute(id, json!({})).is_err());
    }
    app.execute("ui.closeArchive", json!({})).unwrap();
    assert!(engine::Lease::acquire(&archive_path).is_ok());
    let restarted = MailApp::new(app.session, Services::default());
    assert!(restarted.archive.viewer.is_none() && restarted.archive.opening.is_none());
}

#[test]
fn archive_closing_during_search_cancels_worker_and_holds_lease_until_it_stops() {
    let (_dir, mut app) = fixture();
    open_viewer(&mut app);
    let (tx, rx) = mpsc::channel();
    let held = std::sync::Arc::new(Mutex::new(None));
    let capture = held.clone();
    let receiver = Mutex::new(Some(rx));
    app.archive.viewer.as_mut().unwrap().app.services.archive_search = Some(std::sync::Arc::new(move |job| {
        *capture.lock().unwrap() = Some(job);
        receiver.lock().unwrap().take().unwrap()
    }));
    let path = std::path::PathBuf::from(&app.session.mailbox.archive_policy.as_ref().unwrap().path);
    let result = app.execute("ui.archiveView", json!({"search": "body:clipboard"})).unwrap();
    assert_eq!(result["searching"], true);
    app.execute("ui.closeArchive", json!({})).unwrap();
    let job = held.lock().unwrap().take().unwrap();
    assert!(job.cancel.load(std::sync::atomic::Ordering::Relaxed));
    assert!(engine::Lease::acquire(&path).is_err());
    assert!(tx.send(engine::search(job)).is_err(), "closed viewer dropped its result receiver");
    assert!(engine::Lease::acquire(&path).is_ok());
    assert_eq!(app.session.mailbox.messages.len(), 1);
}

#[test]
fn archive_typing_waits_for_a_pause_and_enter_searches_immediately() {
    use crate::people_view::testing::click;
    use std::sync::Arc;

    let (_dir, mut app) = fixture();
    app.autosave = false;
    open_viewer(&mut app);
    let jobs = Arc::new(Mutex::new(Vec::new()));
    let capture = jobs.clone();
    app.archive.viewer.as_mut().unwrap().app.services.archive_search = Some(Arc::new(move |job| {
        let (tx, rx) = mpsc::channel();
        capture.lock().unwrap().push((job, tx));
        rx
    }));
    let mut h = egui_kittest::Harness::builder()
        .with_accessibility_check(false)
        .allow_missing_glyphs()
        .with_size(egui::vec2(1440.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut MailApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    let at = h.state().archive.viewer.as_ref().unwrap().app.hit.rect("archiveSearch", 0).unwrap().center();
    click(&mut h, at, egui::PointerButton::Primary, 1);
    for typed in ["s", "t", "e", "e", "l"] {
        h.event(egui::Event::Text(typed.into()));
        h.run_steps(2);
    }
    assert!(jobs.lock().unwrap().is_empty(), "rapid typing must not start five scans");
    h.run_steps(20);
    assert_eq!(jobs.lock().unwrap().len(), 1);
    assert_eq!(jobs.lock().unwrap()[0].0.query, "steel");
    h.event(egui::Event::Text(" bracket".into()));
    h.run_steps(2);
    assert!(jobs.lock().unwrap()[0].0.cancel.load(std::sync::atomic::Ordering::Relaxed));
    assert_eq!(jobs.lock().unwrap().len(), 1);
    h.key_press(egui::Key::Enter);
    h.run_steps(1);
    assert_eq!(jobs.lock().unwrap().len(), 2, "Enter bypasses the pause");
    assert_eq!(jobs.lock().unwrap()[1].0.query, "steel bracket");
    h.state_mut().execute("ui.closeArchive", json!({})).unwrap();
    assert!(jobs.lock().unwrap()[1].0.cancel.load(std::sync::atomic::Ordering::Relaxed));
}

#[test]
fn archive_source_dialog_and_attachment_open_save_preview_use_the_archive_session() {
    use crate::people_view::testing::click;
    use egui_kittest::kittest::Queryable;
    use std::sync::Arc;

    let (dir, mut app) = fixture();
    app.autosave = false;
    app.ui.attachment_previews = true;
    app.ui.attachment_preview_without_warning.insert(crate::attachment_preview::Format::Png);
    let id = *app.session.mailbox.messages.keys().next().unwrap();
    let mut image_bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(2, 2).write_to(&mut image_bytes, image::ImageFormat::Png).unwrap();
    Arc::make_mut(app.session.mailbox.messages.get_mut(&id).unwrap()).attachments.push(Attachment::new(
        "synthetic.png",
        "image/png",
        image_bytes.into_inner(),
    ));
    store::save(app.session.path.as_ref().unwrap(), &app.session.mailbox).unwrap();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let capture = opened.clone();
    app.services.open_file = Some(Box::new(move |name, bytes| {
        capture.lock().unwrap().push((name.to_owned(), bytes.to_vec()));
        Ok(())
    }));
    let saved = dir.path().join("saved-attachment.txt");
    let destination = saved.to_string_lossy().into_owned();
    app.services.file_dialog = Some(Box::new(move |_| {
        let (tx, rx) = mpsc::channel();
        tx.send(Some(vec![destination.clone()])).unwrap();
        rx
    }));
    let previewed = Arc::new(Mutex::new(0usize));
    let capture = previewed.clone();
    app.services.attachment_preview = Some(crate::attachment_preview::Host {
        pdf: false,
        images: true,
        render: Box::new(move |job| {
            let bytes = job.load().unwrap();
            let image = image::load_from_memory(&bytes).unwrap().to_rgba8();
            *capture.lock().unwrap() += 1;
            let (tx, rx) = mpsc::channel();
            tx.send(Ok(crate::attachment_preview::Page { image: egui::ColorImage::from_rgba_unmultiplied([2, 2], image.as_raw()), pages: 1 }))
                .unwrap();
            rx
        }),
    });
    open_viewer(&mut app);
    app.execute("ui.archiveView", json!({"message": id})).unwrap();
    let mut h = egui_kittest::Harness::builder()
        .with_accessibility_check(false)
        .allow_missing_glyphs()
        .with_size(egui::vec2(1440.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut MailApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(8);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "View Source").click();
    h.run_steps(3);
    assert!(matches!(h.state().archive.viewer.as_ref().unwrap().app.dialog, Some(crate::dialogs::Dialog::ViewSource(_))));
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().archive.viewer.as_ref().unwrap().app.dialog.is_none());
    fn viewer(h: &crate::people_view::testing::Window) -> &MailApp {
        &h.state().archive.viewer.as_ref().unwrap().app
    }
    let at = viewer(&h).hit.rect("attachment", crate::reading::attachment_key(id, 0)).unwrap().center();
    assert!(h.ctx.content_rect().contains(at), "attachment must be visible at {at:?}");
    click(&mut h, at, egui::PointerButton::Primary, 2);
    assert_eq!(
        *opened.lock().unwrap(),
        vec![("synthetic.txt".to_owned(), b"invented attachment".to_vec())],
        "click at {at:?}; attachment now {:?}; layer {:?}; active layer {:?}; status {:?}; last error {:?}",
        viewer(&h).hit.rect("attachment", crate::reading::attachment_key(id, 0)),
        h.ctx.layer_id_at(at),
        crate::keys::active(&h.ctx),
        viewer(&h).status_msg,
        viewer(&h).last_error,
    );
    let arrow = viewer(&h).hit.rect("attachmentMenu", crate::reading::attachment_key(id, 0)).unwrap().center();
    click(&mut h, arrow, egui::PointerButton::Primary, 1);
    let save = h.get_by_role_and_label(egui::accesskit::Role::Button, "Save As… ").rect().center();
    click(&mut h, save, egui::PointerButton::Primary, 1);
    assert_eq!(std::fs::read(&saved).unwrap(), b"invented attachment");
    let arrow = viewer(&h).hit.rect("attachmentMenu", crate::reading::attachment_key(id, 1)).unwrap().center();
    click(&mut h, arrow, egui::PointerButton::Primary, 1);
    let preview = h.get_by_role_and_label(egui::accesskit::Role::Button, "Preview Attachment").rect().center();
    click(&mut h, preview, egui::PointerButton::Primary, 1);
    h.run_steps(4);
    assert_eq!(*previewed.lock().unwrap(), 1);
    assert!(crate::attachment_preview::showing(viewer(&h), id));
    assert!(h.state().services.attachment_preview.is_some() && h.state().services.file_dialog.is_some() && h.state().services.open_file.is_some());
    assert_eq!(h.state().session.mailbox.messages.len(), 1);
}

#[test]
fn archive_navigation_opens_populated_folders_and_shows_counts_below_notes() {
    use crate::people_view::testing::click;
    use egui_kittest::kittest::Queryable;

    let (_dir, mut app) = fixture();
    app.autosave = false;
    let first = app.session.mailbox.accounts.first().unwrap().id;
    let inbox = app.session.mailbox.folder_of_kind(first, FolderKind::Inbox).unwrap();
    let sent = app.session.mailbox.folder_of_kind(first, FolderKind::Sent).unwrap();
    let original = app.session.mailbox.messages.values().next().unwrap().as_ref().clone();
    std::sync::Arc::make_mut(app.session.mailbox.messages.values_mut().next().unwrap()).folder = sent;
    let second = app.session.mailbox.add_account(mailcraft_model::Account {
        name: "Second invented owner".into(),
        email: "second@example.org".into(),
        ..Default::default()
    });
    let second_inbox = app.session.mailbox.folder_of_kind(second, FolderKind::Inbox).unwrap();
    let nested = app.session.mailbox.add_folder(second, Some(second_inbox), "Saved projects").unwrap();
    app.session.mailbox.add_message(Message { id: 0, account: second, folder: nested, ..original }).unwrap();
    store::save(app.session.path.as_ref().unwrap(), &app.session.mailbox).unwrap();
    open_viewer(&mut app);
    assert_eq!(app.archive.viewer.as_ref().unwrap().app.session.view.folder, sent, "empty Inbox must not hide archived Sent mail on open");
    let path = std::path::PathBuf::from(&app.session.mailbox.archive_policy.as_ref().unwrap().path);
    let before = std::fs::read(&path).unwrap();
    let mut h =
        egui_kittest::Harness::builder().with_accessibility_check(false).allow_missing_glyphs().with_size(egui::vec2(1440.0, 1000.0)).build_ui_state(
            |ui, app: &mut MailApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(8);
    let notes = h.state().hit.rect("module", 4).unwrap();
    assert!(h.state().hit.rect("modulePlaceholder", 1).is_none());
    let toggle = h.state().hit.rect("archiveToggle", 0).unwrap();
    assert!((toggle.min.y - notes.max.y).abs() < 0.5 && (toggle.center().x - notes.center().x).abs() < 0.5);
    assert!(h.query_by_label("Sent Items (1)").is_some());
    assert!(h.query_by_label("Saved projects (1)").is_some());
    h.state_mut().execute("ui.archiveView", json!({"folder": inbox})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("No messages have been archived in this folder. Check the counts beside the other folders.").is_some());
    for folder in [sent, nested, inbox] {
        let at = h.state().archive.viewer.as_ref().unwrap().app.hit.rect("archiveFolder", folder).unwrap().center();
        click(&mut h, at, egui::PointerButton::Primary, 1);
        let result = h.state_mut().execute("ui.archiveView", json!({})).unwrap();
        assert_eq!(result["folder"], folder);
        assert_eq!(result["results"], usize::from(folder != inbox));
    }
    if let Ok(dir) = std::env::var("MAILCRAFT_SHOTS_DIR") {
        for theme in ["light", "dark"] {
            h.state_mut().execute("ui.theme", json!({"value": theme})).unwrap();
            h.state_mut().execute("ui.archiveView", json!({"folder": sent})).unwrap();
            h.run_steps(4);
            h.render().unwrap().save(std::path::Path::new(&dir).join(format!("archive-navigation-{theme}.png"))).unwrap();
        }
    }
    h.state_mut().execute("ui.closeArchive", json!({})).unwrap();
    h.run_steps(3);
    if let Ok(dir) = std::env::var("MAILCRAFT_SHOTS_DIR") {
        for theme in ["light", "dark"] {
            h.state_mut().execute("ui.theme", json!({"value": theme})).unwrap();
            h.run_steps(3);
            h.render().unwrap().save(std::path::Path::new(&dir).join(format!("archive-rail-{theme}.png"))).unwrap();
        }
    }
    let toggle = h.state().hit.rect("archiveToggle", 0).unwrap().center();
    click(&mut h, toggle, egui::PointerButton::Primary, 1);
    h.run_steps(4);
    assert_eq!(h.state().archive.viewer.as_ref().unwrap().app.session.view.folder, sent);
    h.state_mut().execute("ui.closeArchive", json!({})).unwrap();
    h.state_mut().session.run("folder.select", &json!({"id": second_inbox})).unwrap();
    h.state_mut().execute("ui.openArchive", json!({})).unwrap();
    h.run_steps(4);
    assert_eq!(h.state().archive.viewer.as_ref().unwrap().app.session.view.folder, nested, "prefer archived mail of the account being used");
    h.state_mut().execute("ui.closeArchive", json!({})).unwrap();
    h.state_mut().session.run("view.navigationBar", &json!({"value": "foot"})).unwrap();
    h.run_steps(4);
    let toggle = h.state().hit.rect("archiveToggle", 0).unwrap();
    let tasks = h.state().hit.rect("moduleFoot", 3).unwrap();
    assert!(toggle.min.x >= tasks.max.x - 0.5 && (toggle.center().y - tasks.center().y).abs() < 0.5);
    click(&mut h, toggle.center(), egui::PointerButton::Primary, 1);
    h.run_steps(4);
    assert!(h.state().archive.viewer.is_some());
    assert_eq!(std::fs::read(path).unwrap(), before, "navigation never saves or changes the archive");
}
