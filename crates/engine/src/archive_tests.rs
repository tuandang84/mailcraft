// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(clippy::unwrap_used)]

use crate::{Session, archive, pst_store, store};
use mailcraft_model::{AccountKind, Attachment, Body, ContentRef, FolderKind, HeaderBlock, Mailbox, Message, Original};
use mailcraft_time::{Date, DateTime, parse_time};
use serde_json::json;
use std::sync::Arc;

fn instant(s: &str) -> i64 {
    let (h, m, sec) = parse_time(s.get(11..).unwrap()).unwrap();
    DateTime::new(Date::parse_iso(s.get(..10).unwrap()).unwrap(), h, m, sec).unwrap().to_timestamp(0)
}

fn fixture() -> (tempfile::TempDir, Session) {
    let dir = tempfile::tempdir().unwrap();
    let mut mb = Mailbox::with_local_account("Synthetic owner", "owner@example.org");
    mb.accounts.first_mut().unwrap().kind = AccountKind::Pop3;
    let account = mb.accounts.first().unwrap().id;
    let inbox = mb.folder_of_kind(account, FolderKind::Inbox).unwrap();
    for (index, (date, received)) in [
        ("2025-01-01T10:00:00", "2025-01-01T10:01:00"),
        ("2026-03-04T10:00:00", "2026-03-04T10:00:00"),
        ("2025-01-01T10:00:00", "2026-12-01T10:00:00"),
    ]
    .into_iter()
    .enumerate()
    {
        mb.add_message(Message {
            account,
            folder: inbox,
            date: instant(date),
            received: instant(received),
            subject: format!("Invented archive message {index}"),
            message_id: format!("fixture-{index}@example.org"),
            body: mailcraft_model::Body { text: "Complete body".into(), html: Some("<p>Complete <b>HTML</b></p>".into()) },
            attachments: vec![Attachment::new("test.bin", "application/octet-stream", vec![7; 8192])],
            original: Original::new(b"From: sender@example.org\r\n\r\nSynthetic raw original\r\n".to_vec()),
            ..Message::default()
        })
        .unwrap();
    }
    let path = dir.path().join("active.pst");
    store::save(&path, &mb).unwrap();
    let mut s = Session::at(store::open(&path).unwrap().mailbox, instant("2026-12-04T10:00:00"), 0);
    s.path = Some(path);
    s.run("archive.configure", &json!({"path": dir.path().join("archive.pst")})).unwrap();
    (dir, s)
}

