// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

use mailcraft_model::{FolderKind, Message};
use serde_json::json;

use crate::{Session, received_date};

#[test]
fn sync_uses_the_servers_known_reception_time_before_the_local_clock() {
    use mailcraft_model::sync::{FolderDelta, SyncResult};

    for (date, received, expected) in [(0, 200, (200, 200)), (0, 0, (300, 300)), (100, 200, (100, 200))] {
        let mut session = Session::empty();
        session.clock.now = Some(300);
        let account = session
            .run(
                "account.add",
                &json!({"email":"ada@example.org", "kind":"imap", "incoming":{"host":"imap.example.org", "security":"tls", "port":993}}),
            )
            .unwrap()["id"]
            .as_u64()
            .unwrap();
        let folder = session.mailbox.folder_of_kind(account, FolderKind::Inbox).unwrap();
        let result = SyncResult {
            account,
            email: "ada@example.org".into(),
            folders: vec![FolderDelta {
                id: Some(folder),
                remote: "INBOX".into(),
                kind: FolderKind::Inbox,
                uid_validity: 1,
                uid_seen: 1,
                new: vec![Message { uid: 1, date, received, ..Default::default() }],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(session.run("sync.apply", &json!({"result": result})).unwrap()["new"], 1);
        let message = session.mailbox.messages.values().next().unwrap();
        assert_eq!((message.date, message.received), expected);
    }
}

#[test]
fn fallback_preserves_a_valid_sender_date_and_prefers_known_reception_time() {
    let mut valid = Message { date: 100, received: 200, ..Default::default() };
    assert!(!received_date::fill(&mut valid, 300));
    assert_eq!((valid.date, valid.received), (100, 200));
    let mut missing = Message { received: 200, ..Default::default() };
    assert!(received_date::fill(&mut missing, 300));
    assert_eq!((missing.date, missing.received), (200, 200));
    assert!(!received_date::fill(&mut missing, 400));
    assert_eq!((missing.date, missing.received), (200, 200));
    let mut unknown = Message::default();
    assert!(!received_date::fill(&mut unknown, 0));
    assert_eq!((unknown.date, unknown.received), (0, 0));
}

#[test]
fn existing_pst_recovers_dateless_mail_from_recorded_received_headers_without_touching_source() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("old-dateless.pst");
    let mut session = Session::empty();
    let account = session.run("account.add", &json!({"email":"ada@example.org", "kind":"local"})).unwrap()["id"].as_u64().unwrap();
    let folder = session.mailbox.folder_of_kind(account, FolderKind::Inbox).unwrap();
    let raw = b"Received: from first.example by inbox.example; Thu, 3 Dec 2026 09:16:31 +0700\r\nReceived: from sender.example by first.example; Thu, 3 Dec 2026 02:16:30 +0000\r\nFrom: sender@example.org\r\nTo: ada@example.org\r\nSubject: Synthetic old dateless message\r\nMessage-ID: <old-dateless@example.org>\r\n\r\nUnchanged body.\r\n";
    let mut message = mailcraft_mime_model::parse_fetched(raw);
    message.account = account;
    message.folder = folder;
    message.original = Some(mailcraft_model::Original { data: std::sync::Arc::new(raw.to_vec()), kept: None });
    assert_eq!((message.date, message.received), (0, 0));
    let id = session.mailbox.add_message(message).unwrap();
    session.run("file.save", &json!({"path":path})).unwrap();
    let before = std::fs::read(&path).unwrap();
    let expected = mailcraft_time::parse_rfc5322("Thu, 3 Dec 2026 09:16:31 +0700").unwrap().0;
    let mut opened = crate::store::open(&path).unwrap();
    let message = opened.mailbox.message(id).unwrap();
    assert_eq!((message.date, message.received), (expected, expected));
    assert_eq!(message.folder, folder);
    assert!(!message.read);
    assert_eq!(opened.mailbox.messages.len(), 1);
    assert_eq!(std::fs::read(&path).unwrap(), before, "opening must never write the original file");
    crate::store::load_all(&path, &mut opened.mailbox).unwrap();
    assert_eq!(opened.mailbox.message(id).unwrap().original.as_ref().unwrap().data.as_slice(), raw);
    crate::store::save(&path, &opened.mailbox).unwrap();
    let reopened = crate::io::open_path(&path).unwrap();
    let message = reopened.message(id).unwrap();
    assert_eq!((message.date, message.received), (expected, expected));
    assert_eq!(message.original.as_ref().unwrap().data.as_slice(), raw);
}

#[test]
fn reopening_never_invents_receive_time_for_old_mail_or_changes_drafts_and_valid_dates() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("timestamps.pst");
    let mut session = Session::empty();
    let account = session.run("account.add", &json!({"email":"ada@example.org", "kind":"local"})).unwrap()["id"].as_u64().unwrap();
    let folder = session.mailbox.folder_of_kind(account, FolderKind::Inbox).unwrap();
    for (subject, date, received, draft) in
        [("unknown", 0, 0, false), ("known receive", 0, 200, false), ("valid date", 100, 200, false), ("draft", 0, 200, true)]
    {
        session.mailbox.add_message(Message { account, folder, subject: subject.into(), date, received, draft, ..Default::default() }).unwrap();
    }
    session.run("file.save", &json!({"path":path})).unwrap();
    let opened = crate::store::open(&path).unwrap();
    for message in opened.mailbox.messages.values() {
        match message.subject.as_str() {
            "unknown" => assert_eq!((message.date, message.received), (0, 0)),
            "known receive" => assert_eq!((message.date, message.received), (200, 200)),
            "valid date" => assert_eq!((message.date, message.received), (100, 200)),
            "draft" => assert_eq!((message.date, message.received), (0, 200)),
            other => panic!("unexpected synthetic message {other}"),
        }
    }
}

#[test]
fn recovery_skips_unreadable_received_hops_and_leaves_unknown_dates_alone() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("trace.pst");
    let mut mailbox = mailcraft_model::Mailbox::default();
    let mut message = mailcraft_mime_model::parse_fetched(
        b"Received: invalid hop without a time\r\nReceived: from sender.example by inbox.example; Thu, 3 Dec 2026 09:16:31 +0700\r\nDate: broken\r\nSubject: synthetic trace\r\n\r\nBody.",
    );
    message.id = 1;
    let headers = message.all_headers();
    mailbox.messages.insert(1, std::sync::Arc::new(message));
    let expected = mailcraft_time::parse_rfc5322("Thu, 3 Dec 2026 09:16:31 +0700").unwrap().0;
    assert_eq!(received_date::recover(&path, &mut mailbox), 1);
    let message = mailbox.messages.get(&1).unwrap();
    assert_eq!((message.date, message.received), (expected, expected));
    assert_eq!(message.all_headers(), headers);
    assert_eq!(received_date::recover(&path, &mut mailbox), 0);
}
