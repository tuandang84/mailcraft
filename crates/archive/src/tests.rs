// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
#[test]
fn round_trip_and_damage() -> Result<()> {
    let d = tempfile::tempdir()?;
    let p = d.path().join("Archive.sqlite");
    let f = d.path().join("INBOX");
    let eml = b"X-Mozilla-Status: 0001\r\nFrom: Test <test@example.org>\r\nSubject: Test\r\n\r\nFrom here\r\n>From quoted\r\n";
    std::fs::write(&f, [b"From - time\r\n".as_slice(), eml].concat().repeat(2))?;
    import(&p, std::slice::from_ref(&f))?;
    assert!(import(&p, std::slice::from_ref(&f)).is_err());
    let mut s = Store::open(&p, true)?;
    let rows = s.list()?;
    assert_eq!(rows.len(), 2);
    let export = d.path().join("restored.mbox");
    assert_eq!(s.restore_mbox("INBOX", &export)?, 2);
    assert_eq!(std::fs::read(&export)?, std::fs::read(&f)?);
    assert!(s.restore_mbox("INBOX", &export).is_err());
    assert_eq!(rows[0].subject, "Test");
    assert!(s.eml(1)?.ends_with(b"From here\r\nFrom quoted\r\n"));
    let id = s.copy_eml(eml)?;
    assert_eq!(s.copy_eml(eml)?, id);
    assert_eq!(s.eml(id)?, eml);
    s.0.execute("UPDATE frames SET data=x'01' WHERE id=1", [])?;
    assert!(s.eml(1).is_err());
    Ok(())
}
