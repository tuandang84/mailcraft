// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! While a rewrite waits, save/close cannot race it and newer edits remain dirty.
use crate::{MailApp, Services};
use mailcraft_engine::Session;
use serde_json::json;
use std::sync::{Mutex, mpsc};

#[test]
fn idle_compaction_requires_saved_idle_mail_and_more_than_twenty_percent() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let mut app = MailApp::new(Session::new(mailcraft_model::Mailbox::default()), Services::default());
    app.session.path = Some("synthetic.pst".into());
    app.autosave = true;
    app.saved_rev = app.session.rev();
    app.session.dirty = false;
    app.services.preview_pst = Some(Box::new(|_| {
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(json!({"before":1000,"reclaimed":200}))).unwrap();
        rx
    }));
    app.services.compact_pst = Some(Box::new(move |_, _| {
        seen.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(json!({"reclaimed":300}))).unwrap();
        rx
    }));
    let ctx = egui::Context::default();
    app.archive.last_input = crate::now_ms();
    super::compact_pst::idle(&mut app, &ctx);
    assert_eq!(count.load(Ordering::Relaxed), 0);
    app.archive.last_input -= 130_000.0;
    super::compact_pst::idle(&mut app, &ctx);
    assert_eq!(count.load(Ordering::Relaxed), 0, "exactly twenty percent is below the trigger");
    app.services.preview_pst = Some(Box::new(|_| {
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(json!({"before":1000,"reclaimed":300}))).unwrap();
        rx
    }));
    app.pst_preview = Default::default();
    app.session.dirty = true;
    super::compact_pst::idle(&mut app, &ctx);
    assert_eq!(count.load(Ordering::Relaxed), 0, "dirty mail cannot start idle maintenance");
    app.session.dirty = false;
    super::compact_pst::idle(&mut app, &ctx);
    assert_eq!(count.load(Ordering::Relaxed), 1);
    super::compact_pst::poll(&mut app);
    super::compact_pst::idle(&mut app, &ctx);
    assert_eq!(count.load(Ordering::Relaxed), 1, "one attempt per day");
}

#[test]
fn compact_completion_keeps_edits_made_after_the_snapshot_unsaved() {
    let now = 1_791_993_600;
    let mut app = MailApp::new(Session::at(mailcraft_engine::sample::mailbox(now, 0), now, 0), Services::default());
    app.session.path = Some(std::path::PathBuf::from("synthetic.pst"));
    let (tx, rx) = mpsc::channel();
    let holder = Mutex::new(Some(rx));
    app.services.compact_pst = Some(Box::new(move |_, _| holder.lock().unwrap().take().unwrap()));
    app.run("file.compactPst", json!({})).unwrap();
    assert!(app.compacting_pst.is_some());
    for command in ["file.new", "file.open", "file.save", "file.saveAs"] {
        assert!(app.run(command, json!({})).is_err(), "{command}");
        assert!(app.execute(command, json!({})).is_err(), "script: {command}");
    }
    assert!(!app.close_requested());
    let id = app.session.mailbox.messages.values().find(|m| !m.read).unwrap().id;
    app.run("mail.markRead", json!({"id": id})).unwrap();
    let changed = app.session.rev();
    tx.send(Ok(json!({"reclaimed": 1024}))).unwrap();
    super::compact_pst::poll(&mut app);
    assert!(app.compacting_pst.is_none());
    assert!(app.session.dirty);
    assert_ne!(app.saved_rev, changed);
    assert!(app.session.mailbox.message(id).unwrap().read);
}
