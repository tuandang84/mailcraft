// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

use mailcraft_model::pop::{Pop3Message, Pop3Result, Pop3Source};
use mailcraft_model::sync::SyncResult;
use mailcraft_model::{AccountKind, FolderKind, Id, Message};
use serde_json::json;

use crate::{Session, cmd};

fn session() -> (Session, Id) {
    let mut s = Session::empty();
    let result = s
        .run(
            "account.add",
            &json!({
                "email": "ada@example.org", "kind": "pop3", "incoming": {"host": "pop.example.org", "port": 995, "security": "tls"},
                "outgoing": {"host": "smtp.example.org", "port": 587, "security": "starttls"}
            }),
        )
        .unwrap();
    (s, result["id"].as_u64().unwrap())
}

fn downloaded(s: &Session, account: Id, uidls: &[&str]) -> SyncResult {
    SyncResult {
        account,
        email: "ada@example.org".into(),
        pop3: Some(Pop3Result {
            source: Pop3Source::of(s.mailbox.account(account).unwrap()).unwrap(),
            new: uidls
                .iter()
                .map(|uidl| Pop3Message { uidl: (*uidl).into(), message: Message { subject: (*uidl).into(), ..Default::default() } })
                .collect(),
        }),
        ..Default::default()
    }
}

fn apply(s: &mut Session, result: SyncResult) -> serde_json::Value {
    s.run("sync.apply", &json!({"result": result})).unwrap()
}

#[test]
fn pop3_without_a_usable_date_uses_receive_time_and_stays_newest_after_pst_reopen() {
    let now = 1_796_300_000;
    for date in ["", "Date: not a date\r\n", "Date: \r\n"] {
        let (mut s, account) = session();
        s.clock.now = Some(now - 60);
        let mut older = downloaded(&s, account, &["older"]);
        older.pop3.as_mut().unwrap().new[0].message.date = now - 60;
        older.pop3.as_mut().unwrap().new[0].message.received = now - 60;
        apply(&mut s, older);
        s.clock.now = Some(now);
        let raw = format!(
            "From: sender@example.org\r\nTo: ada@example.org\r\n{date}Subject: A new dateless message\r\nMessage-ID: <dateless@example.org>\r\n\r\nSynthetic body.\r\n"
        );
        let mut message = mailcraft_mime_model::parse_fetched(raw.as_bytes());
        assert_eq!((message.date, message.received), (0, 0));
        message.original = Some(mailcraft_model::Original { data: std::sync::Arc::new(raw.as_bytes().to_vec()), kept: None });
        let mut result = downloaded(&s, account, &["dateless"]);
        result.pop3.as_mut().unwrap().new[0].message = message;
        let replay = result.clone();
        assert_eq!(apply(&mut s, result)["new"], 1);
        let message = s.mailbox.messages.values().find(|m| m.message_id == "dateless@example.org").unwrap();
        let id = message.id;
        assert_eq!((message.date, message.received), (now, now));
        assert_eq!(message.original.as_ref().unwrap().data.as_slice(), raw.as_bytes());
        s.run("folder.select", &json!({"kind": "inbox", "account": account})).unwrap();
        assert_eq!(s.rows().first().unwrap().id, id);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("dateless.pst");
        s.run("file.save", &json!({"path": path})).unwrap();
        s.run("file.open", &json!({"path": path})).unwrap();
        let message = s.mailbox.message(id).unwrap();
        assert_eq!((message.date, message.received), (now, now));
        s.clock.now = Some(now + 3600);
        assert_eq!(apply(&mut s, replay)["new"], 0);
        let state = s.mailbox.account(account).unwrap().pop3.as_ref().unwrap();
        assert_eq!(state.downloaded_at["dateless"], now);
        assert_eq!(state.seen.len(), 2);
        assert_eq!(s.mailbox.message(id).unwrap().date, now);
        let loaded = crate::io::open_path(&path).unwrap();
        assert_eq!(loaded.message(id).unwrap().original.as_ref().unwrap().data.as_slice(), raw.as_bytes());
    }
}

#[test]
fn pop3_keeps_valid_sender_dates_and_records_retention_by_actual_download_time() {
    let (mut s, account) = session();
    let now = 1_796_300_000;
    s.clock.now = Some(now);
    let raw = b"From: sender@example.org\r\nDate: Tue, 1 Dec 2026 08:00:00 +0700\r\nSubject: Valid sender date\r\n\r\nSynthetic body.";
    let message = mailcraft_mime_model::parse_fetched(raw);
    let dates = (message.date, message.received);
    assert_ne!(dates.0, 0);
    let mut result = downloaded(&s, account, &["valid-date"]);
    result.pop3.as_mut().unwrap().new[0].message = message;
    assert_eq!(apply(&mut s, result)["new"], 1);
    let message = s.mailbox.messages.values().next().unwrap();
    assert_eq!((message.date, message.received), dates);
    assert_eq!(s.mailbox.account(account).unwrap().pop3.as_ref().unwrap().downloaded_at["valid-date"], now);
}

