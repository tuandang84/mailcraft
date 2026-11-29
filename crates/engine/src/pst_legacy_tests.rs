// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

#[test]
fn outlook_copied_message_properties_match_native_objects() {
    let mb = crate::sample::mailbox(1_795_900_000, 420);
    let (_, folders) = projection(&mb, None).unwrap();
    let mut bytes = std::io::Cursor::new(Vec::new());
    write(&mut bytes, &mb, |id| Ok(mb.messages.get(&id).unwrap().clone())).unwrap();
    let mut pst = Pst::open(std::io::Cursor::new(bytes.into_inner())).unwrap();
    for f in folders.values() {
        for (mid, values) in &f.rows {
            for id in [0x0017, 0x001A, 0x0037, 0x0039, 0x0042, 0x0E06, 0x0E07, 0x0E17, 0x3008] {
                let value = values.iter().find(|v| v.tag >> 16 == id).unwrap();
                let actual = pst.read_property(&MessageRef::item(Nid(*mid)), id as u16, MAX_PART).unwrap().unwrap();
                let expected = match value.tag as u16 {
                    3 => PropValue::Int32(i32::from_le_bytes(value.bytes.as_slice().try_into().unwrap())),
                    31 => PropValue::String(
                        String::from_utf16(&value.bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect::<Vec<_>>()).unwrap(),
                    ),
                    64 => PropValue::Time(u64::from_le_bytes(value.bytes.as_slice().try_into().unwrap())),
                    ty => panic!("unexpected test type {ty}"),
                };
                assert_eq!(actual, expected, "node {mid:X}, property {id:X}");
            }
        }
        if f.nid & 31 != 3 {
            for item in pst.items(Nid(f.nid)).unwrap().items {
                for p in item.properties.iter().filter(|p| ![0x67F2, 0x67F3].contains(&p.id)) {
                    assert_eq!(
                        pst.read_property(&MessageRef::item(item.id), p.id, MAX_PART).unwrap(),
                        Some(p.value.clone()),
                        "copied tag {:X}",
                        p.tag()
                    );
                }
            }
        }
    }
}

#[test]
fn outlook_password_property_is_declared_and_added_to_older_previews_incrementally() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("outlook-password.pst");
    let mut mb = crate::sample::mailbox(1_795_900_000, 420);
    let id = *mb.messages.keys().next().unwrap();
    Arc::make_mut(mb.messages.get_mut(&id).unwrap()).attachments.push(mailcraft_model::Attachment::new(
        "retained.bin",
        "application/octet-stream",
        vec![79; 2_000_000],
    ));
    mb.repair();
    crate::store::save(&path, &mb).unwrap();
    let property = || Pst::open(std::fs::File::open(&path).unwrap()).unwrap().store().unwrap().properties.int(0x67FF);
    assert_eq!(property(), Some(0));
    let mut tx = transaction::Transaction::begin(&path).unwrap();
    let mut update = writer::update::Update::open(&mut tx.file).unwrap();
    update.patch_properties(0x21, 0, &[], &[0x67FF]).unwrap();
    let plan = update.prepare().unwrap();
    tx.commit(plan).unwrap();
    assert_eq!(property(), None);
    let opened = crate::store::open(&path).unwrap().mailbox;
    assert!(!opened.messages.get(&id).unwrap().is_loaded());
    let reference = opened.messages.get(&id).unwrap().attachments.last().unwrap().kept.unwrap();
    let saved = crate::store::save(&path, &opened).unwrap();
    assert!(!saved.unchanged && !saved.compacted);
    assert!(last_io().1 < 1_000_000);
    assert_eq!(property(), Some(0));
    assert_eq!(crate::store::fetch(&path, &reference).unwrap().as_slice(), vec![79; 2_000_000]);
    assert!(crate::store::save(&path, &opened).unwrap().unchanged);
}

