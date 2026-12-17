// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use mailcraft_pst::{
    Pst,
    writer::{Value, update::Update},
};

fn fixture(path: &Path) {
    let mb = crate::sample::mailbox(1_795_900_000, 420);
    let file = File::create(path).unwrap();
    crate::pst_store::write(file, &mb, |id| Ok(mb.messages.get(&id).unwrap().clone())).unwrap();
}
fn plan(tx: &mut Transaction) -> Commit {
    let mut update = Update::open(&mut tx.file).unwrap();
    update.patch_properties(0x21, 0, &[Value::text(0x3001, "Committed name")], &[]).unwrap();
    update.prepare().unwrap()
}
fn abandon(mut tx: Transaction) {
    tx.completed = true;
    tx.journal = None;
}

#[test]
fn every_interrupted_infrastructure_write_rolls_back_and_reopens() {
    for cut in 0..8 {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("interrupted.pst");
        fixture(&path);
        let before = std::fs::read(&path).unwrap();
        let mut tx = Transaction::begin(&path).unwrap();
        let c = plan(&mut tx);
        tx.file.sync_all().unwrap();
        tx.journal(&c).unwrap();
        for p in c.pages.iter().take(cut) {
            write_at(&mut tx.file, p.offset, &p.after).unwrap();
        }
        if cut == 7 {
            write_at(&mut tx.file, 0, &vec![0; 300]).unwrap();
        }
        tx.file.sync_all().unwrap();
        abandon(tx);
        assert!(recover(&path).unwrap());
        let after = std::fs::read(&path).unwrap();
        assert_eq!(&after[..564], &before[..564]);
        assert_eq!(after.len(), before.len());
        let p = Pst::open(File::open(&path).unwrap()).unwrap();
        assert_eq!(p.sizes().0, before.len() as u64);
        assert_eq!(crate::io::open_path(&path).unwrap().messages.len(), 25);
        assert!(!journal_path(&path).exists());
    }
}

#[test]
fn interrupted_history_release_preserves_retained_content() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.pst");
    fixture(&path);
    let mut tx = Transaction::begin(&path).unwrap();
    let mut update = Update::open(&mut tx.file).unwrap();
    let roots = update.content_roots(0x21).unwrap();
    update.patch_properties(0x21, 0, &[Value::text(0x3001, "Changed store")], &[]).unwrap();
    let change = update.prepare().unwrap();
    tx.commit(change).unwrap();
    let before = std::fs::read(&path).unwrap();
    let mut tx = Transaction::begin(&path).unwrap();
    let mut update = Update::open(&mut tx.file).unwrap();
    assert!(update.release_history().unwrap().0 > 0);
    let c = update.prepare().unwrap();
    tx.journal(&c).unwrap();
    for p in &c.pages {
        write_at(&mut tx.file, p.offset, &p.after).unwrap();
    }
    tx.file.sync_all().unwrap();
    abandon(tx);
    assert!(recover(&path).unwrap());
    assert_eq!(&std::fs::read(&path).unwrap()[..564], &before[..564]);
    assert!(Pst::retained_property(File::open(&path).unwrap(), roots, None, 0x3001, 4096).is_ok());
}

#[test]
fn shrink_recovers_on_both_sides_of_the_durable_marker() {
    for committed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shrink.pst");
        let mut mb = crate::sample::mailbox(1_795_900_000, 420);
        let id = *mb.messages.keys().next().unwrap();
        std::sync::Arc::make_mut(mb.messages.get_mut(&id).unwrap()).attachments.push(mailcraft_model::Attachment::new(
            "old.bin",
            "application/octet-stream",
            vec![73; 2_000_000],
        ));
        crate::store::save(&path, &mb).unwrap();
        mb.messages.remove(&id);
        crate::store::save(&path, &mb).unwrap();
        let mut tx = Transaction::begin(&path).unwrap();
        let mut update = Update::open(&mut tx.file).unwrap();
        update.release_history().unwrap();
        let release = update.prepare().unwrap();
        tx.commit(release).unwrap();
        let mut tx = Transaction::begin(&path).unwrap();
        let c = Update::open(&mut tx.file).unwrap().pack().unwrap().unwrap();
        let header = tx.journal(&c).unwrap();
        for p in &c.pages {
            write_at(&mut tx.file, p.offset, &p.after).unwrap();
        }
        tx.file.sync_all().unwrap();
        if committed {
            let j = tx.journal.as_mut().unwrap();
            j.write_all(b"COMMIT02").unwrap();
            j.write_all(&hash(&header)).unwrap();
            j.sync_all().unwrap();
        }
        abandon(tx);
        assert!(recover(&path).unwrap());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), if committed { c.new_len } else { c.old_len });
        let mut actual = crate::store::open(&path).unwrap().mailbox;
        crate::store::load_all(&path, &mut actual).unwrap();
        assert_eq!(actual.messages.len(), mb.messages.len());
    }
}