#[test]
fn pop3_retention_requires_a_saved_copy_and_survives_pst_reopen() {
    use mailcraft_model::pop::RETENTION_SECONDS;
    let (mut s, account) = session();
    s.clock.now = Some(1_795_900_000);
    let result = downloaded(&s, account, &["one"]);
    apply(&mut s, result);
    s.clock.now = Some(1_795_900_000 + RETENTION_SECONDS - 1);
    assert!(cmd::account::sync_request(&s, account).unwrap().pop3_delete.is_empty());
    s.clock.now = Some(1_795_900_000 + RETENTION_SECONDS);
    assert!(cmd::account::sync_request(&s, account).unwrap().pop3_delete.is_empty(), "no on-disk copy");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("retention.pst");
    s.run("file.save", &json!({"path": path})).unwrap();
    assert!(cmd::account::sync_request(&s, account).unwrap().pop3_delete.contains("one"));
    s.run("file.open", &json!({"path": path})).unwrap();
    assert!(cmd::account::sync_request(&s, account).unwrap().pop3_delete.contains("one"));
}

#[test]
fn legacy_pop3_receipts_start_the_clock_without_trusting_the_message_date() {
    use mailcraft_model::pop::{Pop3State, RETENTION_SECONDS};
    let (mut s, account) = session();
    s.clock.now = Some(1_795_900_000);
    let source = Pop3Source::of(s.mailbox.account(account).unwrap()).unwrap();
    s.mailbox.account_mut(account).unwrap().pop3 =
        Some(Pop3State { source, seen: std::collections::BTreeSet::from(["legacy".into()]), ..Default::default() });
    let mut result = downloaded(&s, account, &["new"]);
    result.pop3.as_mut().unwrap().new[0].message.date = 1;
    apply(&mut s, result);
    let state = s.mailbox.account(account).unwrap().pop3.as_ref().unwrap();
    assert_eq!(state.downloaded_at["legacy"], s.now());
    assert_eq!(state.downloaded_at["new"], s.now());
    assert!(state.due(s.now() + RETENTION_SECONDS - 1).is_empty());
}

#[test]
fn pop3_failed_save_prevents_expiry_and_incomplete_downloads_never_get_receipts() {
    use mailcraft_model::pop::RETENTION_SECONDS;
    let (mut s, account) = session();
    s.clock.now = Some(1_795_900_000);
    let mut result = downloaded(&s, account, &["complete", "truncated", "headers-only", "missing-part"]);
    let messages = &mut result.pop3.as_mut().unwrap().new;
    messages[1].message.incomplete = true;
    messages[2].message.unfetched = true;
    messages[3].message.not_downloaded = 1;
    assert_eq!(apply(&mut s, result)["new"], 1);
    let at = s.mailbox.account(account).unwrap().pop3.as_ref().unwrap().downloaded_at["complete"];
    s.clock.now = Some(s.now() + RETENTION_SECONDS);
    let duplicate = downloaded(&s, account, &["complete"]);
    apply(&mut s, duplicate);
    let state = s.mailbox.account(account).unwrap().pop3.as_ref().unwrap();
    assert_eq!(state.downloaded_at["complete"], at, "duplicate results must not restart retention");
    assert_eq!(state.seen.len(), 1);
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("not-a-directory");
    std::fs::write(&parent, b"synthetic blocker").unwrap();
    s.path = Some(parent.join("mailbox.pst"));
    assert!(cmd::account::sync_request(&s, account).unwrap().pop3_delete.is_empty());
    assert_eq!(std::fs::read(parent).unwrap(), b"synthetic blocker");
}

#[test]
fn pop3_account_roundtrips_and_has_no_imap_pushes() {
    let (s, account) = session();
    assert_eq!(s.mailbox.account(account).unwrap().kind, AccountKind::Pop3);
    let req = cmd::account::sync_request(&s, account).unwrap();
    assert!(req.ops.is_empty() && req.places.is_empty() && req.folders.is_empty());
    assert!(s.mailbox.account(account).unwrap().kind.has_server());
    assert!(s.mailbox.account(account).unwrap().kind.sends_mail());
}

