// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{Session, io, store};
use mailcraft_model::{Attachment, Original};
use mailcraft_pst::{MessageRef, Pst};
use serde_json::json;
use std::sync::Arc;

fn sample() -> mailcraft_model::Mailbox {
    crate::sample::mailbox(1_795_900_000, 420)
}

#[test]
fn pst_is_self_contained_and_roundtrips_every_mailcraft_field() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hộp thư.pst");
    let mut mb = sample();
    let id = *mb.messages.keys().next().unwrap();
    let m = Arc::make_mut(mb.messages.get_mut(&id).unwrap());
    m.subject = "Thư tiếng Việt 📧".into();
    m.body.html = Some("<p>Tiếng Việt <b>đính kèm</b> 📧</p>".into());
    m.categories = vec!["Quan trọng".into()];
    m.pinned = true;
    let bytes: Vec<u8> = (0..2_000_000).map(|n| (n % 251) as u8).collect();
    m.attachments.push(Attachment::new("tài liệu.bin", "application/octet-stream", bytes.clone()));
    m.original = Original::new(b"From: sender@example.org\r\nSubject: signed original\r\n\r\nPreserve exactly\r\n".to_vec());
    mb.repair();
    store::save(&path, &mb).unwrap();
    assert_eq!(&std::fs::read(&path).unwrap()[..4], b"!BDN");
    assert!(!store::blob_dir(&path).exists());
    let mut reloaded = store::open(&path).unwrap().mailbox;
    assert!(reloaded.messages.values().any(|m| !m.is_loaded()));
    store::load_all(&path, &mut reloaded).unwrap();
    assert_eq!(serde_json::to_value(&mb).unwrap(), serde_json::to_value(&reloaded).unwrap());
    // Inspect standard PST objects through the ordinary importer-facing reader, without the
    // MailCraft store adapter, to prove this is also an ordinary mail-bearing PST.
    let mut pst = Pst::open(std::fs::File::open(&path).unwrap()).unwrap();
    let tree = pst.walk_folders().unwrap();
    assert!(tree.left_out.is_empty(), "{:?}", tree.left_out);
    let mut found = false;
    let mut total = 0;
    for folder in tree.folders.iter().filter(|f| f.in_ipm_subtree) {
        let list = pst.items(folder.folder.id).unwrap();
        assert!(list.left_out.is_empty());
        total += list.items.len();
        for item in list.items {
            let native = pst.message(&MessageRef::item(item.id)).unwrap();
            assert!(native.left_out.is_empty(), "{:?}", native.left_out);
            if native.properties.text(0x0037).as_deref() == Some("Thư tiếng Việt 📧") {
                let attachment = native.attachments.last().unwrap();
                assert_eq!(attachment.file_name.as_deref(), Some("tài liệu.bin"));
                assert_eq!(pst.attachment_bytes(&attachment.id).unwrap(), bytes);
                found = true;
            }
        }
    }
    assert!(found);
    assert_eq!(total, mb.messages.len());
}

#[test]
fn notes_pst_incremental_update_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.pst");
    let mut s = Session::new(sample());
    s.run("file.save", &json!({"path":path})).unwrap();
    let id = s.run("notes.new", &json!({"body":"First"})).unwrap()["id"].as_u64().unwrap();
    s.run("file.save", &json!({})).unwrap();
    s.run("notes.edit", &json!({"id":id,"body":"Ghi chú mới","color":"blue"})).unwrap();
    s.run("file.save", &json!({})).unwrap();
    let back = io::open_path(&path).unwrap();
    assert_eq!(back.notes[&id].text, "Ghi chú mới");
    assert_eq!(back.notes[&id].color, "blue");
    drop(back);
    s.run("notes.delete", &json!({"id":id})).unwrap();
    s.run("file.save", &json!({})).unwrap();
    assert!(!io::open_path(&path).unwrap().notes.contains_key(&id));
}