#[test]
fn durable_commit_marker_recovers_new_state_and_cleanup_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("committed.pst");
    fixture(&path);
    let mut tx = Transaction::begin(&path).unwrap();
    let c = plan(&mut tx);
    let new_header = tx.journal(&c).unwrap();
    for p in &c.pages {
        write_at(&mut tx.file, p.offset, &p.after).unwrap();
    }
    tx.file.set_len(c.new_len).unwrap();
    tx.file.sync_all().unwrap();
    let mut marker = b"COMMIT02".to_vec();
    marker.extend_from_slice(&hash(&new_header));
    tx.journal.as_mut().unwrap().write_all(&marker).unwrap();
    tx.journal.as_ref().unwrap().sync_all().unwrap();
    abandon(tx);
    assert!(recover(&path).unwrap());
    assert!(!recover(&path).unwrap());
    let pst = Pst::open(File::open(&path).unwrap()).unwrap();
    assert_eq!(pst.store().unwrap().display_name.as_deref(), Some("Committed name"));
}

#[test]
fn failed_update_and_truncated_journal_leave_old_mail_readable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cancelled.pst");
    fixture(&path);
    let old_len = std::fs::metadata(&path).unwrap().len();
    let mut tx = Transaction::begin(&path).unwrap();
    let _c = plan(&mut tx);
    tx.journal.as_mut().unwrap().write_all(&5000u64.to_le_bytes()).unwrap();
    tx.journal.as_mut().unwrap().write_all(b"incomplete frame").unwrap();
    abandon(tx);
    assert!(recover(&path).unwrap());
    assert_eq!(std::fs::metadata(&path).unwrap().len(), old_len);
    assert_eq!(crate::io::open_path(&path).unwrap().messages.len(), 25);
    {
        let mut tx = Transaction::begin(&path).unwrap();
        let _c = plan(&mut tx);
    }
    assert!(!journal_path(&path).exists());
    assert!(crate::io::open_path(&path).is_ok());
}

#[test]
fn damaged_journal_is_reported_without_modifying_either_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("damaged.pst");
    fixture(&path);
    let before = std::fs::read(&path).unwrap();
    std::fs::write(journal_path(&path), b"corrupt journal").unwrap();
    assert!(recover(&path).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(std::fs::read(journal_path(&path)).unwrap(), b"corrupt journal");
}

#[test]
fn transaction_io_counts_borrowed_reader_and_journal_separately() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("counted.pst");
    fixture(&path);
    let mut tx = Transaction::begin(&path).unwrap();
    let mut update = Update::open(&mut tx.file).unwrap();
    let mut borrowed = vec![0; 4096];
    update.reader().seek(SeekFrom::Start(0)).unwrap();
    update.reader().read_exact(&mut borrowed).unwrap();
    update.patch_properties(0x21, 0, &[Value::text(0x3001, "Measured name")], &[]).unwrap();
    let c = update.prepare().unwrap();
    assert!(tx.file.read >= c.bytes_read + borrowed.len() as u64);
    let expected_read = tx.file.read + 564;
    let expected_written = tx.file.written + 1128 + c.pages.iter().filter(|p| p.offset != 0).map(|p| p.after.len() as u64).sum::<u64>();
    let expected_journal = tx.journal.as_ref().unwrap().written
        + 8
        + 564
        + 8
        + 32
        + 40
        + c.pages.iter().filter(|p| p.offset != 0 && p.offset < c.old_len).map(|p| 16 + p.before.len() as u64).sum::<u64>();
    let stats = tx.commit(c).unwrap();
    assert_eq!(stats.read, expected_read);
    assert_eq!(stats.written, expected_written);
    assert_eq!(stats.journal_read, 0);
    assert_eq!(stats.journal_written, expected_journal);
}

#[test]
fn a_busy_pst_read_is_retried_without_marking_the_body_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("busy.pst");
    fixture(&path);
    let mut session = crate::Session::new(crate::store::open(&path).unwrap().mailbox);
    session.path = Some(path.clone());
    let id = *session.mailbox.messages.iter().find(|(_, m)| m.body_is_kept()).unwrap().0;
    crate::store::clear_cache();
    let tx = Transaction::begin(&path).unwrap();
    assert!(session.load_where(id, |_| false).unwrap_err().to_string().contains(super::super::BUSY_CONTENT));
    assert!(!session.mailbox.messages.get(&id).unwrap().kept.as_ref().unwrap().failed);
    drop(tx);
    assert!(session.load_where(id, |_| false).unwrap());
    assert!(!session.mailbox.messages.get(&id).unwrap().body.text.is_empty());
}
