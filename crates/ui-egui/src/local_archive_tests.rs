// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
#[test]
fn compressed_message_opens_and_exports_attachment_without_filing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.sqlite");
    let mut store = Store::create(&path).unwrap();
    let id=store.copy_eml(b"From: Sam <sam@example.org>\r\nSubject: Test memo\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nHello\r\n--x\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=demo.bin\r\nContent-Transfer-Encoding: base64\r\n\r\nQUJD\r\n--x--\r\n").unwrap();
    drop(store);
    let mut app =
        MailApp::new(mailcraft_engine::Session::new(mailcraft_model::Mailbox::with_local_account("Test", "sam@example.org")), Default::default());
    let mut v = Browser::load(&path).unwrap();
    v.filter = "MEMO".into();
    v.filter();
    assert_eq!(v.visible.len(), 1);
    v.open(&mut app, id).unwrap();
    let saved = app.execute("ui.saveWindowMessage", json!({"attachment":0})).unwrap();
    assert_eq!(saved["data"], "QUJD");
    assert!(app.session.mailbox.messages.is_empty());
}
