// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::Session;
use mailcraft_model::{Attachment, FlagStatus, FolderKind};
use serde_json::json;
use std::sync::Arc;

fn sample() -> mailcraft_model::Mailbox {
    crate::sample::mailbox(1_795_900_000, 0)
}

#[test]
fn saved_searches_are_live_virtual_views_and_removing_them_keeps_the_mail() {
    let mut s = Session::new(sample());
    let id = *s.mailbox.messages.keys().next().unwrap();
    let folder = s.mailbox.message(id).unwrap().folder;
    Arc::make_mut(s.mailbox.messages.get_mut(&id).unwrap()).read = false;
    s.run("searchFolders.save", &json!({"name": "Unread", "query": "is:unread", "folder": folder, "scope": "folder"})).unwrap();
    s.run("searchFolders.open", &json!({"name": "Unread"})).unwrap();
    assert!(s.rows().iter().any(|r| r.members.contains(&id)));
    s.run("mail.markRead", &json!({"id": id})).unwrap();
    s.run("searchFolders.open", &json!({"name": "Unread"})).unwrap();
    assert!(!s.rows().iter().any(|r| r.members.contains(&id)));
    let count = s.mailbox.messages.len();
    s.run("searchFolders.remove", &json!({"name": "Unread"})).unwrap();
    assert_eq!(s.mailbox.messages.len(), count);
}

#[test]
fn quick_steps_are_atomic_one_undo_and_reject_an_outbox_destination() {
    let mut s = Session::new(sample());
    let m = s.mailbox.messages.values().find(|m| !m.read && !m.draft).unwrap().clone();
    let dest = s.mailbox.folder_of_kind(m.account, FolderKind::Archive).unwrap();
    s.run("quickSteps.new", &json!({"name": "File", "markRead": true, "flagged": true, "folder": dest})).unwrap();
    s.run("quickSteps.run", &json!({"name": "File", "id": m.id})).unwrap();
    let changed = s.mailbox.message(m.id).unwrap();
    assert_eq!(changed.folder, dest);
    assert!(changed.read);
    assert_eq!(changed.flag, FlagStatus::Flagged);
    s.run("edit.undo", &json!({})).unwrap();
    let original = s.mailbox.message(m.id).unwrap();
    assert_eq!(original.folder, m.folder);
    assert_eq!(original.read, m.read);
    assert_eq!(original.flag, m.flag);
    let outbox = s.mailbox.folder_of_kind(m.account, FolderKind::Outbox).unwrap();
    assert!(s.run("quickSteps.new", &json!({"name": "Unsafe", "folder": outbox})).is_err());
    assert!(s.run("quickSteps.run", &json!({"name": "File", "id": null})).is_err());
}

#[test]
fn templates_preserve_unicode_and_files_without_delivery_state_or_closing_other_composers() {
    let mut s = Session::new(sample());
    s.run("mail.new", &json!({"to": "team@example.org", "subject": "Báo giá", "body": "Xin chào!"})).unwrap();
    s.compose.as_mut().unwrap().attachments.push(Attachment::new("báo giá.txt", "text/plain", b"synthetic".to_vec()));
    s.compose.as_mut().unwrap().send_at = Some(i64::MAX);
    s.run("templates.save", &json!({"name": "Báo giá"})).unwrap();
    let previous = s.compose.as_ref().unwrap().id;
    s.run("templates.new", &json!({"name": "Báo giá"})).unwrap();
    let c = s.compose.as_ref().unwrap();
    assert_ne!(c.id, previous);
    assert!(s.all_composing().any(|c| c.id == previous));
    assert_eq!(c.subject, "Báo giá");
    assert!(c.body.text().to_plain().contains("Xin chào!"));
    assert_eq!(c.attachments[0].data.as_slice(), b"synthetic");
    assert!(c.send_at.is_none());
    assert!(c.source.is_none());
    assert!(c.draft.is_none());
    assert!(s.mailbox.messages.values().all(|m| !m.sending));
}

#[test]
fn recipient_groups_expand_explicitly_deduplicate_and_can_use_bcc() {
    let mut s = Session::new(sample());
    s.run("contactGroups.save", &json!({"name": "Nhóm", "members": "An <an@example.org>; Binh <binh@example.org>; AN@example.org"})).unwrap();
    assert_eq!(s.mailbox.productivity.groups[0].members.len(), 2);
    s.run("contactGroups.email", &json!({"name": "Nhóm", "field": "bcc"})).unwrap();
    assert!(s.compose.as_ref().unwrap().to.is_empty());
    assert!(s.compose.as_ref().unwrap().bcc.contains("an@example.org"));
    s.run("contactGroups.insert", &json!({"name": "Nhóm", "field": "bcc"})).unwrap();
    assert_eq!(mailcraft_model::Address::parse_list(&s.compose.as_ref().unwrap().bcc).len(), 2);
    assert!(s.run("contactGroups.save", &json!({"name": "bad", "members": "bad\r\nBcc: victim@example.org"})).is_err());
    assert!(s.run("contactGroups.save", &json!({"name": "bad", "members": "not an address"})).is_err());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn productivity_roundtrips_inside_the_working_pst() {
    let mut s = Session::new(sample());
    s.run("searchFolders.save", &json!({"name": "Flagged", "query": "is:flagged"})).unwrap();
    s.run("quickSteps.new", &json!({"name": "Read", "markRead": true})).unwrap();
    s.run("contactGroups.save", &json!({"name": "Team", "members": "a@example.org"})).unwrap();
    s.run("mail.new", &json!({"subject": "Reusable", "body": "Body"})).unwrap();
    s.run("templates.save", &json!({"name": "Reusable"})).unwrap();
    let expected = s.mailbox.productivity.clone();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tools.pst");
    crate::store::save(&path, &s.mailbox).unwrap();
    assert_eq!(crate::store::open(&path).unwrap().mailbox.productivity, expected);
}
