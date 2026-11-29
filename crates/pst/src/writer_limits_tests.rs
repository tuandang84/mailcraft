// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use crate::{MessageRef, Nid, Pst};
use std::io::{self, Read};

const MESSAGE_NID: u32 = (0x10001 << 5) | 4;
const ATTACHMENT_NID: u32 = (0x8000 << 5) | 5;
const SUBJECT: &str = "32 GiB offset validation — tiếng Việt 📧";
const PAYLOAD: &[u8] = b"Synthetic attachment beyond the 32-bit PST address boundary.\n";

/// An in-memory sparse address space: only actual writes consume memory.
#[derive(Default)]
struct SparseFile {
    at: u64,
    len: u64,
    chunks: BTreeMap<u64, Vec<u8>>,
}
impl Write for SparseFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.chunks.insert(self.at, bytes.to_vec());
        self.at += bytes.len() as u64;
        self.len = self.len.max(self.at);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Seek for SparseFile {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let at = match from {
            SeekFrom::Start(at) => i128::from(at),
            SeekFrom::End(by) => i128::from(self.len) + i128::from(by),
            SeekFrom::Current(by) => i128::from(self.at) + i128::from(by),
        };
        self.at = u64::try_from(at).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "sparse seek outside u64"))?;
        Ok(self.at)
    }
}
impl Read for SparseFile {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let size = (out.len() as u64).min(self.len.saturating_sub(self.at)) as usize;
        let mut done = 0;
        while done < size {
            if let Some((&start, bytes)) = self.chunks.range(..=self.at).next_back() {
                let offset = self.at.saturating_sub(start) as usize;
                if offset < bytes.len() {
                    let next = self.chunks.range(self.at.saturating_add(1)..).next().map_or(self.len, |(&at, _)| at);
                    let take = (size - done).min(bytes.len() - offset).min(next.saturating_sub(self.at) as usize);
                    out[done..done + take].copy_from_slice(&bytes[offset..offset + take]);
                    done += take;
                    self.at += take as u64;
                    continue;
                }
            }
            let next = self.chunks.range(self.at..).next().map_or(self.len, |(&start, _)| start);
            let take = (size - done).min(next.saturating_sub(self.at) as usize);
            if take == 0 {
                return Err(io::Error::other("overlapping sparse test ranges"));
            }
            out[done..done + take].fill(0);
            done += take;
            self.at += take as u64;
        }
        Ok(size)
    }
}

/// Leave unallocated space before the final region, without writing gigabytes of zeros.
/// Every intervening allocation-map page is still materialized by finish().
fn move_to_region<W: Write + Seek>(writer: &mut Writer<W>, target: u64) {
    let index = (target - AMAP_START) / AMAP_SPAN;
    writer.maps = (0..index)
        .map(|i| {
            let mut map = vec![0; 496];
            let reserved = 1 + usize::from(i.is_multiple_of(8)) + usize::from(i >= 128 && (i - 128).is_multiple_of(496));
            map[..reserved].fill(0xFF);
            map
        })
        .collect();
    writer.pos = AMAP_START + index * AMAP_SPAN;
    writer.out.seek(SeekFrom::Start(writer.pos)).unwrap();
    writer.region().unwrap();
}

