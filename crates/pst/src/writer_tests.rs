// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{MessageRef, Nid, PropValue, Pst, writer::*};
use std::io::Cursor;

fn snapshot(count: usize, payload: usize) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    let mut writer = Writer::new(&mut out).unwrap();
    writer.add(properties(0x21, 0, &[Value::text(0x3001, "Synthetic PST"), Value::binary(0x0FF9, vec![7; 16])]).unwrap()).unwrap();
    writer.add(properties(0x61, 0, &[Value::int(1, 251)]).unwrap()).unwrap();
    writer.add(properties(0x122, 0x122, &[Value::text(0x3001, "")]).unwrap()).unwrap();
    let mut rows = Vec::new();
    for i in 0..count {
        let nid = (((i as u32) + 0x10001) << 5) | 4;
        let data: Vec<u8> = (0..payload).map(|i| (i % 251) as u8).collect();
        writer.add(properties(nid, 0x122, &[Value::text(0x0037, "Thư tiếng Việt 📧"), Value::binary(0x8000, data)]).unwrap()).unwrap();
        rows.push((nid, vec![Value::text(0x0037, "Thư tiếng Việt 📧")]));
    }
    writer.add(table(0x12E, CONTENTS_COLUMNS, &rows).unwrap()).unwrap();
    let size = writer.finish().unwrap();
    assert_eq!(out.get_ref().len() as u64, size);
    out.into_inner()
}

#[test]
fn unicode_writer_preserves_tables_and_large_data() {
    let data = snapshot(160, 20_000);
    let mut pst = Pst::open(Cursor::new(&data)).unwrap();
    let items = pst.items(Nid(0x122)).unwrap();
    assert!(items.left_out.is_empty(), "{:?}", items.left_out);
    assert_eq!(items.items.len(), 160);
    for m in items.items {
        assert_eq!(m.properties.text(0x0037).as_deref(), Some("Thư tiếng Việt 📧"));
        let v = pst.read_property(&MessageRef::item(m.id), 0x8000, 30_000).unwrap().unwrap();
        assert_eq!(v, PropValue::Binary((0..20_000).map(|i| (i % 251) as u8).collect()));
    }
    // Allocation maps and every metadata checksum are independently checked from raw bytes.
    for base in (0x4400..data.len()).step_by(253_952) {
        let p = &data[base..base + 512];
        assert_eq!(p[0], 0xFF);
        assert_eq!(&p[496..500], &[0x84, 0x84, 0, 0]);
        assert_eq!(u32::from_le_bytes(p[500..504].try_into().unwrap()), crate::crc32(&p[..496]));
        assert_eq!(u64::from_le_bytes(p[504..512].try_into().unwrap()), base as u64);
    }
}

#[test]
fn writer_refuses_bad_inputs() {
    assert!(Writer::new(Cursor::new(vec![0; 1])).is_err());
    assert!(properties(4, 0, &[Value::int(1, 1), Value::int(1, 2)]).is_err());
    assert!(table(14, &[0x3001_001F], &[(1, vec![]), (1, vec![])]).is_err());
    assert!(table(0x62B, &[0x001A_001F, 0x6605_0003], &[(0, vec![Value::text(0x001A, ""), Value::int(0x6605, 0x122)])]).is_err());
    let mut out = Cursor::new(Vec::new());
    let writer = Writer::new(&mut out).unwrap();
    assert!(writer.finish().is_err());
}

#[test]
fn empty_values_use_nil_hnids_and_heap_free_counts_match() {
    let pc = properties(0x21, 0, &[Value::text(0x3001, ""), Value::binary(0x3002, Vec::new())]).unwrap();
    for block in &pc.blocks {
        let map = u16::from_le_bytes(block[..2].try_into().unwrap()) as usize;
        let count = u16::from_le_bytes(block[map..map + 2].try_into().unwrap()) as usize;
        let free = u16::from_le_bytes(block[map + 2..map + 4].try_into().unwrap()) as usize;
        let offsets: Vec<_> = block[map + 4..map + 4 + (count + 1) * 2].as_chunks::<2>().0.iter().map(|p| u16::from_le_bytes(*p)).collect();
        assert_eq!(free, offsets.windows(2).filter(|p| p[0] == p[1]).count());
    }
    let node = crate::ltp::NodeData { heap: crate::heap::Heap::new(pc.blocks).unwrap(), subnodes: Default::default() };
    let records = crate::ltp::pc_records(&node).unwrap();
    assert_eq!(records, vec![(0x3001, 31, 0), (0x3002, 258, 0)]);
}