#[test]
fn compressed_archive_round_trip_resumes_and_keeps_recent_replies() {
    let (dir, mut s) = fixture();
    s.mailbox.archive_policy = None;
    let db = dir.path().join("rolling.sqlite");
    archive::configure(&mut s, &db, 12, true).unwrap();
    let job = archive::plan(&s).unwrap();
    assert_eq!(job.ids.len(), 2);
    let parent = s.mailbox.message(*job.ids.first().unwrap()).unwrap().clone();
    let receipt = archive::copy(job).unwrap();
    assert_eq!(receipt.copied, 2);
    drop(receipt);
    let receipt = archive::copy(archive::plan(&s).unwrap()).unwrap();
    assert_eq!(receipt.copied, 0);
    let check = mailcraft_archive::Store::open(&db, false).unwrap();
    for (id, hash) in &receipt.verified {
        let raw = check.native(check.lookup(hash).unwrap().unwrap()).unwrap();
        let restored: Message = serde_json::from_slice(&raw).unwrap();
        assert_eq!(&restored.id, id);
        assert_eq!(restored.attachments.first().unwrap().data.as_slice(), vec![7; 8192]);
        assert!(restored.original_bytes().unwrap().ends_with(b"original\r\n"));
    }
    s.mailbox
        .add_message(Message {
            account: parent.account,
            folder: parent.folder,
            subject: format!("Re: {}", parent.subject),
            in_reply_to: parent.message_id,
            message_id: "new@example.org".into(),
            date: s.now(),
            received: s.now(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(archive::apply(&mut s, &receipt).unwrap(), 1);
    assert!(s.mailbox.message(parent.id).is_some());
    assert!(archive::plan(&s).unwrap().ids.is_empty());
}

#[test]
fn archive_boundary_received_date_drafts_and_sent_date() {
    let (_dir, mut s) = fixture();
    let account = s.mailbox.accounts.first().unwrap().id;
    let inbox = s.mailbox.folder_of_kind(account, FolderKind::Inbox).unwrap();
    for kind in [FolderKind::Drafts, FolderKind::Outbox, FolderKind::Sent] {
        let folder = if let Some(id) = s.mailbox.folder_of_kind(account, kind) {
            id
        } else {
            let id = s.mailbox.add_folder(account, None, "Outbox").unwrap();
            s.mailbox.folders.iter_mut().find(|f| f.id == id).unwrap().kind = kind;
            id
        };
        s.mailbox.add_message(Message { account, folder, date: instant("2025-01-01T10:00:00"), received: s.now(), ..Message::default() }).unwrap();
    }
    s.mailbox.add_message(Message { account, folder: inbox, date: 0, received: i64::MIN, ..Message::default() }).unwrap();
    let job = archive::plan(&s).unwrap();
    assert_eq!(job.cutoff, instant("2026-03-04T10:00:00"));
    assert_eq!(job.ids.len(), 2); // one old received message, and Sent by sent date
    assert!(job.ids.iter().all(|id| !s.mailbox.message(*id).unwrap().draft));
}

#[test]
fn archive_copy_verifies_all_parts_before_apply_and_resumes_without_duplicates() {
    let (_dir, mut s) = fixture();
    let before = s.mailbox.clone();
    let receipt = archive::copy(archive::plan(&s).unwrap()).unwrap();
    assert_eq!(s.mailbox, before, "copy alone cannot remove working mail");
    drop(receipt); // interruption before saving the working mailbox
    let receipt = archive::copy(archive::plan(&s).unwrap()).unwrap_or_else(|e| panic!("retry: {e}"));
    let archived = store::open(&receipt.archive).unwrap().mailbox;
    assert_eq!(archived.messages.len(), 1);
    assert!(archived.accounts.iter().all(|a| a.kind == AccountKind::Local && a.incoming.is_none() && a.pop3.is_none()));
    assert_eq!(archive::apply(&mut s, &receipt).unwrap(), 1);
    assert_eq!(s.mailbox.messages.len(), 2);
    assert_eq!(s.mailbox.accounts, before.accounts);
    assert_eq!(s.mailbox.folders, before.folders);
    assert_eq!(s.mailbox.signatures, before.signatures);
    store::save(s.path.as_ref().unwrap(), &s.mailbox).unwrap();
    assert_eq!(store::open(s.path.as_ref().unwrap()).unwrap().mailbox.messages.len(), 2);
    for (id, fingerprint) in receipt.verified {
        let m = pst_store::load_message(archived.message(id).unwrap(), &receipt.archive).unwrap();
        assert_eq!(pst_store::message_fingerprint(&m).unwrap(), fingerprint);
        assert!(!m.attachments.first().unwrap().data.is_empty());
        assert!(m.original.as_ref().unwrap().data.ends_with(b"original\r\n"));
    }
}

#[test]
fn archive_apply_keeps_concurrent_edits_new_mail_and_metadata() {
    let (_dir, mut s) = fixture();
    let receipt = archive::copy(archive::plan(&s).unwrap()).unwrap();
    let id = receipt.verified.first().unwrap().0;
    let changed = Arc::make_mut(s.mailbox.messages.get_mut(&id).unwrap());
    changed.read = !changed.read;
    let mut incoming = Message::clone(s.mailbox.message(id).unwrap());
    incoming.id = 0;
    incoming.subject = "Unrelated new message".into();
    incoming.message_id = "unrelated-new@example.org".into();
    incoming.date = s.now();
    incoming.received = s.now();
    let incoming_id = s.mailbox.add_message(incoming).unwrap();
    s.mailbox.accounts.first_mut().unwrap().name = "Changed while copying".into();
    assert_eq!(archive::apply(&mut s, &receipt).unwrap(), 0);
    assert!(s.mailbox.message(id).is_some() && s.mailbox.message(incoming_id).is_some());
    assert_eq!(s.mailbox.accounts.first().unwrap().name, "Changed while copying");
    drop(receipt);
    let again = archive::copy(archive::plan(&s).unwrap()).unwrap();
    assert_eq!(archive::apply(&mut s, &again).unwrap(), 1);
    assert!(s.mailbox.message(incoming_id).is_some());
    assert_eq!(store::open(&again.archive).unwrap().mailbox.messages.len(), 1);
}

#[test]
fn archive_refuses_unrelated_files_same_path_and_competing_writer() {
    let (dir, s) = fixture();
    let mut other = Session::new(s.mailbox.clone());
    other.path = s.path.clone();
    other.mailbox.archive_policy = None;
    assert!(archive::configure(&mut other, s.path.as_ref().unwrap(), 9, true).is_err());
    let foreign = dir.path().join("foreign.pst");
    std::fs::write(&foreign, b"unrelated").unwrap();
    assert!(archive::configure(&mut other, &foreign, 9, true).is_err());
    let job = archive::plan(&s).unwrap();
    let _lease = archive::Lease::acquire(std::path::Path::new(&job.policy.path)).unwrap();
    assert!(archive::copy(job).is_err());
    assert_eq!(s.mailbox.messages.len(), 3);
}

#[test]
fn archive_month_end_cutoff_is_calendar_months() {
    let (_dir, mut s) = fixture();
    let mut other = Session::at(s.mailbox.clone(), instant("2026-11-30T12:34:56"), 0);
    other.path = s.path.take();
    assert_eq!(archive::plan(&other).unwrap().cutoff, instant("2026-02-28T12:34:56"));
}

fn add_old(s: &mut Session, number: usize) -> u64 {
    let account = s.mailbox.accounts.first().unwrap().id;
    let folder = s.mailbox.folder_of_kind(account, FolderKind::Inbox).unwrap();
    s.mailbox
        .add_message(Message {
            account,
            folder,
            subject: format!("Synthetic batch {number}"),
            date: 1_600_000_000,
            received: 1_600_000_000,
            body: Body { text: format!("Body {number}: {}", "invented ".repeat(200)), html: Some(format!("<p>Invented HTML {number}</p>")) },
            hidden_text: format!("Hidden synthetic preheader {number}"),
            header_block: HeaderBlock::of(&[mailcraft_model::headers::HeaderLine { at: 0, name: "X-Invented".into(), value: number.to_string() }]),
            original: Original::new(format!("From: sender@example.org\r\n\r\nOriginal {number}\r\n").into_bytes()),
            attachments: vec![Attachment::new(
                format!("part-{number}.bin"),
                "application/octet-stream",
                vec![u8::try_from(number % 256).unwrap(); 16_384],
            )],
            ..Message::default()
        })
        .unwrap()
}

#[test]
fn archive_many_batches_preserve_both_pst_sources_and_all_working_metadata() {
    let (_dir, mut s) = fixture();
    for i in 0..133 {
        add_old(&mut s, i);
    }
    let now = s.now();
    let account = s.mailbox.accounts.first_mut().unwrap();
    account.pop3 = Some(mailcraft_model::pop::Pop3State {
        seen: ["invented-uidl".into()].into(),
        downloaded_at: [("invented-uidl".into(), now)].into(),
        ..Default::default()
    });
    let source = s.path.clone().unwrap();
    store::save(&source, &s.mailbox).unwrap();
    s.replace_mailbox(store::open(&source).unwrap().mailbox);
    let baseline = s.mailbox.clone();
    let expected: std::collections::BTreeMap<_, _> =
        baseline.messages.iter().map(|(id, m)| (*id, pst_store::message_fingerprint(m).unwrap())).collect();
    let archive_path = std::path::PathBuf::from(&baseline.archive_policy.as_ref().unwrap().path);
    let mut batches = 0;
    loop {
        let job = archive::plan(&s).unwrap();
        if job.ids.is_empty() {
            break;
        }
        assert!(job.ids.len() <= archive::BATCH_MESSAGES);
        let receipt = archive::copy(job).unwrap();
        assert!(archive::Lease::acquire(&archive_path).is_err());
        assert_eq!(archive::apply(&mut s, &receipt).unwrap(), receipt.verified.len());
        store::save(&source, &s.mailbox).unwrap();
        drop(receipt);
        batches += 1;
    }
    assert_eq!(batches, 3);
    assert_eq!(s.mailbox.messages.len(), 2);
    let active = store::open(&source).unwrap().mailbox;
    let archived = store::open(&archive_path).unwrap().mailbox;
    assert_eq!(archived.messages.len(), 134);
    assert!(active.messages.keys().all(|id| !archived.messages.contains_key(id)));
    assert_eq!(active.messages.len() + archived.messages.len(), expected.len());
    for (path, mailbox) in [(&source, &active), (&archive_path, &archived)] {
        for (id, m) in &mailbox.messages {
            let whole = pst_store::load_message(m, path).unwrap();
            assert_eq!(pst_store::message_fingerprint(&whole).unwrap(), expected[id]);
        }
    }
    let mut metadata = active;
    metadata.messages = baseline.messages.clone();
    metadata.archive_policy = baseline.archive_policy.clone();
    assert_eq!(metadata, baseline, "accounts, signatures, POP3 receipts and all other settings survive");
}

#[test]
fn archive_failed_batch_rolls_back_after_streaming_a_valid_message() {
    let (_dir, mut s) = fixture();
    let first = archive::copy(archive::plan(&s).unwrap()).unwrap();
    let path = first.archive.clone();
    drop(first);
    add_old(&mut s, 1);
    let broken = add_old(&mut s, 2);
    store::save(s.path.as_ref().unwrap(), &s.mailbox).unwrap();
    let before = std::fs::read(&path).unwrap();
    let archived_before = store::open(&path).unwrap().mailbox;
    let fingerprints: std::collections::BTreeMap<_, _> = archived_before
        .messages
        .iter()
        .map(|(id, m)| (*id, pst_store::message_fingerprint(&pst_store::load_message(m, &path).unwrap()).unwrap()))
        .collect();
    let working = s.mailbox.clone();
    let mut job = archive::plan(&s).unwrap();
    let part = Arc::make_mut(job.snapshot.messages.get_mut(&broken).unwrap()).attachments.first_mut().unwrap();
    part.data = Arc::default();
    part.kept = Some(ContentRef { sha256: [99; 32], len: 16_384 });
    assert!(archive::copy(job).is_err());
    let after = std::fs::read(&path).unwrap();
    assert_eq!(after.len(), before.len());
    assert_eq!(after.get(..564), before.get(..564), "the original PST header and roots are restored");
    // Streaming may reuse blocks that were already free. Their unreferenced bytes are not
    // journalled; the committed mailbox and every part reachable from it must remain intact.
    let reopened = store::open(&path).unwrap();
    assert_eq!(reopened.repaired, 0);
    assert!(reopened.notice().is_none());
    assert_eq!(reopened.mailbox, archived_before);
    for (id, m) in &reopened.mailbox.messages {
        assert_eq!(pst_store::message_fingerprint(&pst_store::load_message(m, &path).unwrap()).unwrap(), fingerprints[id]);
    }
    assert_eq!(s.mailbox, working);
    assert!(archive::Lease::acquire(&path).is_ok());
    let receipt = archive::copy(archive::plan(&s).unwrap()).unwrap();
    assert_eq!(archive::apply(&mut s, &receipt).unwrap(), 3);
    assert_eq!(store::open(&path).unwrap().mailbox.messages.len(), 3);
}

#[test]
fn archive_working_save_failure_restarts_without_duplicates_or_missing_mail() {
    let (_dir, mut s) = fixture();
    let source = s.path.clone().unwrap();
    store::save(&source, &s.mailbox).unwrap();
    let receipt = archive::copy(archive::plan(&s).unwrap()).unwrap();
    let path = receipt.archive.clone();
    archive::apply(&mut s, &receipt).unwrap();
    let locked = std::fs::OpenOptions::new().read(true).write(true).open(&source).unwrap();
    locked.try_lock().unwrap();
    assert!(store::save(&source, &s.mailbox).is_err());
    drop(locked);
    drop(receipt); // process stops before the working save is durable
    s.replace_mailbox(store::open(&source).unwrap().mailbox);
    assert_eq!(s.mailbox.messages.len(), 3);
    let retried = archive::copy(archive::plan(&s).unwrap()).unwrap();
    assert_eq!(archive::apply(&mut s, &retried).unwrap(), 1);
    store::save(&source, &s.mailbox).unwrap();
    assert_eq!(store::open(&path).unwrap().mailbox.messages.len(), 1);
    assert_eq!(store::open(&source).unwrap().mailbox.messages.len(), 2);
}

#[test]
fn archive_keeps_messages_moved_to_drafts_or_to_a_server_during_copy() {
    let (_dir, mut s) = fixture();
    let receipt = archive::copy(archive::plan(&s).unwrap()).unwrap();
    let id = receipt.verified.first().unwrap().0;
    let account = s.mailbox.accounts.first().unwrap().id;
    let drafts = s.mailbox.folder_of_kind(account, FolderKind::Drafts).unwrap();
    Arc::make_mut(s.mailbox.messages.get_mut(&id).unwrap()).folder = drafts;
    assert_eq!(archive::apply(&mut s, &receipt).unwrap(), 0);
    assert!(s.mailbox.messages.contains_key(&id));
}

fn conversation(s: &mut Session, count: usize) -> Vec<u64> {
    s.mailbox.messages.clear();
    (0..count)
        .map(|i| {
            let id = add_old(s, i);
            let message = Arc::make_mut(s.mailbox.messages.get_mut(&id).unwrap());
            message.subject = if i == 0 { "Synthetic conversation".into() } else { "Re: Synthetic conversation".into() };
            message.message_id = format!("conversation-{i}@example.org");
            if i > 0 {
                message.in_reply_to = format!("conversation-{}@example.org", i - 1);
                message.references = vec!["conversation-0@example.org".into()];
            }
            id
        })
        .collect()
}

#[test]
fn archive_recent_reply_keeps_whole_conversation_across_inbox_and_sent() {
    for sent in [false, true] {
        let (_dir, mut s) = fixture();
        let ids = conversation(&mut s, 4);
        let account = s.mailbox.accounts.first().unwrap().id;
        let folder = s.mailbox.folder_of_kind(account, if sent { FolderKind::Sent } else { FolderKind::Inbox }).unwrap();
        let reply = Arc::make_mut(s.mailbox.messages.get_mut(ids.last().unwrap()).unwrap());
        reply.folder = folder;
        reply.date = if sent { instant("2026-03-04T10:00:00") } else { 1_600_000_000 };
        reply.received = if sent { 1_600_000_000 } else { instant("2026-03-04T10:00:00") };
        assert!(archive::plan(&s).unwrap().ids.is_empty(), "a reply at the boundary keeps all older members");
        let unrelated = add_old(&mut s, 99);
        Arc::make_mut(s.mailbox.messages.get_mut(&unrelated).unwrap()).subject = "Synthetic conversation".into();
        Arc::make_mut(s.mailbox.messages.get_mut(&unrelated).unwrap()).message_id = "unrelated@example.org".into();
        assert_eq!(archive::plan(&s).unwrap().ids, vec![unrelated], "equal subjects with independent ids are independent conversations");
    }
}

#[test]
fn archive_new_reply_during_copy_keeps_every_old_member() {
    let (_dir, mut s) = fixture();
    let ids = conversation(&mut s, 4);
    store::save(s.path.as_ref().unwrap(), &s.mailbox).unwrap();
    let receipt = archive::copy(archive::plan(&s).unwrap()).unwrap();
    let reply = add_old(&mut s, 99);
    let now = s.now();
    let m = Arc::make_mut(s.mailbox.messages.get_mut(&reply).unwrap());
    m.subject = "Re: Synthetic conversation".into();
    m.in_reply_to = "conversation-0@example.org".into();
    m.message_id = "recent-reply@example.org".into();
    m.received = now;
    assert_eq!(archive::apply(&mut s, &receipt).unwrap(), 0);
    assert!(ids.iter().all(|id| s.mailbox.messages.contains_key(id)));
    assert!(archive::plan(&s).unwrap().ids.is_empty());
}

#[test]
fn archive_long_conversation_is_removed_only_when_every_batch_is_verified() {
    let (_dir, mut s) = fixture();
    let ids = conversation(&mut s, 80);
    let source = s.path.clone().unwrap();
    store::save(&source, &s.mailbox).unwrap();
    let first = archive::copy(archive::plan(&s).unwrap()).unwrap();
    assert_eq!(first.copied, 64);
    assert!(first.verified.is_empty());
    assert_eq!(archive::apply(&mut s, &first).unwrap(), 0);
    assert_eq!(s.mailbox.messages.len(), 80);
    let path = first.archive.clone();
    drop(first);
    // Restart after a partially copied group: existing verified parts are reused.
    s.replace_mailbox(store::open(&source).unwrap().mailbox);
    let second = archive::copy(archive::plan(&s).unwrap()).unwrap();
    assert_eq!(second.copied, 16);
    assert_eq!(second.verified.len(), 80);
    assert_eq!(archive::apply(&mut s, &second).unwrap(), 80);
    store::save(&source, &s.mailbox).unwrap();
    let archived = store::open(&path).unwrap().mailbox;
    assert!(ids.iter().all(|id| archived.messages.contains_key(id)));
    assert!(store::open(&source).unwrap().mailbox.messages.is_empty());
}

#[test]
fn archive_reply_between_copy_batches_keeps_the_complete_long_conversation() {
    let (_dir, mut s) = fixture();
    conversation(&mut s, 80);
    store::save(s.path.as_ref().unwrap(), &s.mailbox).unwrap();
    let first = archive::copy(archive::plan(&s).unwrap()).unwrap();
    assert_eq!(archive::apply(&mut s, &first).unwrap(), 0);
    drop(first);
    let reply = add_old(&mut s, 99);
    let now = s.now();
    let m = Arc::make_mut(s.mailbox.messages.get_mut(&reply).unwrap());
    m.subject = "Re: Synthetic conversation".into();
    m.in_reply_to = "conversation-0@example.org".into();
    m.received = now;
    s.mailbox_changed();
    assert!(archive::plan(&s).unwrap().ids.is_empty());
    assert_eq!(s.mailbox.messages.len(), 81);
}

#[test]
fn archive_search_reads_deferred_text_without_loading_attachments_or_writing_files() {
    let (_dir, mut s) = fixture();
    for i in 0..133 {
        add_old(&mut s, i);
    }
    let source = s.path.clone().unwrap();
    store::save(&source, &s.mailbox).unwrap();
    while !archive::plan(&s).unwrap().ids.is_empty() {
        let receipt = archive::copy(archive::plan(&s).unwrap()).unwrap();
        archive::apply(&mut s, &receipt).unwrap();
        store::save(&source, &s.mailbox).unwrap();
    }
    let opened = archive::open(&source, s.mailbox.archive_policy.as_ref().unwrap()).unwrap();
    assert!(opened.mailbox.messages.values().all(|m| m.body.text.is_empty() && m.attachments.iter().all(|a| a.data.is_empty())));
    let before = std::fs::read(&opened.path).unwrap();
    let lease = Arc::new(opened.lease);
    for (query, expected) in [("body:invented", 133), ("body:\"Body 132\"", 1), ("Hidden synthetic preheader", 133), ("subject:fixture", 0)] {
        let found = archive::search(archive::SearchJob {
            progress: None,
            lease: lease.clone(),
            path: opened.path.clone(),
            mailbox: opened.mailbox.clone(),
            query: query.into(),
            prefs: s.prefs.clone(),
            now: s.now(),
            zone: s.zone(),
            cancel: Arc::default(),
        })
        .unwrap();
        assert_eq!(found.unreadable, 0, "{query}");
        assert_eq!(found.ids.len(), expected, "{query}");
    }
    let cancelled = archive::search(archive::SearchJob {
        progress: None,
        lease: lease.clone(),
        path: opened.path.clone(),
        mailbox: opened.mailbox,
        query: "body:invented".into(),
        prefs: s.prefs.clone(),
        now: s.now(),
        zone: s.zone(),
        cancel: Arc::new(std::sync::atomic::AtomicBool::new(true)),
    });
    assert!(cancelled.is_err());
    assert_eq!(std::fs::read(&opened.path).unwrap(), before);
    assert!(archive::Lease::acquire(&opened.path).is_err());
    drop(lease);
    assert!(archive::Lease::acquire(&opened.path).is_ok());
}

#[test]
fn archive_imported_original_dates_preserve_content_and_recent_conversations() {
    let (_dir, mut s) = fixture();
    let now = s.now();
    let imported = add_old(&mut s, 901);
    let conversation = add_old(&mut s, 902);
    let reply = add_old(&mut s, 903);
    let unconfirmed = add_old(&mut s, 904);
    for id in [imported, conversation, reply, unconfirmed] {
        Arc::make_mut(s.mailbox.messages.get_mut(&id).unwrap()).received = now;
    }
    let parent_id = s.mailbox.messages.get(&conversation).unwrap().message_id.clone();
    let parent_subject = s.mailbox.messages.get(&conversation).unwrap().subject.clone();
    let m = Arc::make_mut(s.mailbox.messages.get_mut(&reply).unwrap());
    m.date = now;
    m.subject = format!("Re: {parent_subject}");
    m.in_reply_to = parent_id;
    let source = s.path.clone().unwrap();
    store::save(&source, &s.mailbox).unwrap();
    let before = s.mailbox.clone();
    let original: Vec<_> =
        [imported, conversation, reply].into_iter().map(|id| json!({"id": id, "date": s.mailbox.messages.get(&id).unwrap().date})).collect();
    s.run("archive.originalDates", &json!({"messages": original})).unwrap();
    store::save(&source, &s.mailbox).unwrap();
    s.replace_mailbox(store::open(&source).unwrap().mailbox);
    let policy = s.mailbox.archive_policy.clone().unwrap();
    s.run("archive.configure", &json!({"path":policy.path})).unwrap();
    assert_eq!(s.mailbox.archive_policy.as_ref().unwrap().original_dates, policy.original_dates);
    let job = archive::plan(&s).unwrap();
    assert!(job.ids.contains(&imported));
    for kept in [conversation, reply, unconfirmed] {
        assert!(!job.ids.contains(&kept));
    }
    let receipt = archive::copy(job).unwrap();
    archive::apply(&mut s, &receipt).unwrap();
    store::save(&source, &s.mailbox).unwrap();
    let archived = store::open(&receipt.archive).unwrap().mailbox;
    assert_eq!(
        pst_store::message_fingerprint(archived.messages.get(&imported).unwrap()).unwrap(),
        pst_store::message_fingerprint(before.messages.get(&imported).unwrap()).unwrap()
    );
    assert_eq!(archived.messages.get(&imported).unwrap().received, now);
    for kept in [conversation, reply, unconfirmed] {
        assert!(s.mailbox.messages.contains_key(&kept));
    }
}

#[test]
fn archive_original_date_confirmation_is_atomic_and_rejects_stale_or_remote_messages() {
    let (_dir, mut s) = fixture();
    let id = add_old(&mut s, 950);
    let date = s.mailbox.messages.get(&id).unwrap().date;
    let original = s.mailbox.clone();
    for messages in [
        json!([{ "id":id,"date":date },{"id":u64::MAX,"date":date}]),
        json!([{ "id":id,"date":date+1 }]),
        json!([{ "id":id,"date":0 }]),
        json!([{ "id":id,"date":date },{"id":id,"date":date}]),
    ] {
        assert!(s.run("archive.originalDates", &json!({"messages":messages})).is_err());
        assert_eq!(s.mailbox, original);
    }
    s.mailbox.accounts.first_mut().unwrap().kind = AccountKind::Imap;
    assert!(s.run("archive.originalDates", &json!({"messages":[{"id":id,"date":date}]})).is_err());
}