#[test]
fn pst_save_open_edit_resave_and_backup_commands() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mailbox.pst");
    let copy = dir.path().join("backup.pst");
    let mut s = Session::new(sample());
    let count = s.mailbox.messages.len();
    s.run("file.save", &json!({"path":path})).unwrap();
    s.run("file.saveAs", &json!({"path":copy})).unwrap();
    assert_eq!(&std::fs::read(&copy).unwrap()[..4], b"!BDN");
    s.run("file.new", &json!({})).unwrap();
    s.run("file.open", &json!({"path":path})).unwrap();
    assert_eq!(s.mailbox.messages.len(), count);
    let id = *s.mailbox.messages.keys().next().unwrap();
    let m = Arc::make_mut(s.mailbox.messages.get_mut(&id).unwrap());
    m.read = !m.read;
    m.subject = "Changed and saved".into();
    s.run("file.save", &json!({})).unwrap();
    let mut expected = s.mailbox.clone();
    store::load_all(&path, &mut expected).unwrap();
    let mut mb = io::open_path(&path).unwrap();
    store::load_all(&path, &mut mb).unwrap();
    assert_eq!(mb.messages.get(&id).unwrap().as_ref(), expected.messages.get(&id).unwrap().as_ref());
    assert_eq!(io::open_path(&copy).unwrap().messages.len(), count);
}

#[test]
fn pst_refuses_external_changes_and_preserves_previous_file_after_write_failure() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mailbox.pst");
    let mb = sample();
    store::save(&path, &mb).unwrap();
    let before = std::fs::read(&path).unwrap();
    let result = store::save_single_with(&path, &mb, |_| Err("synthetic missing attachment".into()));
    assert!(result.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"external edit").unwrap();
    let changed = std::fs::read(&path).unwrap();
    assert!(store::save(&path, &mb).unwrap_err().contains("changed outside"));
    assert_eq!(std::fs::read(&path).unwrap(), changed);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn pst_never_overwrites_an_unopened_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("foreign.pst");
    let bytes = b"original foreign data";
    std::fs::write(&path, bytes).unwrap();
    assert!(store::save(&path, &sample()).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(store::open(&path).is_err());
}

#[test]
fn compact_pst_reclaims_deleted_pages_and_preserves_live_parts_and_undo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("compact.pst");
    let mut mb = sample();
    let id = *mb.messages.keys().next().unwrap();
    Arc::make_mut(mb.messages.get_mut(&id).unwrap()).attachments.push(Attachment::new(
        "obsolete.bin",
        "application/octet-stream",
        vec![87; 2_000_000],
    ));
    mb.repair();
    store::save(&path, &mb).unwrap();
    let mut s = Session::new(store::open(&path).unwrap().mailbox);
    s.path = Some(path.clone());
    let original = s.mailbox.messages.get(&id).unwrap().clone();
    let r = original.attachments.last().unwrap().kept.unwrap();
    // A normal delete remains in Deleted Items and therefore survives compacting. A
    // permanent deletion removes the live object but remains available in this session's Undo.
    s.run("mail.deletePermanently", &json!({"id": id})).unwrap();
    s.run("file.save", &json!({})).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let preview = s.run("file.compactPst", &json!({"preview":true})).unwrap();
    assert!(preview["reclaimed"].as_u64().unwrap() > 1_000_000);
    assert_eq!(bytes, std::fs::read(&path).unwrap());
    let report = s.run("file.compactPst", &json!({})).unwrap();
    assert!(report["reclaimed"].as_u64().unwrap() > 1_000_000, "{report}");
    assert!(s.can_undo());
    assert!(!store::open(&path).unwrap().mailbox.messages.contains_key(&id));
    assert_eq!(store::fetch(&path, &r).unwrap().as_slice(), vec![87; 2_000_000]);
    // The deferred parts of every remaining message still load after replacement.
    let mut reloaded = store::open(&path).unwrap().mailbox;
    store::load_all(&path, &mut reloaded).unwrap();
    assert_eq!(reloaded.messages.len(), mb.messages.len() - 1);
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.mailbox.messages.contains_key(&id));
    s.run("file.save", &json!({})).unwrap();
    assert_eq!(store::fetch(&path, &r).unwrap().as_slice(), vec![87; 2_000_000]);
}

#[test]
fn compact_pst_refuses_external_changes_without_modifying_the_database() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("changed.pst");
    let mb = sample();
    store::save(&path, &mb).unwrap();
    std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"external").unwrap();
    let before = std::fs::read(&path).unwrap();
    assert!(store::compact_pst(&path, &mb).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn compact_pst_refuses_a_locked_source_without_modifying_the_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("locked.pst");
    let mb = sample();
    store::save(&path, &mb).unwrap();
    let before = std::fs::read(&path).unwrap();
    let source = std::fs::File::open(&path).unwrap();
    source.try_lock().unwrap();
    assert!(store::compact_pst(&path, &mb).is_err());
    drop(source);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(store::compact_pst(&path, &mb).is_ok());
}

