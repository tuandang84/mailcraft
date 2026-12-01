// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

use crate::ProtoError;
use crate::pop3::Pop3;
use crate::script::Script;
use proptest::prelude::*;

#[test]
fn pop3_downloads_unstuffed_messages_and_never_deletes() {
    let mut p = Pop3::connect(Script::new(concat!(
        "+OK ready\r\n+OK user\r\n+OK pass\r\n",
        "+OK ids\r\n2 unique-b\r\n1 unique-a\r\n.\r\n",
        "+OK sizes\r\n1 27\r\n2 30\r\n.\r\n",
        "+OK message\r\nSubject: Test\r\n\r\n..hello\r\n...\r\n.\r\n+OK bye\r\n"
    )))
    .unwrap();
    p.login("ada@example.org", "synthetic-pass").unwrap();
    assert_eq!(p.uidl().unwrap().get(&2).unwrap(), "unique-b");
    assert_eq!(p.list().unwrap().get(&1), Some(&27));
    assert_eq!(p.retr(1, 1_000).unwrap(), b"Subject: Test\r\n\r\n.hello\r\n..\r\n");
    let sent = p.get_mut().sent();
    assert_eq!(sent, "USER ada@example.org\r\nPASS synthetic-pass\r\nUIDL\r\nLIST\r\nRETR 1\r\n");
    assert!(!format!("{p:?}").contains("synthetic-pass"));
    p.quit().unwrap();
}

#[test]
fn pop3_refuses_injection_and_hides_reflected_credentials() {
    for user in ["a\r\nQUIT", "a\0", "a b", ""] {
        let mut p = Pop3::connect(Script::new("+OK\r\n")).unwrap();
        assert!(p.login(user, "password").is_err());
        assert!(p.get_mut().sent().is_empty());
    }
    for password in ["x\nDELE 1", "x\r", "x\0", ""] {
        let mut p = Pop3::connect(Script::new("+OK\r\n")).unwrap();
        assert!(p.login("ada", password).is_err());
        assert!(p.get_mut().sent().is_empty());
    }
    let mut p = Pop3::connect(Script::new("+OK\r\n+OK\r\n-ERR synthetic-pass ada@example.org\r\n")).unwrap();
    let error = p.login("ada@example.org", "synthetic-pass").unwrap_err();
    assert!(matches!(error, ProtoError::Auth(_)));
    assert!(!error.to_string().contains("synthetic-pass"));
    assert!(!error.to_string().contains("ada@example.org"));
}

#[test]
fn pop3_rejects_invalid_duplicate_and_oversized_listings() {
    for rows in ["0 zero", "1 a\r\n1 b", "4294967296 a", "1 a b", "1", "1 é", "-1 a"] {
        let mut p = Pop3::connect(Script::new(format!("+OK\r\n+OK\r\n+OK\r\n+OK\r\n{rows}\r\n.\r\n"))).unwrap();
        p.login("ada", "password").unwrap();
        assert!(p.uidl().is_err(), "{rows}");
    }
    for status in ["+OKnot-a-status\r\n", "nonsense\r\n", "-ERR refused\r\n"] {
        assert!(Pop3::connect(Script::new(status)).is_err());
    }
    let mut p = Pop3::connect(Script::new("+OK\r\n+OK\r\n+OK\r\n+OK\r\n12345\r\n.\r\n")).unwrap();
    p.login("ada", "password").unwrap();
    assert!(p.retr(1, 6).is_err());
    let mut p = Pop3::connect(Script::new("+OK\r\n+OK\r\n+OK\r\n+OK\r\ntruncated\r\n")).unwrap();
    p.login("ada", "password").unwrap();
    assert!(p.retr(1, 1_000).is_err());
}

#[test]
fn pop3_stls_refusal_or_read_ahead_never_sends_credentials() {
    let p = Pop3::connect(Script::new("+OK\r\n-ERR no TLS\r\n")).unwrap();
    assert!(p.stls().is_err());
    let p = Pop3::connect(Script::whole("+OK\r\n+OK\r\n+OK injected\r\n")).unwrap();
    assert!(p.stls().is_err());
    let p = Pop3::connect(Script::new("+OK\r\n+OK\r\n")).unwrap();
    let stream = p.stls().unwrap();
    assert_eq!(stream.sent(), "STLS\r\n");
}

proptest! {
    #[test]
    fn pop3_hostile_responses_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..8_192)) {
        let mut input = b"+OK\r\n+OK\r\n+OK\r\n+OK\r\n".to_vec();
        input.extend_from_slice(&bytes);
        let mut p = Pop3::connect(Script::new(&input)).unwrap();
        p.login("ada", "password").unwrap();
        let _ = p.uidl();
        let mut p = Pop3::connect(Script::new(&input)).unwrap();
        p.login("ada", "password").unwrap();
        let _ = p.list();
        let mut p = Pop3::connect(Script::new(&input)).unwrap();
        p.login("ada", "password").unwrap();
        let _ = p.retr(1, 4_096);
        let _ = Pop3::connect(Script::new(bytes));
    }
}
