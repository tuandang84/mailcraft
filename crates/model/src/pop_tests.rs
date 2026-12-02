// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::pop::looks_like_pop;

#[test]
fn retention_uses_download_time_and_waits_fourteen_full_days() {
    use crate::pop::{Pop3State, RETENTION_SECONDS};
    let mut state = Pop3State::default();
    for (id, at) in [("due", 100), ("young", 101), ("future", i64::MAX), ("zero", 0), ("unseen", 1)] {
        state.downloaded_at.insert(id.into(), at);
        if id != "unseen" {
            state.seen.insert(id.into());
        }
    }
    assert_eq!(state.due(100 + RETENTION_SECONDS), std::collections::BTreeSet::from(["due".into()]));
    assert!(state.due(i64::MIN).is_empty());
    let loaded: Pop3State = serde_json::from_str(r#"{"seen":["old"]}"#).unwrap();
    assert!(loaded.due(i64::MAX).is_empty(), "an old receipt without a date never expires immediately");
}

#[test]
fn pop_servers_are_recognised() {
    assert!(looks_like_pop("pop.example.org", 995));
    assert!(looks_like_pop("POP3.example.org", 0));
    assert!(looks_like_pop("pop3s.example.org", 993));
    assert!(looks_like_pop("mail.example.org", 110));
    assert!(looks_like_pop("mail.example.org", 995));
    assert!(looks_like_pop(" Pop.example.org ", 0));
}

#[test]
fn imap_servers_are_not() {
    assert!(!looks_like_pop("imap.example.org", 993));
    assert!(!looks_like_pop("popcorn.example.org", 993));
    assert!(!looks_like_pop("mail.example.org", 143));
    assert!(!looks_like_pop("mail.pop.example.org", 993));
    assert!(!looks_like_pop("", 0));
}

#[test]
fn hostile_input_never_panics() {
    let huge = "pop".repeat(100_000);
    assert!(!looks_like_pop(&huge, 993));
    assert!(!looks_like_pop(&format!("pop{}", ".a".repeat(200)), 993));
    for host in ["", ".", "..", "ｐｏｐ.example", "pöp.example", "\u{0}", "pop\u{202e}.example", "💥💥"] {
        let _ = looks_like_pop(host, 0);
        let _ = looks_like_pop(host, u16::MAX);
    }
}