#[test]
fn pst_save_command_keeps_content_deferred_and_streams_to_another_destination() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("commands.pst");
    let destination = dir.path().join("moved.pst");
    let mut mb = sample();
    let id = *mb.messages.keys().next().unwrap();
    Arc::make_mut(mb.messages.get_mut(&id).unwrap()).attachments.push(Attachment::new(
        "commands.bin",
        "application/octet-stream",
        vec![71; 2_000_000],
    ));
    mb.repair();
    store::save(&path, &mb).unwrap();
    let mut s = Session::new(store::open(&path).unwrap().mailbox);
    s.path = Some(path.clone());
    s.run("mail.markRead", &json!({"id":id})).unwrap();
    s.run("file.save", &json!({})).unwrap();
    assert!(s.mailbox.messages.get(&id).unwrap().attachments.last().unwrap().data.is_empty());
    assert!(crate::pst_store::last_io().0 < 1_000_000);
    let before = std::fs::read(&path).unwrap();
    s.run("file.save", &json!({"path":destination})).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(s.path, Some(destination.clone()));
    assert!(s.mailbox.messages.get(&id).unwrap().attachments.last().unwrap().data.is_empty());
    let r = s.mailbox.messages.get(&id).unwrap().attachments.last().unwrap().kept.unwrap();
    assert_eq!(store::fetch(&destination, &r).unwrap().as_slice(), vec![71; 2_000_000]);
    assert_eq!(io::open_path(&destination).unwrap().messages.len(), mb.messages.len());
    let legacy = dir.path().join("exported.mailcraft");
    s.run("file.save", &json!({"path":legacy})).unwrap();
    let reopened = io::open_path(&legacy).unwrap();
    assert_eq!(reopened.messages.get(&id).unwrap().attachments.last().unwrap().data.as_slice(), vec![71; 2_000_000]);
}

#[test]
fn pst_incremental_save_embeds_new_parts_staged_by_imports() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("import-staging.pst");
    let mut mb = sample();
    store::save(&path, &mb).unwrap();
    mb = store::open(&path).unwrap().mailbox;
    let payload = vec![67; 800_000];
    let r = store::stash(&path, &store::Digest::of(&payload), &payload).unwrap();
    let folder = mb.inbox().unwrap();
    let id = mb
        .add_message(mailcraft_model::Message {
            folder,
            subject: "Imported with a staged attachment".into(),
            attachments: vec![Attachment { kept: Some(r), ..Attachment::new("staged.bin", "application/octet-stream", vec![]) }],
            ..Default::default()
        })
        .unwrap();
    mb.repair();
    assert_eq!(store::fetch(&path, &r).unwrap().as_slice(), payload);
    store::save(&path, &mb).unwrap();
    std::fs::rename(store::blob_dir(&path), dir.path().join("staging-no-longer-present")).unwrap();
    store::clear_cache();
    let reopened = io::open_path(&path).unwrap();
    assert_eq!(reopened.messages.get(&id).unwrap().attachments[0].data.as_slice(), payload);
}

#[test]
fn working_pst_file_size_limit_is_32_gib() {
    let limit = 32u64 << 30;
    assert_eq!(mailcraft_pst::writer::MAX_FILE_BYTES, limit);
    for size in [0, (512 << 20) + 1, (4 << 30) + 1, limit - 1, limit] {
        assert!(crate::pst_store::check_file_size(size).is_ok(), "{size}");
    }
    for size in [limit + 1, u64::MAX] {
        assert!(crate::pst_store::check_file_size(size).unwrap_err().contains("32 GiB"));
    }
}