#[test]
fn pop3_server_confirmation_and_agent_questions_name_the_receiving_protocol() {
    let (s, account) = session();
    let original = s.mailbox.account(account).unwrap();
    assert_eq!(cmd::account::servers_text(original), "pop3 pop.example.org:995, smtp smtp.example.org:587");
    let mut implicit_port = original.clone();
    implicit_port.incoming.as_mut().unwrap().port = 0;
    assert_eq!(cmd::account::servers_text(&implicit_port), "pop3 pop.example.org, smtp smtp.example.org:587");
    let added = crate::agent::describe(
        &s,
        "account.add",
        &json!({"email": "other@example.org", "kind": "pop3", "incoming": {"host": "pop.other.example", "port": 995}}),
    );
    assert!(added.contains("pop3 pop.other.example:995"), "{added}");
    assert!(!added.contains("imap "), "{added}");
    let edited = crate::agent::describe(&s, "account.edit", &json!({"id": account, "incoming": {"host": "pop.other.example", "port": 110}}));
    assert!(edited.contains("pop3 pop.example.org:995") && edited.contains("pop3 pop.other.example:110"), "{edited}");
    assert!(!edited.contains("imap "), "{edited}");
}

#[test]
fn pop3_uidls_survive_moves_deletions_save_reload_and_undo() {
    let (mut s, account) = session();
    let result = downloaded(&s, account, &["one", "two", "one", ""]);
    assert_eq!(apply(&mut s, result)["new"], 2);
    let one = s.mailbox.messages.values().find(|m| m.subject == "one").unwrap().id;
    let archive = s.mailbox.folder_of_kind(account, FolderKind::Archive).unwrap();
    s.run("mail.move", &json!({"id": one, "folder": archive})).unwrap();
    let result = downloaded(&s, account, &["one", "two", "three"]);
    assert_eq!(apply(&mut s, result)["new"], 1);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.mailbox.account(account).unwrap().pop3.as_ref().unwrap().seen.len(), 3);
    s.run("mail.deletePermanently", &json!({"id": one})).unwrap();
    let bytes = serde_json::to_vec(&s.mailbox).unwrap();
    s.mailbox = serde_json::from_slice(&bytes).unwrap();
    let result = downloaded(&s, account, &["one", "two", "three"]);
    assert_eq!(apply(&mut s, result)["new"], 0);
    assert!(s.mailbox.message(one).is_none());
    assert_eq!(cmd::account::unpushed(&s, account), 0);
    assert!(s.mailbox.pending.is_empty());
}

#[test]
fn pop3_ignores_in_flight_results_after_server_settings_change() {
    let (mut s, account) = session();
    let old = downloaded(&s, account, &["one"]);
    let old2 = old.clone();
    apply(&mut s, old);
    s.run("account.edit", &json!({"id": account, "incoming": {"host": "pop.other.example", "port": 995}})).unwrap();
    assert_eq!(s.mailbox.account(account).unwrap().kind, AccountKind::Pop3);
    assert!(s.mailbox.account(account).unwrap().pop3.is_none());
    assert!(s.run("sync.apply", &json!({"result": old2})).is_err());
    let result = downloaded(&s, account, &["one"]);
    assert_eq!(apply(&mut s, result)["new"], 1);
}

#[test]
fn pop3_messages_are_local_and_sent_copies_are_kept_here() {
    let (mut s, account) = session();
    s.run("mail.new", &json!({"account": account, "to": "other@example.org", "subject": "Sent locally"})).unwrap();
    let sent = s.run("compose.send", &json!({})).unwrap()["id"].as_u64().unwrap();
    assert_eq!(cmd::account::sync_request(&s, account).unwrap().outbox.len(), 1);
    apply(&mut s, SyncResult { account, sent: vec![sent], ..Default::default() });
    let m = s.mailbox.message(sent).unwrap();
    assert_eq!(Some(m.folder), s.mailbox.folder_of_kind(account, FolderKind::Sent));
    assert_eq!(m.uid, 0);
    assert!(m.synced.is_none());
}

#[test]
fn pop3_result_aggregation_and_replayed_pieces_are_idempotent() {
    let (mut s, account) = session();
    let mut first = downloaded(&s, account, &["one"]);
    let second = downloaded(&s, account, &["two"]);
    first.absorb(second);
    assert_eq!(first.new_count(), 2);
    assert!(first.has_news());
    assert_eq!(apply(&mut s, first.clone())["new"], 2);
    assert_eq!(apply(&mut s, first)["new"], 0);
}

#[test]
fn pop3_does_not_accept_oauth_or_a_missing_incoming_server() {
    let (mut s, _) = session();
    for fields in [
        json!({"email": "other@example.org", "kind": "pop3"}),
        json!({"email": "other@example.org", "kind": "pop3", "incoming": {"host": "pop.example.org"}, "auth": "oauth2"}),
    ] {
        assert!(s.run("account.add", &fields).is_err());
    }
}