fn sparse_fixture<W: Write + Seek>(out: W, target: u64) -> u64 {
    let mut writer = Writer::new(out).unwrap();
    move_to_region(&mut writer, target);
    let key = [7; 16];
    writer
        .add(
            properties(
                0x21,
                0,
                &[Value::text(0x3001, "Synthetic large PST"), Value::binary(0x0FF9, key.to_vec()), Value::binary(0x35E0, entry_id(&key, 0x122))],
            )
            .unwrap(),
        )
        .unwrap();
    let mut entries = Vec::new();
    let mut named = vec![Value::int(1, 251), Value::binary(2, vec![7; 16]), Value::binary(4, vec![0; 4])];
    for index in 0u16..3 {
        let name = u32::from(index) + 1;
        let record = [name.to_le_bytes().to_vec(), 6u16.to_le_bytes().to_vec(), index.to_le_bytes().to_vec()].concat();
        entries.extend_from_slice(&record);
        named.push(Value::binary(0x1000 + ((name ^ 6) % 251) as u16, record));
    }
    named.push(Value::binary(3, entries));
    writer.add(properties(0x61, 0, &named).unwrap()).unwrap();
    writer
        .add(
            properties(
                0x122,
                0x122,
                &[Value::text(0x3001, "Root"), Value::int(0x3602, 1), Value::boolean(0x360A, false), Value::text(0x3613, "IPF.Note")],
            )
            .unwrap(),
        )
        .unwrap();
    writer.add(table(0x12D, HIERARCHY_COLUMNS, &[]).unwrap()).unwrap();
    writer.add(table(0x12E, CONTENTS_COLUMNS, &[(MESSAGE_NID, vec![Value::text(0x0037, SUBJECT)])]).unwrap()).unwrap();
    writer.add(table(0x12F, ASSOC_COLUMNS, &[]).unwrap()).unwrap();
    let mut message = properties(
        MESSAGE_NID,
        0x122,
        &[
            Value::text(0x001A, "IPM.Note"),
            Value::text(0x0037, SUBJECT),
            Value::text(0x1000, "Synthetic mail stored at 64-bit file offsets."),
            Value::text(0x0C1F, "sender@example.org"),
            Value::int(0x0E07, 0x10),
        ],
    )
    .unwrap();
    message.subnodes.push(
        table(
            0x692,
            RECIPIENT_COLUMNS,
            &[(
                1,
                vec![
                    Value::int(0x0C15, 1),
                    Value::text(0x3001, "Synthetic Recipient"),
                    Value::text(0x3002, "SMTP"),
                    Value::text(0x3003, "recipient@example.org"),
                    Value::text(0x39FE, "recipient@example.org"),
                ],
            )],
        )
        .unwrap(),
    );
    message.subnodes.push(
        properties(
            ATTACHMENT_NID,
            0,
            &[
                Value::int(0x3705, 1),
                Value::text(0x3704, "boundary.bin"),
                Value::text(0x3707, "boundary.bin"),
                Value::binary(0x3701, PAYLOAD.to_vec()),
            ],
        )
        .unwrap(),
    );
    message.subnodes.push(
        table(
            0x671,
            ATTACHMENT_COLUMNS,
            &[(
                ATTACHMENT_NID,
                vec![
                    Value::int(0x0E20, PAYLOAD.len() as i32),
                    Value::int(0x0E21, 0),
                    Value::text(0x3001, "boundary.bin"),
                    Value::text(0x3704, "boundary.bin"),
                    Value::int(0x3705, 1),
                    Value::int(0x370B, -1),
                ],
            )],
        )
        .unwrap(),
    );
    writer.add(message).unwrap();
    writer.finish().unwrap()
}

#[test]
fn snapshot_limit_is_32_gib_with_checked_arithmetic() {
    assert_eq!(MAX_FILE_BYTES, 34_359_738_368);
    for start in [512 << 20, (4 << 30) + 1, MAX_FILE_BYTES - 1, MAX_FILE_BYTES] {
        assert_eq!(checked_end(start, MAX_FILE_BYTES - start).unwrap(), MAX_FILE_BYTES);
    }
    assert!(checked_end(MAX_FILE_BYTES, 1).unwrap_err().contains("32 GiB"));
    assert!(checked_end(u64::MAX, 1).is_err());
}

#[test]
fn allocation_refuses_over_limit_before_writing() {
    let mut out = SparseFile::default();
    let mut writer = Writer::new(&mut out).unwrap();
    writer.maps.push(vec![0; 496]);
    writer.pos = MAX_FILE_BYTES - 64;
    let before = writer.out.len;
    assert!(writer.allocate(512, 64).unwrap_err().contains("32 GiB"));
    assert_eq!(writer.out.len, before);
    let regions = (MAX_FILE_BYTES - AMAP_START) / AMAP_SPAN;
    writer.maps = vec![vec![0; 496]; regions as usize];
    let count = writer.maps.len();
    assert!(writer.region().unwrap_err().contains("32 GiB"));
    assert_eq!(writer.maps.len(), count);
    assert_eq!(writer.out.len, before);
}