#[test]
fn pst_opens_on_demand_and_mark_read_flag_and_new_mail_write_only_the_change() {
    use mailcraft_model::{FlagStatus, Message};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("incremental.pst");
    let mut mb = sample();
    let id = *mb.messages.keys().next().unwrap();
    let payload: Vec<_> = (0..24_000_000).map(|n| (n % 251) as u8).collect();
    let m = Arc::make_mut(mb.messages.get_mut(&id).unwrap());
    m.body.text = "Nội dung cần đọc. ".repeat(80_000);
    let text = m.body.text.clone();
    m.attachments.push(Attachment::new("large.bin", "application/octet-stream", payload.clone()));
    mb.repair();
    store::save(&path, &mb).unwrap();
    let progress = io::OpenProgress::default();
    let (opened, _) = crate::pst_store::open(&path, &progress).unwrap();
    assert_eq!(opened.messages.len(), mb.messages.len());
    // Use the ordinary open to establish the saver baseline too.
    let mut mb = store::open(&path).unwrap().mailbox;
    assert!(progress.read() < 2_000_000, "opening read {} bytes", progress.read());
    let m = mb.messages.get(&id).unwrap();
    assert!(m.body.text.is_empty() && m.body.html.is_none());
    assert!(m.attachments.last().unwrap().data.is_empty());
    let old = m.clone();
    let old_body = m.kept.as_ref().unwrap().text.unwrap();
    let old_attachment = m.attachments.last().unwrap().kept.unwrap();
    for flag in [FlagStatus::None, FlagStatus::Flagged, FlagStatus::Complete] {
        let m = Arc::make_mut(mb.messages.get_mut(&id).unwrap());
        m.read = !m.read;
        m.flag = flag;
        let expected_read = m.read;
        let saved = store::save(&path, &mb).unwrap();
        let (read, written) = crate::pst_store::last_io();
        assert!(!saved.compacted && !saved.unchanged);
        assert!(written < 256_000, "mark/flag wrote {written} bytes");
        assert!(read < 1_000_000, "mark/flag read {read} bytes");
        assert_eq!(written, saved.bytes);
        let (journal_read, journal_written) = crate::pst_store::last_journal_io();
        assert_eq!(journal_read, 0);
        assert!(journal_written > 612 && journal_written < 256_000, "journal wrote {journal_written} bytes");
        assert!(mb.messages.get(&id).unwrap().body.text.is_empty());
        let reopened = store::open(&path).unwrap().mailbox;
        assert_eq!(reopened.messages.get(&id).unwrap().read, expected_read);
        assert_eq!(reopened.messages.get(&id).unwrap().flag, flag);
        assert_eq!(store::fetch(&path, &old_body).unwrap().as_slice(), text.as_bytes());
        assert!(!path.with_extension("pst.txn").exists());
        // Reopen updates the process's baseline; continue from that mailbox.
        mb = reopened;
    }
    let before = std::fs::metadata(&path).unwrap().len();
    let folder = mb.messages.get(&id).unwrap().folder;
    mb.add_message(Message {
        folder,
        subject: "A newly received message".into(),
        body: mailcraft_model::Body { text: "Only new mail is appended".into(), html: None },
        ..Default::default()
    })
    .unwrap();
    mb.repair();
    let saved = store::save(&path, &mb).unwrap();
    let (read, written) = crate::pst_store::last_io();
    assert!(read < 1_000_000 && written < 512_000, "new mail read {read}, wrote {written}");
    assert!(!saved.compacted);
    assert!(std::fs::metadata(&path).unwrap().len() < before + 1_000_000);
    assert_eq!(store::fetch(&path, &old_attachment).unwrap().as_slice(), payload);
    // An Undo held before the saves retains valid content; clearing the cache exercises disk.
    store::clear_cache();
    assert_eq!(store::fetch(&path, &old_body).unwrap().as_slice(), text.as_bytes());
    assert_eq!(old.attachments.last().unwrap().kept.unwrap(), old_attachment);
    assert!(store::save(&path, &mb).unwrap().unchanged);
    assert_eq!(crate::pst_store::last_io(), (0, 0));
    assert_eq!(crate::pst_store::last_journal_io(), (0, 0));
    assert!(!store::blob_dir(&path).exists());
}

#[test]
fn pst_incremental_move_delete_and_undo_keep_lazy_payloads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("undo.pst");
    let mut mb = sample();
    let id = *mb.messages.keys().next().unwrap();
    let m = Arc::make_mut(mb.messages.get_mut(&id).unwrap());
    m.body.text = "kept across undo".repeat(5000);
    let text = m.body.text.clone();
    m.attachments.push(Attachment::new("undo.bin", "application/octet-stream", vec![93; 1_000_000]));
    mb.repair();
    store::save(&path, &mb).unwrap();
    let mut mb = store::open(&path).unwrap().mailbox;
    let old = mb.messages.get(&id).unwrap().clone();
    let destination = mb.folders.iter().find(|f| f.id != old.folder && f.account == old.account).unwrap().id;
    Arc::make_mut(mb.messages.get_mut(&id).unwrap()).folder = destination;
    store::save(&path, &mb).unwrap();
    assert_eq!(io::open_path(&path).unwrap().messages.get(&id).unwrap().folder, destination);
    mb.messages.remove(&id);
    mb.repair();
    store::save(&path, &mb).unwrap();
    assert!(!io::open_path(&path).unwrap().messages.contains_key(&id));
    // Restore a message still held by Undo, including body/attachment left on disk.
    mb.messages.insert(id, old);
    mb.repair();
    store::save(&path, &mb).unwrap();
    let mut reopened = io::open_path(&path).unwrap();
    store::load_all(&path, &mut reopened).unwrap();
    assert_eq!(reopened.messages.get(&id).unwrap().body.text, text);
    assert_eq!(reopened.messages.get(&id).unwrap().attachments.last().unwrap().data.as_slice(), vec![93; 1_000_000]);
}