#[test]
fn outlook_native_schema_upgrade_keeps_large_content_deferred() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("native-schema.pst");
    let mut mb = crate::sample::mailbox(1_795_900_000, 420);
    let id = *mb.messages.keys().next().unwrap();
    Arc::make_mut(mb.messages.get_mut(&id).unwrap()).attachments.push(mailcraft_model::Attachment::new(
        "large.bin",
        "application/octet-stream",
        vec![91; 4_000_000],
    ));
    mb.repair();
    crate::store::save(&path, &mb).unwrap();
    let (mut manifest, _) = projection(&mb, None).unwrap();
    manifest.native_schema = 0;
    let mid = manifest.messages.iter().find(|(i, _)| *i == id).unwrap().1;
    let mut tx = transaction::Transaction::begin(&path).unwrap();
    let mut update = writer::update::Update::open(&mut tx.file).unwrap();
    let orphan = 0x600004;
    let m = mb.messages.values().last().unwrap();
    update.put(message_node(orphan, manifest.folder_ids[&m.folder], m).unwrap(), false).unwrap();
    update.patch_properties(0x21, 0, &[V::binary(STATE, serde_json::to_vec(&manifest).unwrap())], &[]).unwrap();
    update
        .patch_properties(mid, manifest.folder_ids[&mb.messages.get(&id).unwrap().folder], &[V::int(0x0E08, 1)], &[0x0E02, 0x0E03, 0x0E04])
        .unwrap();
    for nid in [0x62B, 0x64C, 0x6B6, 0x6D7, 0x6F8, 0xC01, 0xEC1] {
        update.remove(nid, false).unwrap();
    }
    let plan = update.prepare().unwrap();
    tx.commit(plan).unwrap();
    let opened = crate::store::open(&path).unwrap().mailbox;
    let reference = opened.messages.get(&id).unwrap().attachments.last().unwrap().kept.unwrap();
    let saved = crate::store::save(&path, &opened).unwrap();
    assert!(!saved.unchanged && !saved.compacted);
    let (read, written) = last_io();
    assert!(read < 2_000_000 && written < 2_000_000, "upgrade copied payload: {read}/{written}");
    let mut pst = Pst::open(std::fs::File::open(&path).unwrap()).unwrap();
    assert!(matches!(pst.read_property(&MessageRef::item(Nid(mid)), 0x0E08, 4).unwrap(), Some(PropValue::Int32(n)) if n > 4_000_000));
    for nid in [0x62B, 0x64C, 0x6B6, 0x6D7, 0x6F8, 0xC01, 0xEC1] {
        assert!(pst.content_roots(Nid(nid)).is_ok());
    }
    assert!(pst.content_roots(Nid(orphan)).is_err());
    assert!(!opened.messages.get(&id).unwrap().is_loaded());
    assert_eq!(crate::store::fetch(&path, &reference).unwrap().as_slice(), vec![91; 4_000_000]);
    assert!(crate::store::save(&path, &opened).unwrap().unchanged);
}

#[test]
fn version_one_preview_opens_and_converts_once_without_losing_content() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("version-one.pst");
    let mut mb = crate::sample::mailbox(1_795_900_000, 420);
    let id = *mb.messages.keys().next().unwrap();
    let m = Arc::make_mut(mb.messages.get_mut(&id).unwrap());
    m.body.html = Some("<p>Version one HTML</p>".into());
    m.hidden_text = "Version one hidden text".into();
    m.original = mailcraft_model::Original::new(b"From: sender@example.org\r\n\r\nOriginal bytes\r\n".to_vec());
    m.attachments.push(mailcraft_model::Attachment::new("old.bin", "application/octet-stream", vec![11; 40_000]));
    mb.repair();
    write(std::fs::File::create(&path).unwrap(), &mb, |id| Ok(mb.messages.get(&id).unwrap().clone())).unwrap();
    let (mut manifest, _) = projection(&mb, None).unwrap();
    let folders = manifest.folder_ids.clone();
    manifest.version = 1;
    manifest.folder_ids.clear();
    manifest.account_ids.clear();
    let mut tx = transaction::Transaction::begin(&path).unwrap();
    let mut update = writer::update::Update::open(&mut tx.file).unwrap();
    update.patch_properties(0x21, 0, &[V::binary(STATE, serde_json::to_vec(&manifest).unwrap())], &[]).unwrap();
    for &(id, mid) in &manifest.messages {
        let mut old = mb.messages.get(&id).unwrap().as_ref().clone();
        old.body = Body::default();
        for a in &mut old.attachments {
            a.data = Arc::default();
        }
        if let Some(o) = &mut old.original {
            o.data = Arc::default();
        }
        update.patch_properties(mid, folders[&old.folder], &[V::binary(MESSAGE, serde_json::to_vec(&old).unwrap())], &[]).unwrap();
    }
    let plan = update.prepare().unwrap();
    tx.commit(plan).unwrap();
    let opened = crate::store::open(&path).unwrap();
    assert_eq!(serde_json::to_value(&opened.mailbox).unwrap(), serde_json::to_value(&mb).unwrap());
    assert!(crate::store::save(&path, &opened.mailbox).unwrap().compacted);
    let mut reopened = crate::store::open(&path).unwrap().mailbox;
    assert!(!reopened.messages.get(&id).unwrap().is_loaded());
    crate::store::load_all(&path, &mut reopened).unwrap();
    assert_eq!(serde_json::to_value(&reopened).unwrap(), serde_json::to_value(&mb).unwrap());
    Arc::make_mut(reopened.messages.get_mut(&id).unwrap()).read = !mb.messages.get(&id).unwrap().read;
    assert!(!crate::store::save(&path, &reopened).unwrap().compacted);
}