#[test]
fn sparse_snapshot_roundtrips_offsets_above_four_gib() {
    let mut out = SparseFile::default();
    let size = sparse_fixture(&mut out, 5 << 30);
    assert!(size > 5 << 30 && size <= MAX_FILE_BYTES);
    out.seek(SeekFrom::Start(0)).unwrap();
    let mut header = [0; 564];
    out.read_exact(&mut header).unwrap();
    assert!(u64::from_le_bytes(header[224..232].try_into().unwrap()) > u32::MAX as u64);
    assert!(u64::from_le_bytes(header[240..248].try_into().unwrap()) > u32::MAX as u64);
    let mut pst = Pst::open(out).unwrap();
    assert_eq!(pst.sizes(), (size, size));
    let items = pst.items(Nid(0x122)).unwrap();
    assert!(items.left_out.is_empty());
    assert_eq!(items.items.len(), 1);
    let message = pst.message(&MessageRef::item(Nid(MESSAGE_NID))).unwrap();
    assert!(message.left_out.is_empty(), "{:?}", message.left_out);
    assert_eq!(message.properties.text(0x0037).as_deref(), Some(SUBJECT));
    assert_eq!(message.recipients[0].address().as_deref(), Some("recipient@example.org"));
    assert_eq!(pst.attachment_bytes(&message.attachments[0].id).unwrap(), PAYLOAD);
}

#[test]
fn sparse_incremental_commit_near_32_gib_reuses_space_and_preserves_64_bit_payloads() {
    let mut out = SparseFile::default();
    let regions = (MAX_FILE_BYTES - AMAP_START) / AMAP_SPAN;
    let target = AMAP_START + (regions - 1) * AMAP_SPAN;
    let size = sparse_fixture(&mut out, target);
    assert!(size > MAX_FILE_BYTES - AMAP_SPAN);
    let mut update = update::Update::open(&mut out).unwrap();
    update.patch_properties(MESSAGE_NID, 0x122, &[Value::int(0x0E07, 0x11)], &[]).unwrap();
    let plan = update.prepare().unwrap();
    assert_eq!(plan.old_len, size);
    assert_eq!(plan.new_len, size);
    assert!(plan.bytes_read < 100_000 && plan.bytes_written < 100_000);
    for page in plan.pages {
        out.seek(SeekFrom::Start(page.offset)).unwrap();
        out.write_all(&page.after).unwrap();
    }
    let mut pst = Pst::open(out).unwrap();
    let message = pst.message(&MessageRef::item(Nid(MESSAGE_NID))).unwrap();
    assert!(message.left_out.is_empty(), "{:?}", message.left_out);
    assert_eq!(message.properties.int(0x0E07), Some(0x11));
    assert_eq!(message.properties.text(0x0037).as_deref(), Some(SUBJECT));
    assert_eq!(pst.attachment_bytes(&message.attachments[0].id).unwrap(), PAYLOAD);
}

#[test]
#[ignore = "writes a near-32-GiB synthetic PST to an explicitly supplied empty sparse file"]
fn write_sparse_32_gib_validation_fixture() {
    let path = std::path::PathBuf::from(std::env::var_os("MAILCRAFT_TEST_SPARSE_PST_OUTPUT").expect("set an empty sparse fixture path"));
    let mut file = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
    assert_eq!(file.metadata().unwrap().len(), 0, "validation never overwrites existing content");
    let regions = (MAX_FILE_BYTES - AMAP_START) / AMAP_SPAN;
    let size = sparse_fixture(&mut file, AMAP_START + (regions - 1) * AMAP_SPAN);
    file.sync_all().unwrap();
    assert!(size <= MAX_FILE_BYTES && MAX_FILE_BYTES - size < AMAP_SPAN);
    let mut update = update::Update::open(&mut file).unwrap();
    update.patch_properties(MESSAGE_NID, 0x122, &[Value::int(0x0E07, 0x11)], &[]).unwrap();
    let plan = update.prepare().unwrap();
    assert_eq!(plan.new_len, size);
    for page in plan.pages {
        file.seek(SeekFrom::Start(page.offset)).unwrap();
        file.write_all(&page.after).unwrap();
    }
    file.sync_all().unwrap();
    file.seek(SeekFrom::Start(0)).unwrap();
    let mut pst = Pst::open(file).unwrap();
    assert_eq!(pst.sizes(), (size, size));
    let message = pst.message(&MessageRef::item(Nid(MESSAGE_NID))).unwrap();
    assert_eq!(message.properties.int(0x0E07), Some(0x11));
    assert_eq!(message.properties.text(0x0037).as_deref(), Some(SUBJECT));
    assert_eq!(pst.attachment_bytes(&message.attachments[0].id).unwrap(), PAYLOAD);
}