#[test]
fn pst_body_edits_keep_attachments_headers_originals_and_old_undo_content() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("body-edit.pst");
    let mut mb = sample();
    let id = *mb.messages.keys().next().unwrap();
    let m = Arc::make_mut(mb.messages.get_mut(&id).unwrap());
    m.body.text = "Original text".repeat(2000);
    m.body.html = Some("<p>Original HTML</p>".into());
    m.hidden_text = "Hidden sender text, never shown".repeat(100);
    m.header_block = mailcraft_model::HeaderBlock::of(&[mailcraft_model::headers::HeaderLine {
        at: 0,
        name: "X-Synthetic".into(),
        value: "Preserve header lines".into(),
    }]);
    m.original = Original::new(b"From: sender@example.org\r\n\r\nOriginal signed bytes\r\n".to_vec());
    m.attachments.push(Attachment::new("kept.bin", "application/octet-stream", vec![57; 20_000_000]));
    let expected = m.clone();
    mb.repair();
    store::save(&path, &mb).unwrap();
    let mut mb = store::open(&path).unwrap().mailbox;
    let old = mb.messages.get(&id).unwrap().clone();
    let old_ref = old.kept.as_ref().unwrap().text.unwrap();
    let m = Arc::make_mut(mb.messages.get_mut(&id).unwrap());
    m.body.text = "Edited text".into();
    m.body.html = None;
    m.hidden_text = String::new();
    store::save(&path, &mb).unwrap();
    let (read, written) = crate::pst_store::last_io();
    assert!(read < 1_000_000 && written < 256_000, "body edit read {read}, wrote {written}");
    store::clear_cache();
    assert_eq!(store::fetch(&path, &old_ref).unwrap().as_slice(), expected.body.text.as_bytes());
    let mut reopened = io::open_path(&path).unwrap();
    let m = reopened.messages.get(&id).unwrap();
    assert_eq!(m.body.text, "Edited text");
    assert!(m.body.html.is_none());
    assert_eq!(m.attachments.last().unwrap(), expected.attachments.last().unwrap());
    assert_eq!(m.header_block, expected.header_block);
    assert_eq!(m.original, expected.original);
    reopened.messages.insert(id, old);
    store::save(&path, &reopened).unwrap();
    let restored = io::open_path(&path).unwrap();
    let m = restored.messages.get(&id).unwrap();
    assert_eq!(m.body, expected.body);
    assert_eq!(m.hidden_text, expected.hidden_text);
}

#[test]
fn pst_an_unavailable_body_notice_is_never_saved_as_replacement_content() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("unavailable.pst");
    let mb = sample();
    let id = *mb.messages.iter().find(|(_, m)| !m.body.text.is_empty()).unwrap().0;
    let expected = mb.messages.get(&id).unwrap().body.clone();
    store::save(&path, &mb).unwrap();
    let mut session = Session::new(store::open(&path).unwrap().mailbox);
    session.path = Some(path.clone());
    let r = session.mailbox.messages.get(&id).unwrap().kept.as_ref().unwrap().text.unwrap();
    session.mark_unavailable(&[r]);
    assert_eq!(session.mailbox.messages.get(&id).unwrap().body.text, store::UNAVAILABLE);
    Arc::make_mut(session.mailbox.messages.get_mut(&id).unwrap()).read = true;
    store::save(&path, &session.mailbox).unwrap();
    assert_eq!(io::open_path(&path).unwrap().messages.get(&id).unwrap().body, expected);
}