#[test]
fn outlook_hmp_has_an_indirect_empty_bth_root() {
    let node = empty_hmp().unwrap();
    assert_eq!(node.nid, 0xC01);
    assert!(node.subnodes.is_empty());
    let heap = crate::heap::Heap::new(node.blocks).unwrap();
    assert_eq!(heap.client, 0x9C);
    let index = u32::from_le_bytes(heap.item(heap.user_root).unwrap().try_into().unwrap());
    assert_ne!(index, heap.user_root);
    assert_eq!(heap.item(index).unwrap(), &[0xB5, 16, 4, 0, 0, 0, 0, 0]);
}

#[test]
fn folder_templates_include_fai_and_outlook_interoperability_columns() {
    assert!(HIERARCHY_COLUMNS.contains(&0x0E30_0102));
    assert!(CONTENTS_COLUMNS.contains(&0x0E30_0102));
    assert!(CONTENTS_COLUMNS.contains(&0x3013_0102));
    assert!(SEARCH_COLUMNS.contains(&0x0058_000B));
    for tag in [0x6800_001F, 0x6803_000B, 0x6805_1003, 0x682F_001F, 0x7003_0003, 0x7004_0102, 0x7005_0102, 0x7006_001F, 0x7007_0003] {
        assert!(ASSOC_COLUMNS.contains(&tag));
    }
}

#[test]
fn native_message_size_covers_heap_and_subnodes() {
    let mut values = vec![Value::int(0x0E08, 0), Value::text(0x1000, &"Thư 📧".repeat(10_000))];
    for id in 0x5000..0x5080 {
        values.push(Value::text(id, &"x".repeat(60)));
    }
    let children = vec![properties(0x80005, 0, &[Value::binary(0x3701, vec![17; 100_000])]).unwrap()];
    let node = message(0x200024, 0x122, &values, children).unwrap();
    let expected = node_size(&node).unwrap() as i32;
    assert!(expected > 200_000);
    let mut out = Cursor::new(Vec::new());
    let mut w = Writer::new(&mut out).unwrap();
    for id in [0x21, 0x61, 0x122] {
        w.add(properties(id, 0, &[]).unwrap()).unwrap();
    }
    w.add(node).unwrap();
    w.finish().unwrap();
    let mut pst = Pst::open(out).unwrap();
    assert_eq!(pst.read_property(&MessageRef::item(Nid(0x200024)), 0x0E08, 4).unwrap(), Some(PropValue::Int32(expected)));
}

#[test]
fn writer_handles_xxblocks_and_fmap_boundary() {
    let data = snapshot(2, 17_000_000);
    let mut pst = Pst::open(Cursor::new(&data)).unwrap();
    let v = pst.read_property(&MessageRef::item(Nid((0x10001 << 5) | 4)), 0x8000, 18_000_000).unwrap().unwrap();
    assert!(matches!(v,PropValue::Binary(b) if b.len()==17_000_000));
    let fmap = 0x4400 + 128 * 253_952 + 1024;
    assert_eq!(data[fmap + 496], 0x82);
}

#[test]
fn heap_headers_follow_the_interoperability_layout() {
    let pc = properties(0x21, 0, &[Value::text(0x3001, "Synthetic store")]).unwrap();
    let block = &pc.blocks[0];
    assert_eq!(&block[4..8], &0x20u32.to_le_bytes());
    assert_eq!(&block[12..16], &[0xB5, 2, 6, 0]);
    let tc = table(0x12E, CONTENTS_COLUMNS, &[(4, vec![Value::text(0x0037, "Subject")])]).unwrap();
    let block = &tc.blocks[0];
    assert_eq!(&block[4..8], &0x40u32.to_le_bytes());
    assert_eq!(&block[12..16], &[0xB5, 4, 4, 0]);
    assert_eq!(block[20], 0x7C);
}