#[test]
fn pop3_protocol_changes_require_a_new_account() {
    let (mut s, account) = session();
    assert!(s.run("account.edit", &json!({"id": account, "kind": "imap"})).is_err());
    assert_eq!(s.mailbox.account(account).unwrap().kind, AccountKind::Pop3);
    let imap = s.run("account.add", &json!({"email": "imap@example.org", "incoming": {"host": "imap.example.org"}})).unwrap()["id"].as_u64().unwrap();
    assert!(s.run("account.edit", &json!({"id": imap, "kind": "pop3"})).is_err());
    assert_eq!(s.mailbox.account(imap).unwrap().kind, AccountKind::Imap);
}

#[test]
fn pop3_history_and_messages_survive_incremental_pst_save_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pop3-mailbox.pst");
    let (mut s, account) = session();
    let first = downloaded(&s, account, &["pst-one"]);
    apply(&mut s, first);
    s.run("file.save", &json!({"path": path})).unwrap();
    let later = downloaded(&s, account, &["pst-one", "pst-two"]);
    assert_eq!(apply(&mut s, later)["new"], 1);
    s.run("file.save", &json!({})).unwrap();
    s.run("file.new", &json!({})).unwrap();
    s.run("file.open", &json!({"path": path})).unwrap();
    assert_eq!(s.mailbox.account(account).unwrap().kind, AccountKind::Pop3);
    assert_eq!(s.mailbox.account(account).unwrap().pop3.as_ref().unwrap().seen.len(), 2);
    let replay = downloaded(&s, account, &["pst-one", "pst-two"]);
    assert_eq!(apply(&mut s, replay)["new"], 0);
    assert_eq!(s.mailbox.messages.values().filter(|m| m.account == account).count(), 2);
}

#[test]
fn pop3_related_mail_groups_after_incremental_pst_reopen_without_merging_unrelated_mail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("conversations.pst");
    let (mut s, account) = session();
    let mut result = downloaded(&s, account, &["original", "reply", "unrelated"]);
    let pop = result.pop3.as_mut().unwrap();
    for (n, entry) in pop.new.iter_mut().enumerate() {
        let m = &mut entry.message;
        m.subject = if n == 1 { "Re: Project update" } else { "Project update" }.into();
        m.message_id = format!("message-{n}@example.org");
        m.date = 1_000 + n as i64;
        m.received = m.date;
        if n == 1 {
            m.in_reply_to = "message-0@example.org".into();
            m.references = vec![m.in_reply_to.clone()];
        }
    }
    apply(&mut s, result);
    s.run("folder.select", &json!({"kind": "inbox", "account": account})).unwrap();
    s.run("view.conversations", &json!({"value": true})).unwrap();
    let original = s.mailbox.messages.values().find(|m| m.message_id == "message-0@example.org").unwrap().id;
    let reply = s.mailbox.messages.values().find(|m| m.message_id == "message-1@example.org").unwrap().id;
    let unrelated = s.mailbox.messages.values().find(|m| m.message_id == "message-2@example.org").unwrap().id;
    assert_eq!(s.rows().len(), 2);
    let sent = s.mailbox.folder_of_kind(account, FolderKind::Sent).unwrap();
    s.mailbox
        .add_message(Message {
            account,
            folder: sent,
            subject: "Re: Project update".into(),
            message_id: "answer@example.org".into(),
            in_reply_to: "message-1@example.org".into(),
            references: vec!["message-0@example.org".into(), "message-1@example.org".into()],
            date: 2_000,
            received: 2_000,
            ..Default::default()
        })
        .unwrap();
    s.run("file.save", &json!({"path": path})).unwrap();
    s.run("mail.markRead", &json!({"id": original, "value": true})).unwrap();
    s.run("file.save", &json!({})).unwrap();
    s.run("file.new", &json!({})).unwrap();
    s.run("file.open", &json!({"path": path})).unwrap();
    s.run("folder.select", &json!({"kind": "inbox", "account": account})).unwrap();
    s.run("view.conversations", &json!({"value": true})).unwrap();
    let rows = s.rows();
    assert_eq!(rows.len(), 2);
    let group = rows.iter().find(|r| r.members.contains(&original)).unwrap();
    assert!(group.members.contains(&reply) && !group.members.contains(&unrelated));
    assert_eq!(group.others.len(), 1, "the sent reply is still part of the conversation");
    s.run("mail.expandConversation", &json!({"id": group.id})).unwrap();
    assert_eq!(s.rows().iter().filter(|r| r.under == Some(group.id)).count(), 3);
    s.run("view.conversations", &json!({"value": false})).unwrap();
    assert_eq!(s.rows().len(), 3);
    let replay = downloaded(&s, account, &["original", "reply", "unrelated"]);
    assert_eq!(apply(&mut s, replay)["new"], 0, "grouping preserves the POP3 download history");
    assert!(cmd::account::sync_request(&s, account).unwrap().ops.is_empty());
}
