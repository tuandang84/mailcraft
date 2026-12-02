// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Printing keeps its original selection while Save waits, and opens only a local PDF.
use crate::{MailApp, Services};
use mailcraft_engine::Session;
use serde_json::json;
use std::sync::{Arc, Mutex, mpsc};

fn app() -> MailApp {
    let now = 1_791_993_600;
    let mut app = MailApp::new(Session::at(mailcraft_engine::sample::mailbox(now, 0), now, 0), Services::default());
    app.autosave = false;
    app.session.driver.set_auto_sync(false);
    app
}

#[test]
fn pdf_save_binds_the_selected_message_while_the_dialog_waits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("selected.pdf");
    let mut app = app();
    let ids: Vec<_> = app.session.mailbox.messages.keys().take(2).copied().collect();
    let (tx, rx) = mpsc::channel();
    let holder = Mutex::new(Some(rx));
    app.services.file_dialog = Some(Box::new(move |_| holder.lock().unwrap().take().unwrap()));
    app.run("mail.select", json!({"id": ids[0]})).unwrap();
    app.run("file.exportPdf", json!({})).unwrap();
    app.run("mail.select", json!({"id": ids[1]})).unwrap();
    tx.send(Some(vec![path.to_string_lossy().into_owned()])).unwrap();
    super::poll(&mut app).unwrap().unwrap();
    let expected = app.execute("file.exportPdf", json!({"id": ids[0]})).unwrap();
    let expected = super::base64_lite::decode(expected["data"].as_str().unwrap()).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), expected);
    assert_eq!(app.session.sel.focus(), Some(ids[1]));
}

#[test]
fn print_preview_opens_a_local_pdf_and_reports_missing_glyphs() {
    let mut app = app();
    let id = *app.session.mailbox.messages.keys().next().unwrap();
    app.session.mailbox.message_mut(id).unwrap().subject = "Vietnamese: tiếng Việt; unsupported: 漢".into();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let capture = opened.clone();
    app.services.open_file = Some(Box::new(move |name, bytes| {
        capture.lock().unwrap().push((name.to_string(), bytes.to_vec()));
        Ok(())
    }));
    app.run("mail.select", json!({"id": id})).unwrap();
    let result = app.run("file.print", json!({"paper": "letter"})).unwrap();
    assert_eq!(result["openedForPrinting"], true);
    assert!(result["missingGlyphs"].as_u64().unwrap() > 0);
    let files = opened.lock().unwrap();
    assert_eq!(files.len(), 1);
    assert!(files[0].0.ends_with(".pdf"));
    assert!(files[0].1.starts_with(b"%PDF-"));
    assert!(app.status_msg.as_ref().unwrap().0.contains("could not draw"));
}