#[test]
fn recipient_addresses_use_interoperable_existence_bits() {
    let address = "recipient@example.org";
    let values = vec![
        Value::int(0x0C15, 1),
        Value::text(0x3001, "Synthetic Recipient"),
        Value::text(0x3002, "SMTP"),
        Value::text(0x3003, address),
        Value::text(0x39FE, address),
        Value::binary(0x0FFF, vec![1, 2, 3, 4]),
        Value::int(0x0FFE, 6),
        Value::int(0x3900, 0),
    ];
    let tc = table(0x692, RECIPIENT_COLUMNS, &[(1, values.clone()), (2, vec![Value::int(0x0C15, 2)])]).unwrap();
    assert_eq!(tc.blocks.len(), 1);
    let block = &tc.blocks[0];
    let map = u16::from_le_bytes(block[..2].try_into().unwrap()) as usize;
    let allocation = |hid: u32| {
        assert_eq!(hid >> 16, 0);
        let index = ((hid & 0xFFFF) >> 5) as usize - 1;
        let offset = map + 4 + index * 2;
        let start = u16::from_le_bytes(block[offset..offset + 2].try_into().unwrap()) as usize;
        let end = u16::from_le_bytes(block[offset + 2..offset + 4].try_into().unwrap()) as usize;
        &block[start..end]
    };
    let info = allocation(u32::from_le_bytes(block[4..8].try_into().unwrap()));
    let columns: std::collections::BTreeMap<_, _> = info[22..]
        .as_chunks::<8>()
        .0
        .iter()
        .map(|column| {
            (
                u32::from_le_bytes(column[..4].try_into().unwrap()),
                (u16::from_le_bytes(column[4..6].try_into().unwrap()) as usize, column[6] as usize, column[7] as usize),
            )
        })
        .collect();
    assert_eq!(columns[&0x67F2_0003].2, 0);
    assert_eq!(columns[&0x67F3_0003].2, 1);
    assert_eq!(columns[&0x3003_001F].2, 3);
    assert_eq!(columns[&0x39FE_001F].2, 4);
    let bits: std::collections::BTreeSet<_> = columns.values().map(|column| column.2).collect();
    assert_eq!(bits.len(), columns.len());
    let bitmap = u16::from_le_bytes(info[6..8].try_into().unwrap()) as usize;
    let width = u16::from_le_bytes(info[8..10].try_into().unwrap()) as usize;
    let rows = allocation(u32::from_le_bytes(info[14..18].try_into().unwrap()));
    assert_eq!(rows.len(), 2 * width);
    for (row_index, row) in rows.chunks_exact(width).enumerate() {
        for (&tag, &(offset, size, bit)) in &columns {
            let expected = tag == 0x67F2_0003 || tag == 0x67F3_0003 || tag == 0x0C15_0003 || (row_index == 0 && values.iter().any(|v| v.tag == tag));
            assert_eq!(row[bitmap + bit / 8] & (0x80 >> (bit % 8)) != 0, expected, "row {row_index}, tag {tag:08X}");
            if !expected {
                assert!(row[offset..offset + size].iter().all(|&byte| byte == 0));
            }
        }
    }
    for tag in [0x3003_001F, 0x39FE_001F] {
        let offset = columns[&tag].0;
        let text = allocation(u32::from_le_bytes(rows[offset..offset + 4].try_into().unwrap()));
        assert_eq!(text, address.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
    }
}

#[test]
fn non_final_heap_and_row_matrix_blocks_are_full_sized() {
    let values: Vec<_> = (0..240).map(|i| Value::text(0x3000 + i, "Synthetic Unicode heap value 📧")).collect();
    let pc = properties(0x21, 0, &values).unwrap();
    assert!(pc.blocks.len() > 1);
    for block in pc.blocks.iter().take(pc.blocks.len() - 1) {
        assert_eq!(block.len(), 8176);
        let map = u16::from_le_bytes(block[0..2].try_into().unwrap()) as usize;
        let count = u16::from_le_bytes(block[map..map + 2].try_into().unwrap()) as usize;
        let offsets: Vec<_> = block[map + 4..map + 4 + 2 * (count + 1)].as_chunks::<2>().0.iter().map(|v| u16::from_le_bytes(*v) as usize).collect();
        assert_eq!(map + 4 + 2 * (count + 1), 8176);
        assert!(offsets.windows(2).all(|pair| pair[1] - pair[0] <= 3580));
    }
    assert_eq!(pc.blocks[0][8] & 15, 15);
    let rows: Vec<_> = (1..=240).map(|i| (i, vec![Value::text(0x0037, "Synthetic Unicode table value 📧")])).collect();
    let tc = table(0x12E, CONTENTS_COLUMNS, &rows).unwrap();
    assert!(tc.blocks.len() > 1);
    assert!(tc.blocks.iter().take(tc.blocks.len() - 1).all(|b| b.len() == 8176));
    let matrix = tc.subnodes.iter().find(|n| n.blocks.len() > 1).unwrap();
    assert!(matrix.blocks.iter().take(matrix.blocks.len() - 1).all(|b| b.len() == 8176));
}
