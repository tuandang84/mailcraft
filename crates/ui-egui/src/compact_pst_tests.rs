// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! While a rewrite waits, save/close cannot race it and newer edits remain dirty.
use crate::{MailApp, Services};
use mailcraft_engine::Session;
use serde_json::json;
use std::sync::{Mutex, mpsc};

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
