// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use crate::{MessageRef, Nid, PropValue, Pst};
use std::io::Cursor;

fn fixture(n: usize) -> Cursor<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    let mut w = Writer::new(&mut out).unwrap();
    for id in [0x21, 0x61, 0x122] {
        w.add(properties(id, 0, &[Value::text(0x3001, "Synthetic")]).unwrap()).unwrap();
    }
    for i in 0..n {
        w.add(
            properties(((i as u32 + 0x10001) << 5) | 4, 0x122, &[Value::text(0x0037, "Subject"), Value::binary(0x8000, vec![i as u8; 25_000])])
                .unwrap(),
        )
        .unwrap();
    }
    w.finish().unwrap();
    out
}
fn apply(out: &mut Cursor<Vec<u8>>, c: &Commit) {
    out.get_mut().resize(c.new_len as usize, 0);
    for p in &c.pages {
        out.seek(SeekFrom::Start(p.offset)).unwrap();
        out.write_all(&p.after).unwrap();
    }
}
fn entries(u: &mut Update<&mut Cursor<Vec<u8>>>, kind: u8, root: Bref, output: &mut Vec<Vec<u8>>, pages: &mut Vec<u64>) {
    let p = u.page(kind, root, None).unwrap();
    pages.push(root.ib);
    if p.level == 0 {
        output.extend(p.entries);
    } else {
        for e in p.entries {
            entries(u, kind, Bref { bid: u64le(&e, 8).unwrap(), ib: u64le(&e, 16).unwrap() }, output, pages);
        }
    }
}
fn validate(out: &mut Cursor<Vec<u8>>) {
    let mut u = Update::open(out).unwrap();
    let mut nodes = Vec::new();
    let mut blocks = Vec::new();
    let mut pages = Vec::new();
    let nbt = u.nbt;
    let bbt = u.bbt;
    entries(&mut u, 0x81, nbt, &mut nodes, &mut pages);
    entries(&mut u, 0x80, bbt, &mut blocks, &mut pages);
    let mut refs = BTreeMap::<u64, u16>::new();
    let mut pending = Vec::new();
    for n in nodes {
        pending.push(u64le(&n, 8).unwrap());
        pending.push(u64le(&n, 16).unwrap());
    }
    let mut visited = BTreeSet::new();
    while let Some(bid) = pending.pop() {
        if bid == 0 {
            continue;
        }
        *refs.entry(bid).or_default() += 1;
        if !visited.insert(bid) {
            continue;
        }
        let b = u.block(bid).unwrap();
        if bid & 2 != 0 {
            pending.extend(Update::<&mut Cursor<Vec<u8>>>::children(&b).unwrap());
        }
    }
    assert_eq!(refs.len(), blocks.len(), "unreachable BBT entry");
    let mut occupied = BTreeSet::new();
    for p in pages {
        for s in p / 64..p / 64 + 8 {
            assert!(occupied.insert(s), "overlapping index pages");
        }
    }
    for e in blocks {
        let bid = u64le(&e, 0).unwrap();
        let at = u64le(&e, 8).unwrap();
        let cb = u16le(&e, 16).unwrap();
        assert_eq!(u16le(&e, 18).unwrap(), refs[&bid] + 1, "wrong cRef for BID {bid}");
        for s in at / 64..at / 64 + (u64::from(cb) + 16).div_ceil(64) {
            assert!(occupied.insert(s), "overlapping data/index allocation");
        }
    }
    for s in occupied {
        let at = s * 64;
        let index = (at - AMAP_START) / AMAP_SPAN;
        let base = AMAP_START + index * AMAP_SPAN;
        let local = (at - base) / 64;
        let map = u.map(index).unwrap();
        assert_ne!(map[local as usize / 8] & (0x80 >> (local % 8)), 0, "live page/block marked free at {at}");
    }
}

#[test]
fn maintenance_allocation_budget_refuses_extension_before_writing() {
    let mut out = fixture(1);
    let original = out.get_ref().clone();
    let mut update = Update::open(&mut out).unwrap();
    update.allocation_limit = update.old_len;
    update.map_index = update.old_len.saturating_sub(AMAP_START) / AMAP_SPAN;
    assert!(update.allocate(512, 512).is_err());
    drop(update);
    assert_eq!(out.get_ref(), &original);
}

#[test]
fn packing_moves_live_tail_blocks_and_keeps_both_trees_and_maps_consistent() {
    let mut out = fixture(150);
    let mut update = Update::open(&mut out).unwrap();
    for i in 0..80 {
        update.remove(((0x10001 + i) << 5) | 4, true).unwrap();
    }
    let change = update.prepare().unwrap();
    apply(&mut out, &change);
    let mut update = Update::open(&mut out).unwrap();
    assert_eq!(update.release_history().unwrap().0, 80);
    let release = update.prepare().unwrap();
    apply(&mut out, &release);
    let pack = Update::open(&mut out).unwrap().pack().unwrap().unwrap();
    assert!(pack.old_len - pack.new_len > 1_000_000);
    apply(&mut out, &pack);
    validate(&mut out);
    let mut pst = Pst::open(out).unwrap();
    for i in 80..150 {
        let item = MessageRef::item(Nid(((0x10001 + i) << 5) | 4));
        let Some(PropValue::Binary(bytes)) = pst.read_property(&item, 0x8000, 30000).unwrap() else { panic!("missing payload") };
        assert_eq!(bytes, vec![i as u8; 25_000]);
    }
}