#[test]
fn pst_replacing_body_and_recipients_does_not_restore_old_html_or_hidden_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("body-and-recipients.pst");
    let mut mb = sample();
    let id = *mb.messages.keys().next().unwrap();
    let m = Arc::make_mut(mb.messages.get_mut(&id).unwrap());
    m.body.text = "Original plain text".into();
    m.body.html = Some("<p>Original HTML</p>".into());
    m.hidden_text = "Original hidden text".into();
    m.attachments.push(Attachment::new("kept.bin", "application/octet-stream", vec![17; 50_000]));
    let attachments = m.attachments.clone();
    mb.repair();
    store::save(&path, &mb).unwrap();
    let mut mb = store::open(&path).unwrap().mailbox;
    let m = Arc::make_mut(mb.messages.get_mut(&id).unwrap());
    m.body.text = "New plain text".into();
    m.to = vec![mailcraft_model::Address { name: "New recipient".into(), email: "new@example.org".into() }];
    let recipients = m.to.clone();
    store::save(&path, &mb).unwrap();
    let reopened = io::open_path(&path).unwrap();
    let m = reopened.messages.get(&id).unwrap();
    assert_eq!(m.body.text, "New plain text");
    assert!(m.body.html.is_none());
    assert!(m.hidden_text.is_empty());
    assert_eq!(m.to, recipients);
    assert_eq!(m.attachments, attachments);
}

#[test]
#[ignore = "writes a synthetic PST to the explicitly configured validation path"]
fn write_independent_validation_fixture() {
    let path = std::path::PathBuf::from(std::env::var_os("MAILCRAFT_TEST_PST_OUTPUT").expect("set a new fixture path"));
    assert!(!path.exists(), "validation never overwrites an existing file");
    let mut mb = sample();
    let id = *mb.messages.keys().next().unwrap();
    let m = Arc::make_mut(mb.messages.get_mut(&id).unwrap());
    m.subject = "Thư tiếng Việt 📧".into();
    m.body.html = Some("<p>Tiếng Việt <b>HTML</b></p>".into());
    m.attachments.push(Attachment::new("tài liệu.bin", "application/octet-stream", (0..2_000_000).map(|n| (n % 251) as u8).collect()));
    let inbox = mb.inbox().unwrap();
    for i in 0..200 {
        mb.add_message(mailcraft_model::Message { folder: inbox, subject: format!("Synthetic bulk message {i}"), ..Default::default() }).unwrap();
    }
    mb.repair();
    store::save(&path, &mb).unwrap();
    assert_eq!(io::open_path(&path).unwrap().messages.len(), mb.messages.len());
    let snapshot = path.with_extension("snapshot.pst");
    assert!(!snapshot.exists(), "validation never overwrites an existing snapshot");
    std::fs::copy(&path, snapshot).unwrap();
    let mut mb = store::open(&path).unwrap().mailbox;
    let destination =
        mb.folders.iter().find(|f| f.id != mb.messages.get(&id).unwrap().folder && f.account == mb.messages.get(&id).unwrap().account).unwrap().id;
    let m = Arc::make_mut(mb.messages.get_mut(&id).unwrap());
    m.subject = "Thư tiếng Việt 📧 — incremental".into();
    m.read = true;
    m.flag = mailcraft_model::FlagStatus::Flagged;
    m.folder = destination;
    m.body.text = "Nội dung đã cập nhật tăng dần trong PST.".into();
    m.body.html = Some("<p>Tiếng Việt <b>incremental HTML</b></p>".into());
    store::save(&path, &mb).unwrap();
    let first = crate::pst_store::last_io();
    let first_journal = crate::pst_store::last_journal_io();
    let removed = *mb.messages.iter().find(|(_, m)| m.subject == "Synthetic bulk message 199").unwrap().0;
    mb.messages.remove(&removed);
    mb.add_message(mailcraft_model::Message { folder: inbox, subject: "Incrementally added replacement".into(), ..Default::default() }).unwrap();
    mb.repair();
    store::save(&path, &mb).unwrap();
    let second = crate::pst_store::last_io();
    let second_journal = crate::pst_store::last_journal_io();
    assert_eq!(io::open_path(&path).unwrap().messages.len(), 225);
    std::fs::write(path.with_extension("io.json"), serde_json::to_vec_pretty(&json!({
        "measurement": "bytes transferred through file I/O; OS caching is not bypassed",
        "updates": [
            {"operation":"move, subject, read, flag and body edit", "pstRead":first.0,"pstWritten":first.1,"journalRead":first_journal.0,"journalWritten":first_journal.1},
            {"operation":"delete and add", "pstRead":second.0,"pstWritten":second.1,"journalRead":second_journal.0,"journalWritten":second_journal.1}
        ]
    })).unwrap()).unwrap();
}
