// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

#[test]
fn pop3_setup_selects_protocol_and_preserves_it_when_edited() {
    let mut a = app(false);
    let checked = checks(&mut a, None);
    let mut h = open(a, json!({"email": "ada@example.org"}));
    connect_manually(&mut h);
    click(&mut h, "Other (IMAP / POP3)");
    assert!(says(&h, "Incoming mail (IMAP)"));
    h.get_by_label("POP3").click();
    h.run_steps(4);
    let w = wizard(&h).unwrap();
    assert!(w.pop3);
    assert_eq!((w.incoming.host.as_str(), w.incoming.port.as_str()), ("pop.example.org", "995"));
    assert!(says(&h, "Incoming mail (POP3)") && says(&h, "POP3 leaves mail on the server"));
    type_password(&mut h);
    click(&mut h, "Connect");
    let checked = checked.lock().unwrap();
    assert_eq!(checked.len(), 1);
    assert_eq!(checked[0].0.kind, AccountKind::Pop3);
    assert!(checked[0].0.oauth.is_none());
    let w = AccountSetup::edit(&checked[0].0);
    assert!(w.pop3);
    assert_eq!(w.account().unwrap().kind, AccountKind::Pop3);
}