#[test]
fn copy_on_write_splits_trees_preserves_shared_payload_and_releases_old_indexes() {
    let mut out = fixture(320);
    validate(&mut out);
    let id = (0x10001 << 5) | 4;
    let len = out.get_ref().len();
    for i in 0..20 {
        let mut u = Update::open(&mut out).unwrap();
        u.patch_properties(id, 0x122, &[Value::text(0x0037, &format!("Subject {i}")), Value::int(0x0E07, i)], &[]).unwrap();
        let c = u.prepare().unwrap();
        assert!(c.bytes_read < 150_000 && c.bytes_written < 100_000, "read {}, wrote {}", c.bytes_read, c.bytes_written);
        apply(&mut out, &c);
        validate(&mut out);
        let mut p = Pst::open(Cursor::new(out.get_ref())).unwrap();
        assert_eq!(p.read_property(&MessageRef::item(Nid(id)), 0x0037, 100).unwrap(), Some(PropValue::String(format!("Subject {i}"))));
        assert_eq!(p.read_property(&MessageRef::item(Nid(id)), 0x8000, 30_000).unwrap(), Some(PropValue::Binary(vec![0; 25_000])));
    }
    assert!(out.get_ref().len() < len + 2_000_000);
}

#[test]
fn incremental_new_nodes_and_deletions_keep_reference_counts_and_maps_valid() {
    let mut out = fixture(35);
    let mut u = Update::open(&mut out).unwrap();
    for i in 0..400 {
        u.put(properties((0x20001 + i) << 5 | 4, 0x122, &[Value::int(0x1234, i as i32)]).unwrap(), false).unwrap();
    }
    let c = u.prepare().unwrap();
    apply(&mut out, &c);
    validate(&mut out);
    let mut u = Update::open(&mut out).unwrap();
    for i in 0..400 {
        u.remove((0x20001 + i) << 5 | 4, false).unwrap();
    }
    let c = u.prepare().unwrap();
    apply(&mut out, &c);
    validate(&mut out);
    let mut u = Update::open(&mut out).unwrap();
    u.put(properties(0x700004, 0x122, &[Value::text(0x0037, "After deletion")]).unwrap(), false).unwrap();
    let c = u.prepare().unwrap();
    apply(&mut out, &c);
    validate(&mut out);
}

#[test]
fn updater_refuses_corrupt_maps_headers_and_oversized_property_changes() {
    let mut out = fixture(1);
    out.get_mut()[248] = 0;
    assert!(Update::open(&mut out).is_err());
    let mut out = fixture(1);
    out.get_mut()[0x4400 + 20] ^= 1;
    let mut u = Update::open(&mut out).unwrap();
    assert!(u.put(properties(0x900004, 0x122, &[Value::int(1, 1)]).unwrap(), false).is_err());
}

#[test]
fn deleted_messages_keep_undo_roots_without_orphaned_message_nodes() {
    let mut out = fixture(1);
    let id = (0x10001 << 5) | 4;
    let mut u = Update::open(&mut out).unwrap();
    let roots = u.content_roots(id).unwrap();
    u.remove(id, true).unwrap();
    assert!(!u.contains(id).unwrap());
    let c = u.prepare().unwrap();
    apply(&mut out, &c);
    validate(&mut out);
    assert_eq!(Pst::retained_property(Cursor::new(out.get_ref()), roots, None, 0x8000, 30_000).unwrap(), PropValue::Binary(vec![0; 25_000]));
    let mut u = Update::open(&mut out).unwrap();
    u.put(properties(id, 0x122, &[Value::text(0x0037, "Restored")]).unwrap(), false).unwrap();
    let c = u.prepare().unwrap();
    apply(&mut out, &c);
    validate(&mut out);
}

#[test]
fn patched_empty_values_keep_nil_hnids() {
    let mut out = fixture(1);
    let id = (0x10001 << 5) | 4;
    for _ in 0..2 {
        let mut u = Update::open(&mut out).unwrap();
        u.patch_properties(id, 0x122, &[Value::text(0x0037, ""), Value::binary(0x8001, Vec::new())], &[]).unwrap();
        let c = u.prepare().unwrap();
        apply(&mut out, &c);
        validate(&mut out);
        let mut p = Pst::open(Cursor::new(out.get_ref())).unwrap();
        assert_eq!(p.read_property(&MessageRef::item(Nid(id)), 0x0037, 100).unwrap(), Some(PropValue::String(String::new())));
        assert_eq!(p.read_property(&MessageRef::item(Nid(id)), 0x8001, 100).unwrap(), Some(PropValue::Binary(Vec::new())));
    }
}

#[test]
fn incremental_message_size_counts_reused_streams_without_reading_payloads() {
    let mut out = fixture(1);
    let id = (0x10001 << 5) | 4;
    let mut u = Update::open(&mut out).unwrap();
    let node = message(id, 0x122, &[Value::int(0x0E08, 0), Value::binary(0x8000, vec![7; 4_000_000])], Vec::new()).unwrap();
    u.put(node, false).unwrap();
    let c = u.prepare().unwrap();
    apply(&mut out, &c);
    let mut u = Update::open(&mut out).unwrap();
    let size = u.patch_message_properties(id, 0x122, &[Value::text(0x0037, "Thư edited 📧")], &[]).unwrap();
    assert!(size > 4_000_000);
    let c = u.prepare().unwrap();
    assert!(c.bytes_read < 150_000, "payload was read while measuring native size: {}", c.bytes_read);
    apply(&mut out, &c);
    validate(&mut out);
    let mut p = Pst::open(Cursor::new(out.get_ref())).unwrap();
    assert_eq!(p.read_property(&MessageRef::item(Nid(id)), 0x0E08, 4).unwrap(), Some(PropValue::Int32(size)));
    let mut u = Update::open(&mut out).unwrap();
    let roots = u.content_roots(id).unwrap();
    let mut budget = MAX_NODES;
    assert_eq!(u.retained_size(roots, 0, &mut budget).unwrap(), size as u64);
}
