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
