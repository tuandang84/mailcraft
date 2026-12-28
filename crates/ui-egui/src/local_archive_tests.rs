// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
#[test]
fn rolling_mail_is_loaded_only_by_shortcut_and_preserves_attachments() {
    use mailcraft_model::{Attachment, FolderKind, Mailbox, Message};
    let dir = tempfile::tempdir().unwrap();
    let mut mb = Mailbox::with_local_account("Test", "sam@example.org");
    let account = mb.accounts.first().unwrap().id;
    let folder = mb.folder_of_kind(account, FolderKind::Inbox).unwrap();
    mb.add_message(Message {
        account,
        folder,
        subject: "Archived memo".into(),
        date: 1_600_000_000,
        attachments: vec![Attachment::new("test.bin", "application/octet-stream", b"ABC".to_vec())],
        ..Default::default()
    })
    .unwrap();
    let path = dir.path().join("working.pst");
    mailcraft_engine::store::save(&path, &mb).unwrap();
    let mut session = mailcraft_engine::Session::at(mb, 1_800_000_000, 0);
    session.path = Some(path);
    session.run("archive.configure", &json!({"path":dir.path().join("rolling.sqlite")})).unwrap();
    session.run("archive.run", &json!({})).unwrap();
    let mut app = MailApp::new(session, Default::default());
    assert!(app.local_archive.is_none());
    assert!(app.session.mailbox.messages.is_empty());
    app.run("ui.openArchive", json!({})).unwrap();
    let view = app.local_archive.take().unwrap();
    assert_eq!(view.rows.len(), 1);
    view.open(&mut app, view.rows.first().unwrap().id).unwrap();
    assert_eq!(app.execute("ui.saveWindowMessage", json!({"attachment":0})).unwrap()["data"], "QUJD");
    assert!(app.session.mailbox.messages.is_empty());
}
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
