// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Bounded Unicode PST snapshot writer, from [MS-PST] sections 2.2–2.7.
//!
//! Writes new files only. The caller provides transactional replacement. Data is streamed;
//! only one node, allocation bitmaps and the B-tree entries are held while writing.

use std::collections::BTreeMap;
use std::io::{Seek, SeekFrom, Write};

use crate::{crc32, ndb::signature};

pub type Result<T> = std::result::Result<T, String>;
/// Maximum complete working PST snapshot: 32 GiB, including allocation maps and indexes.
pub const MAX_FILE_BYTES: u64 = 32 << 30;
const AMAP_START: u64 = 0x4400;
const AMAP_SPAN: u64 = 253_952;
const DATA_MAX: usize = 8176;
const MAX_NODES: usize = 250_000;

fn io<T>(v: std::io::Result<T>) -> Result<T> {
    v.map_err(|e| e.to_string())
}
fn small(n: usize) -> Result<u32> {
    u32::try_from(n).map_err(|_| "PST value is too large".into())
}
fn checked_end(start: u64, bytes: u64) -> Result<u64> {
    start.checked_add(bytes).filter(|end| *end <= MAX_FILE_BYTES).ok_or_else(|| "PST snapshot exceeds 32 GiB".into())
}
fn set(out: &mut [u8], at: usize, bytes: &[u8]) -> Result<()> {
    let end = at.checked_add(bytes.len()).ok_or("PST offset overflow")?;
    out.get_mut(at..end).ok_or("PST offset is out of bounds")?.copy_from_slice(bytes);
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Value {
    pub tag: u32,
    pub bytes: Vec<u8>,
}
impl Value {
    pub fn int(id: u16, n: i32) -> Self {
        Self { tag: (u32::from(id) << 16) | 3, bytes: n.to_le_bytes().to_vec() }
    }
    pub fn boolean(id: u16, v: bool) -> Self {
        Self { tag: (u32::from(id) << 16) | 11, bytes: vec![u8::from(v)] }
    }
    pub fn time(id: u16, v: u64) -> Self {
        Self { tag: (u32::from(id) << 16) | 64, bytes: v.to_le_bytes().to_vec() }
    }
    pub fn text(id: u16, v: &str) -> Self {
        Self { tag: (u32::from(id) << 16) | 31, bytes: v.encode_utf16().flat_map(u16::to_le_bytes).collect() }
    }
    pub fn binary(id: u16, bytes: Vec<u8>) -> Self {
        Self { tag: (u32::from(id) << 16) | 258, bytes }
    }
}

#[derive(Default)]
pub struct Node {
    pub nid: u32,
    pub parent: u32,
    pub blocks: Vec<Vec<u8>>,
    pub subnodes: Vec<Node>,
    /// Existing data/subnode roots in the same PST (incremental updates only).
    pub reuse: Option<(u64, u64)>,
}

#[derive(Default)]
struct Heap {
    blocks: Vec<Vec<Vec<u8>>>,
}
impl Heap {
    fn alloc(&mut self, bytes: Vec<u8>) -> Result<u32> {
        if bytes.len() > 3580 {
            return Err("PST heap item exceeds 3580 bytes".into());
        }
        let full = self.blocks.last().is_none_or(|b| b.len() >= 128 || b.iter().map(Vec::len).sum::<usize>().saturating_add(bytes.len()) > 3580);
        if full {
            self.blocks.push(Vec::new());
        }
        let block = small(self.blocks.len().saturating_sub(1))?;
        if block > u16::MAX.into() {
            return Err("PST heap has too many blocks".into());
        }
        let items = self.blocks.last_mut().ok_or("PST heap is empty")?;
        items.push(bytes);
        Ok((block << 16) | (small(items.len())? << 5))
    }
    fn replace(&mut self, hid: u32, bytes: Vec<u8>) -> Result<()> {
        let block = self.blocks.get_mut((hid >> 16) as usize).ok_or("PST heap block missing")?;
        let item =
            block.get_mut(((hid & 0xFFFF) >> 5).checked_sub(1).ok_or("PST heap index missing")? as usize).ok_or("PST heap allocation missing")?;
        if item.len() != bytes.len() {
            return Err("PST heap replacement changes allocation size".into());
        }
        *item = bytes;
        Ok(())
    }
    fn patch(&mut self, hid: u32, at: usize, bytes: &[u8]) -> Result<()> {
        let block = self.blocks.get_mut((hid >> 16) as usize).ok_or("PST heap block missing")?;
        let item =
            block.get_mut(((hid & 0xFFFF) >> 5).checked_sub(1).ok_or("PST heap index missing")? as usize).ok_or("PST heap allocation missing")?;
        set(item, at, bytes)
    }
    fn byte_len(&self) -> Result<u64> {
        let index = self.blocks.len().checked_sub(1).ok_or("PST heap is empty")?;
        let items = self.blocks.get(index).ok_or("PST heap block missing")?;
        let header = if index == 0 {
            12
        } else if index >= 8 && index.saturating_sub(8).is_multiple_of(128) {
            66
        } else {
            2
        };
        let data = items.iter().try_fold(header, |sum: usize, item| sum.checked_add(item.len()).ok_or("PST heap size overflow"))?;
        let map = items.len().checked_add(1).and_then(|n| n.checked_mul(2)).and_then(|n| n.checked_add(4)).ok_or("PST heap size overflow")?;
        let last = data.checked_add(data % 2).and_then(|n| n.checked_add(map)).ok_or("PST heap size overflow")?;
        Ok((index as u64).saturating_mul(DATA_MAX as u64).saturating_add(last as u64))
    }
    fn bth_into(&mut self, root: u32, key: usize, entry: usize, records: &[Vec<u8>]) -> Result<Vec<u32>> {
        let mut level = Vec::new();
        let mut leaves = Vec::new();
        for group in records.chunks(128) {
            let first = group.first().and_then(|r| r.get(..key)).ok_or("PST BTH key missing")?.to_vec();
            let hid = self.alloc(group.concat())?;
            leaves.push(hid);
            level.push((first, hid));
        }
        let mut depth = 0u8;
        while level.len() > 1 {
            depth = depth.checked_add(1).ok_or("PST BTH is too deep")?;
            let mut next = Vec::new();
            for group in level.chunks(128) {
                let mut bytes = Vec::new();
                for (key, hid) in group {
                    bytes.extend_from_slice(key);
                    bytes.extend_from_slice(&hid.to_le_bytes());
                }
                next.push((group.first().ok_or("PST BTH group is empty")?.0.clone(), self.alloc(bytes)?));
            }
            level = next;
        }
        let mut info = vec![0xB5, key as u8, entry as u8, depth];
        info.extend_from_slice(&level.first().map_or(0, |r| r.1).to_le_bytes());
        self.replace(root, info)?;
        Ok(leaves)
    }
    fn finish(self, client: u8, root: u32) -> Result<Vec<Vec<u8>>> {
        let mut out = Vec::new();
        let block_count = self.blocks.len();
        for (i, mut items) in self.blocks.into_iter().enumerate() {
            let header: usize = if i == 0 {
                12
            } else if i >= 8 && i.saturating_sub(8).is_multiple_of(128) {
                66
            } else {
                2
            };
            if i.saturating_add(1) < block_count {
                // Keep HIDs on 8176-byte boundaries, with the page map at the block end.
                // Spare allocations fill the heap without exceeding the 3580-byte item cap.
                let used = header
                    .saturating_add(items.iter().map(Vec::len).sum::<usize>())
                    .saturating_add(4)
                    .saturating_add(2usize.saturating_mul(items.len().saturating_add(1)));
                let room = DATA_MAX.checked_sub(used).ok_or("PST heap block is too large")?;
                let extra = room.div_ceil(3582);
                let mut remaining = room.checked_sub(extra.saturating_mul(2)).ok_or("PST heap padding is too small")?;
                for left in (1..=extra).rev() {
                    let length = remaining.div_ceil(left);
                    if length > 3580 {
                        return Err("PST heap padding allocation is too large".into());
                    }
                    items.push(vec![0; length]);
                    remaining = remaining.saturating_sub(length);
                }
            }
            let mut block = vec![0u8; header];
            let mut offsets = Vec::new();
            for item in &items {
                offsets.push(block.len() as u16);
                block.extend_from_slice(item);
            }
            offsets.push(block.len() as u16);
            if !block.len().is_multiple_of(2) {
                block.push(0);
            }
            let map = block.len() as u16;
            set(&mut block, 0, &map.to_le_bytes())?;
            if i == 0 {
                set(&mut block, 2, &[0xEC, client])?;
                set(&mut block, 4, &root.to_le_bytes())?;
            }
            if header == 12 || header == 66 {
                let (start, slots): (usize, usize) = if header == 12 { (8, 8) } else { (2, 128) };
                for slot in 0..slots {
                    if i.saturating_add(slot).saturating_add(1) < block_count {
                        let byte = block.get_mut(start.saturating_add(slot / 2)).ok_or("PST fill map is too short")?;
                        *byte |= 0xF << ((slot % 2).saturating_mul(4));
                    }
                }
            }
            block.extend_from_slice(&(items.len() as u16).to_le_bytes());
            block.extend_from_slice(&(items.iter().filter(|item| item.is_empty()).count() as u16).to_le_bytes());
            for off in offsets {
                block.extend_from_slice(&off.to_le_bytes());
            }
            out.push(block);
        }
        Ok(out)
    }
}

#[derive(Default)]
struct Builder {
    heap: Heap,
    subs: Vec<Node>,
}
impl Builder {
    fn stream(&mut self, blocks: Vec<Vec<u8>>) -> Result<u32> {
        let index = small(self.subs.len())?.checked_add(0x1000).ok_or("too many PST subnodes")?;
        let nid = (index << 5) | 0x1F;
        self.subs.push(Node { nid, blocks, ..Node::default() });
        Ok(nid)
    }
    fn value(&mut self, bytes: &[u8]) -> Result<u32> {
        if bytes.is_empty() {
            Ok(0)
        } else if bytes.len() <= 3580 {
            self.heap.alloc(bytes.to_vec())
        } else {
            self.stream(bytes.chunks(DATA_MAX).map(<[u8]>::to_vec).collect())
        }
    }
}

pub fn properties(nid: u32, parent: u32, values: &[Value]) -> Result<Node> {
    property_node(nid, parent, values, Vec::new(), false)
}
/// A native message, with PidTagMessageSize covering its logical data and all subnodes.
pub fn message(nid: u32, parent: u32, values: &[Value], subnodes: Vec<Node>) -> Result<Node> {
    if !values.iter().any(|v| v.tag == 0x0E08_0003) {
        return Err("PST message size property missing".into());
    }
    property_node(nid, parent, values, subnodes, true)
}
/// Logical data bytes, excluding NDB block trailers and subnode-index blocks.
pub fn node_size(node: &Node) -> Result<u64> {
    fn visit(node: &Node, depth: usize) -> Result<u64> {
        if depth > 16 || node.reuse.is_some() {
            return Err("PST size requires bounded, materialized nodes".into());
        }
        let mut size = node.blocks.iter().try_fold(0u64, |sum, b| sum.checked_add(b.len() as u64).ok_or("PST node size overflow"))?;
        for sub in &node.subnodes {
            size = size.checked_add(visit(sub, depth.saturating_add(1))?).ok_or("PST node size overflow")?;
        }
        Ok(size)
    }
    visit(node, 0)
}
fn property_node(nid: u32, parent: u32, values: &[Value], subnodes: Vec<Node>, message: bool) -> Result<Node> {
    if values.len() > 4096 {
        return Err("too many properties in a PST node".into());
    }
    let mut b = Builder::default();
    // Put the client header first, as in the interoperability layout in [MS-PST] 3.2.
    let root = b.heap.alloc(vec![0; 8])?;
    let mut sorted: Vec<_> = values.iter().collect();
    sorted.sort_by_key(|p| p.tag >> 16);
    let mut records = Vec::new();
    let mut previous = None;
    for v in sorted {
        let id = (v.tag >> 16) as u16;
        if previous == Some(id) {
            return Err("duplicate PST property".into());
        }
        previous = Some(id);
        let ty = v.tag as u16;
        let raw = match crate::prop::fixed_size(ty) {
            Some(n) if n <= 4 => {
                let mut raw = [0; 4];
                set(&mut raw, 0, &v.bytes)?;
                u32::from_le_bytes(raw)
            }
            Some(_) => b.heap.alloc(v.bytes.clone())?,
            None => b.value(&v.bytes)?,
        };
        let mut rec = id.to_le_bytes().to_vec();
        rec.extend_from_slice(&ty.to_le_bytes());
        rec.extend_from_slice(&raw.to_le_bytes());
        records.push(rec);
    }
    let leaves = b.heap.bth_into(root, 2, 6, &records)?;
    b.subs.extend(subnodes);
    if message {
        let mut size = b.heap.byte_len()?;
        for sub in &b.subs {
            size = size.checked_add(node_size(sub)?).ok_or("PST message size overflow")?;
        }
        let size = i32::try_from(size).map_err(|_| "PST message size exceeds 2 GiB")?;
        let index = records.iter().position(|r| r.get(..2) == Some(&0x0E08u16.to_le_bytes())).ok_or("PST message size property missing")?;
        let hid = *leaves.get(index / 128).ok_or("PST message size record missing")?;
        b.heap.patch(hid, (index % 128).saturating_mul(8).saturating_add(4), &size.to_le_bytes())?;
    }
    Ok(Node { nid, parent, blocks: b.heap.finish(0xBC, root)?, subnodes: b.subs, reuse: None })
}

/// A TC row's ID and the properties present in that row.
pub type Row = (u32, Vec<Value>);
/// Empty Outlook HMP compatibility cache, using the HN/BTH structures in [MS-PST] 2.3.
/// Its user root contains the HID of a 16-byte-key, 4-byte-value BTH.
pub fn empty_hmp() -> Result<Node> {
    let mut heap = Heap::default();
    let root = heap.alloc(vec![0; 4])?;
    let index = heap.alloc(vec![0; 8])?;
    heap.replace(root, index.to_le_bytes().to_vec())?;
    heap.bth_into(index, 16, 4, &[])?;
    Ok(Node { nid: 0xC01, blocks: heap.finish(0x9C, root)?, ..Node::default() })
}

pub fn table(nid: u32, columns: &[u32], rows: &[Row]) -> Result<Node> {
    if rows.len() > MAX_NODES || columns.len() > 100 {
        return Err("PST table exceeds its row or column limit".into());
    }
    let mut cols = vec![0x67F2_0003, 0x67F3_0003];
    for c in columns {
        if !cols.contains(c) {
            cols.push(*c);
        }
    }
    let mut place = BTreeMap::from([(0x67F2_0003, (0usize, 4usize, 0usize)), (0x67F3_0003, (4, 4, 1))]);
    let mut at = 8usize;
    let mut ends = Vec::new();
    for range in [4..=8, 2..=2, 1..=1] {
        for (i, &tag) in cols.iter().enumerate().skip(2) {
            let width = crate::prop::fixed_size(tag as u16).filter(|n| *n <= 8).unwrap_or(4);
            if range.contains(&width) {
                place.insert(tag, (at, width, i));
                at = at.saturating_add(width);
            }
        }
        ends.push(at);
    }
    let row_size = at.saturating_add(cols.len().div_ceil(8));
    let mut b = Builder::default();
    // Match the sample TC layout: embedded RowIndex BTH first, TCINFO second.
    let index = b.heap.alloc(vec![0; 8])?;
    let root = b.heap.alloc(vec![0; 22usize.saturating_add(cols.len().saturating_mul(8))])?;
    let mut matrix = Vec::new();
    let mut row_index = BTreeMap::new();
    for (i, (id, values)) in rows.iter().enumerate() {
        if *id == 0 {
            return Err("PST table row ID must be nonzero".into());
        }
        if row_index.insert(*id, small(i)?).is_some() {
            return Err("duplicate PST table row ID".into());
        }
        let mut row = vec![0u8; row_size];
        set(&mut row, 0, &id.to_le_bytes())?;
        set(&mut row, 4, &1u32.to_le_bytes())?;
        let bitmap = row.get_mut(at).ok_or("PST bitmap is missing")?;
        *bitmap |= 0xC0;
        for v in values {
            let Some(&(off, width, bit)) = place.get(&v.tag) else {
                return Err("PST table property lacks a column".into());
            };
            if crate::prop::fixed_size(v.tag as u16).is_some_and(|n| n <= 8) {
                if v.bytes.len() > width {
                    return Err("PST fixed value has the wrong width".into());
                }
                set(&mut row, off, &v.bytes)?;
            } else {
                set(&mut row, off, &b.value(&v.bytes)?.to_le_bytes())?;
            }
            let bitmap = row.get_mut(at.saturating_add(bit / 8)).ok_or("PST bitmap is out of bounds")?;
            *bitmap |= 0x80 >> (bit % 8);
        }
        matrix.push(row);
    }
    let records: Vec<_> = row_index.into_iter().map(|(id, i)| [id.to_le_bytes(), i.to_le_bytes()].concat()).collect();
    b.heap.bth_into(index, 4, 4, &records)?;
    let bytes = matrix.len().saturating_mul(row_size);
    let data = if matrix.is_empty() {
        0
    } else if bytes <= 3580 {
        b.heap.alloc(matrix.concat())?
    } else {
        let mut blocks: Vec<Vec<u8>> = matrix.chunks(DATA_MAX.checked_div(row_size).ok_or("PST row too wide")?.max(1)).map(|g| g.concat()).collect();
        let full = blocks.len().saturating_sub(1);
        for block in blocks.iter_mut().take(full) {
            block.resize(DATA_MAX, 0);
        }
        b.stream(blocks)?
    };
    let mut info = vec![0x7C, cols.len() as u8];
    for end in ends.iter().copied().chain(std::iter::once(row_size)) {
        info.extend_from_slice(&(end as u16).to_le_bytes());
    }
    info.extend_from_slice(&index.to_le_bytes());
    info.extend_from_slice(&data.to_le_bytes());
    info.extend_from_slice(&0u32.to_le_bytes());
    for (tag, (off, width, bit)) in place {
        info.extend_from_slice(&tag.to_le_bytes());
        info.extend_from_slice(&(off as u16).to_le_bytes());
        info.push(width as u8);
        info.push(bit as u8);
    }
    b.heap.replace(root, info)?;
    Ok(Node { nid, parent: 0, blocks: b.heap.finish(0x7C, root)?, subnodes: b.subs, reuse: None })
}

/// A new Unicode PST, written to an empty seekable destination.
pub struct Writer<W> {
    out: W,
    pos: u64,
    next_block: u64,
    next_page: u64,
    blocks: BTreeMap<u64, (u64, u16)>,
    nodes: BTreeMap<u32, (u64, u64, u32)>,
    maps: Vec<Vec<u8>>,
    last_nid: [u32; 32],
}
impl<W: Write + Seek> Writer<W> {
    pub fn new(mut out: W) -> Result<Self> {
        if io(out.seek(SeekFrom::End(0)))? != 0 {
            return Err("PST writer requires an empty file".into());
        }
        io(out.write_all(&vec![0u8; AMAP_START as usize]))?;
        let mut last_nid = [0x400; 32];
        set_u32(&mut last_nid, 3, 0x4000)?;
        set_u32(&mut last_nid, 4, 0x10000)?;
        set_u32(&mut last_nid, 8, 0x8000)?;
        Ok(Self { out, pos: AMAP_START, next_block: 4, next_page: 4, blocks: BTreeMap::new(), nodes: BTreeMap::new(), maps: Vec::new(), last_nid })
    }
    fn zeros(&mut self, count: u64) -> Result<()> {
        let end = checked_end(self.pos, count)?;
        let zero = [0u8; 8192];
        while self.pos < end {
            let len = end.saturating_sub(self.pos).min(8192) as usize;
            io(self.out.write_all(zero.get(..len).ok_or("PST zero buffer error")?))?;
            self.pos = self.pos.saturating_add(len as u64);
        }
        Ok(())
    }
    fn region(&mut self) -> Result<()> {
        let index = self.maps.len() as u64;
        let base = AMAP_START.saturating_add(index.saturating_mul(AMAP_SPAN));
        // finish() materializes the complete allocation region, even when only partly used.
        checked_end(base, AMAP_SPAN)?;
        self.zeros(base.saturating_sub(self.pos))?;
        let reserved = 512u64
            .saturating_add(if index.is_multiple_of(8) { 512 } else { 0 })
            .saturating_add(if index >= 128 && index.saturating_sub(128).is_multiple_of(496) { 512 } else { 0 });
        let mut map = vec![0u8; 496];
        for i in 0..reserved.div_ceil(512) as usize {
            *map.get_mut(i).ok_or("PST map range error")? = 0xFF;
        }
        self.maps.push(map);
        self.zeros(reserved)
    }
    fn allocate(&mut self, size: u64, alignment: u64) -> Result<u64> {
        if size > 8192 {
            return Err("PST block exceeds 8192 bytes".into());
        }
        loop {
            if self.maps.is_empty() {
                self.region()?;
            }
            let end = AMAP_START.saturating_add((self.maps.len() as u64).saturating_mul(AMAP_SPAN));
            let start = self.pos.div_ceil(alignment).saturating_mul(alignment);
            let allocation_end = checked_end(start, size)?;
            if allocation_end > end {
                self.region()?;
                continue;
            }
            self.zeros(start.saturating_sub(self.pos))?;
            let base = end.saturating_sub(AMAP_SPAN);
            let first = start.saturating_sub(base) / 64;
            let map = self.maps.last_mut().ok_or("PST map missing")?;
            for slot in first..first.saturating_add(size.div_ceil(64)) {
                let byte = map.get_mut((slot / 8) as usize).ok_or("PST map bit is out of bounds")?;
                *byte |= 0x80 >> (slot % 8);
            }
            return Ok(start);
        }
    }
    fn block(&mut self, data: &[u8], internal: bool) -> Result<u64> {
        if data.len() > DATA_MAX {
            return Err("PST data block exceeds 8176 bytes".into());
        }
        let size = (data.len() as u64).saturating_add(16).div_ceil(64).saturating_mul(64);
        let ib = self.allocate(size, 64)?;
        let bid = self.next_block | if internal { 2 } else { 0 };
        self.next_block = self.next_block.checked_add(4).ok_or("PST BID overflow")?;
        let mut bytes = data.to_vec();
        bytes.resize(size.saturating_sub(16) as usize, 0);
        bytes.extend_from_slice(&(data.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&signature(ib, bid).to_le_bytes());
        bytes.extend_from_slice(&crc32(data).to_le_bytes());
        bytes.extend_from_slice(&bid.to_le_bytes());
        io(self.out.write_all(&bytes))?;
        self.pos = self.pos.saturating_add(size);
        self.blocks.insert(bid, (ib, data.len() as u16));
        Ok(bid)
    }
    fn data_tree(&mut self, blocks: &[Vec<u8>]) -> Result<u64> {
        if blocks.is_empty() {
            return Ok(0);
        }
        if blocks.len() == 1 {
            return self.block(blocks.first().ok_or("PST block missing")?, false);
        }
        if blocks.len() > 1021usize.saturating_mul(1021) {
            return Err("PST data tree is too large".into());
        }
        if blocks.iter().take(blocks.len().saturating_sub(1)).any(|block| block.len() != DATA_MAX) {
            return Err("PST data tree has a short non-final block".into());
        }
        let mut roots = Vec::new();
        for group in blocks.chunks(1021) {
            let total: usize = group.iter().map(Vec::len).sum();
            let mut xb = vec![1, 1];
            xb.extend_from_slice(&(group.len() as u16).to_le_bytes());
            xb.extend_from_slice(&small(total)?.to_le_bytes());
            for data in group {
                xb.extend_from_slice(&self.block(data, false)?.to_le_bytes());
            }
            roots.push((self.block(&xb, true)?, total));
        }
        if roots.len() == 1 {
            return Ok(roots.first().ok_or("PST root missing")?.0);
        }
        let mut xx = vec![1, 2];
        xx.extend_from_slice(&(roots.len() as u16).to_le_bytes());
        xx.extend_from_slice(&small(roots.iter().map(|r| r.1).sum())?.to_le_bytes());
        for (bid, _) in roots {
            xx.extend_from_slice(&bid.to_le_bytes());
        }
        self.block(&xx, true)
    }
    fn subnodes(&mut self, nodes: &[Node], depth: u8) -> Result<u64> {
        if nodes.is_empty() {
            return Ok(0);
        }
        if depth > 16 || nodes.len() > MAX_NODES {
            return Err("PST subnode limit exceeded".into());
        }
        let mut sorted: Vec<_> = nodes.iter().collect();
        sorted.sort_by_key(|n| n.nid);
        let mut leaves = Vec::new();
        let mut prev = None;
        for group in sorted.chunks(340) {
            let mut block = vec![2, 0];
            block.extend_from_slice(&(group.len() as u16).to_le_bytes());
            block.extend_from_slice(&[0; 4]);
            for node in group {
                if node.reuse.is_some() {
                    return Err("existing PST blocks cannot be exported without loading their content".into());
                }
                let last = self.last_nid.get_mut((node.nid & 31) as usize).ok_or("PST subnode type missing")?;
                *last = (*last).max(node.nid >> 5);
                if prev == Some(node.nid) {
                    return Err("duplicate PST subnode".into());
                }
                prev = Some(node.nid);
                let data = self.data_tree(&node.blocks)?;
                let sub = self.subnodes(&node.subnodes, depth.saturating_add(1))?;
                block.extend_from_slice(&u64::from(node.nid).to_le_bytes());
                block.extend_from_slice(&data.to_le_bytes());
                block.extend_from_slice(&sub.to_le_bytes());
            }
            leaves.push((group.first().ok_or("empty PST SLBLOCK")?.nid, self.block(&block, true)?));
        }
        if leaves.len() == 1 {
            return Ok(leaves.first().ok_or("PST subnode leaf missing")?.1);
        }
        if leaves.len() > 510 {
            return Err("too many PST subnode leaves".into());
        }
        let mut block = vec![2, 1];
        block.extend_from_slice(&(leaves.len() as u16).to_le_bytes());
        block.extend_from_slice(&[0; 4]);
        for (nid, bid) in leaves {
            block.extend_from_slice(&u64::from(nid).to_le_bytes());
            block.extend_from_slice(&bid.to_le_bytes());
        }
        self.block(&block, true)
    }
    pub fn add(&mut self, node: Node) -> Result<()> {
        if node.reuse.is_some() {
            return Err("existing PST blocks cannot be copied into a different file".into());
        }
        if self.nodes.len() >= MAX_NODES || self.nodes.contains_key(&node.nid) {
            return Err("PST node limit exceeded or duplicate node ID".into());
        }
        let data = self.data_tree(&node.blocks)?;
        let subs = self.subnodes(&node.subnodes, 0)?;
        let last = self.last_nid.get_mut((node.nid & 31) as usize).ok_or("PST node type missing")?;
        *last = (*last).max(node.nid >> 5);
        self.nodes.insert(node.nid, (data, subs, node.parent));
        Ok(())
    }
    fn page(&mut self, kind: u8, depth: u8, width: usize, entries: &[(u64, Vec<u8>)]) -> Result<(u64, u64)> {
        let ib = self.allocate(512, 512)?;
        let bid = self.next_page;
        self.next_page = self.next_page.saturating_add(4);
        let mut page = Vec::new();
        for (_, e) in entries {
            if e.len() > width {
                return Err("PST B-tree entry too wide".into());
            }
            page.extend_from_slice(e);
            page.resize(page.len().saturating_add(width.saturating_sub(e.len())), 0);
        }
        if page.len() > 488 {
            return Err("PST B-tree page overflow".into());
        }
        page.resize(488, 0);
        let capacity = 488usize.checked_div(width).filter(|n| *n > 0).ok_or("invalid PST B-tree entry width")?;
        page.extend_from_slice(&[entries.len() as u8, capacity as u8, width as u8, depth]);
        page.extend_from_slice(&[0; 4]);
        let crc = crc32(&page);
        page.extend_from_slice(&[kind, kind]);
        page.extend_from_slice(&signature(ib, bid).to_le_bytes());
        page.extend_from_slice(&crc.to_le_bytes());
        page.extend_from_slice(&bid.to_le_bytes());
        io(self.out.write_all(&page))?;
        self.pos = self.pos.saturating_add(512);
        Ok((bid, ib))
    }
    fn btree(&mut self, kind: u8, mut entries: Vec<(u64, Vec<u8>)>, mut width: usize) -> Result<(u64, u64)> {
        let mut depth = 0u8;
        loop {
            let capacity = 488usize.checked_div(width).filter(|n| *n > 0).ok_or("invalid PST B-tree entry width")?;
            if entries.len() <= capacity {
                return self.page(kind, depth, width, &entries);
            }
            let mut next = Vec::new();
            for group in entries.chunks(capacity) {
                let (bid, ib) = self.page(kind, depth, width, group)?;
                let key = group.first().ok_or("PST B-tree group missing")?.0;
                next.push((key, [key.to_le_bytes(), bid.to_le_bytes(), ib.to_le_bytes()].concat()));
            }
            entries = next;
            width = 24;
            depth = depth.checked_add(1).ok_or("PST B-tree depth overflow")?;
        }
    }
    fn map_page(&mut self, offset: u64, kind: u8, bytes: &[u8]) -> Result<()> {
        let mut page = bytes.to_vec();
        page.resize(496, 0);
        let crc = crc32(&page);
        page.extend_from_slice(&[kind, kind]);
        page.extend_from_slice(&(if kind == 0x86 { signature(offset, offset) } else { 0 }).to_le_bytes());
        page.extend_from_slice(&crc.to_le_bytes());
        page.extend_from_slice(&offset.to_le_bytes());
        io(self.out.seek(SeekFrom::Start(offset)))?;
        io(self.out.write_all(&page))
    }
    pub fn finish(mut self) -> Result<u64> {
        if !self.nodes.contains_key(&0x21) || !self.nodes.contains_key(&0x122) || !self.nodes.contains_key(&0x61) {
            return Err("PST store, root or named properties node missing".into());
        }
        let nbt: Vec<_> = self
            .nodes
            .iter()
            .map(|(&nid, &(data, sub, parent))| {
                (
                    u64::from(nid),
                    [u64::from(nid).to_le_bytes().to_vec(), data.to_le_bytes().to_vec(), sub.to_le_bytes().to_vec(), parent.to_le_bytes().to_vec()]
                        .concat(),
                )
            })
            .collect();
        let nbt = self.btree(0x81, nbt, 32)?;
        let bbt: Vec<_> = self
            .blocks
            .iter()
            .map(|(&bid, &(ib, len))| {
                (bid, [bid.to_le_bytes().to_vec(), ib.to_le_bytes().to_vec(), len.to_le_bytes().to_vec(), 2u16.to_le_bytes().to_vec()].concat())
            })
            .collect();
        let bbt = self.btree(0x80, bbt, 24)?;
        let eof = AMAP_START.saturating_add((self.maps.len() as u64).saturating_mul(AMAP_SPAN));
        self.zeros(eof.saturating_sub(self.pos))?;
        let maps = std::mem::take(&mut self.maps);
        let mut free = 0u64;
        let mut density = Vec::new();
        for (i, map) in maps.iter().enumerate() {
            let base = AMAP_START.saturating_add((i as u64).saturating_mul(AMAP_SPAN));
            self.map_page(base, 0x84, map)?;
            if i.is_multiple_of(8) {
                self.map_page(base.saturating_add(512), 0x83, &[0xFF; 496])?;
            }
            if i >= 128 && i.saturating_sub(128).is_multiple_of(496) {
                self.map_page(base.saturating_add(1024), 0x82, &[0xFF; 496])?;
            }
            let slots: u32 = map.iter().map(|b| b.count_zeros()).sum();
            free = free.saturating_add(u64::from(slots).saturating_mul(64));
            density.push((slots, i as u32));
        }
        density.sort_by(|a, b| b.cmp(a));
        density.truncate(119);
        let mut dl = vec![1, density.len() as u8, 0, 0];
        dl.extend_from_slice(&density.first().map_or(0, |r| r.1).to_le_bytes());
        for (slots, index) in density {
            dl.extend_from_slice(&(index | (slots << 20)).to_le_bytes());
        }
        self.map_page(0x4200, 0x86, &dl)?;
        let mut h = vec![0u8; 564];
        set(&mut h, 0, b"!BDN")?;
        set(&mut h, 8, b"SM")?;
        set(&mut h, 10, &23u16.to_le_bytes())?;
        set(&mut h, 12, &19u16.to_le_bytes())?;
        set(&mut h, 14, &[1, 1])?;
        set(&mut h, 32, &self.next_page.to_le_bytes())?;
        set(&mut h, 40, &1u32.to_le_bytes())?;
        for (i, value) in self.last_nid.iter().enumerate() {
            set(&mut h, 44usize.saturating_add(i.saturating_mul(4)), &value.to_le_bytes())?;
        }
        set(&mut h, 184, &eof.to_le_bytes())?;
        set(&mut h, 192, &eof.saturating_sub(AMAP_SPAN).to_le_bytes())?;
        set(&mut h, 200, &free.to_le_bytes())?;
        set(&mut h, 216, &nbt.0.to_le_bytes())?;
        set(&mut h, 224, &nbt.1.to_le_bytes())?;
        set(&mut h, 232, &bbt.0.to_le_bytes())?;
        set(&mut h, 240, &bbt.1.to_le_bytes())?;
        set(&mut h, 248, &[2])?;
        set(&mut h, 256, &[0xFF; 256])?;
        set(&mut h, 512, &[0x80, 0, 0, 0])?;
        set(&mut h, 516, &self.next_block.to_le_bytes())?;
        let full = crc32(h.get(8..524).ok_or("PST header CRC range")?);
        set(&mut h, 524, &full.to_le_bytes())?;
        let partial = crc32(h.get(8..479).ok_or("PST partial CRC range")?);
        set(&mut h, 4, &partial.to_le_bytes())?;
        io(self.out.seek(SeekFrom::Start(0)))?;
        io(self.out.write_all(&h))?;
        io(self.out.flush())?;
        Ok(eof)
    }
}
fn set_u32(out: &mut [u32], at: usize, v: u32) -> Result<()> {
    *out.get_mut(at).ok_or("PST index missing")? = v;
    Ok(())
}

pub fn entry_id(key: &[u8; 16], nid: u32) -> Vec<u8> {
    [vec![0u8; 4], key.to_vec(), nid.to_le_bytes().to_vec()].concat()
}

pub const HIERARCHY_COLUMNS: &[u32] = &[
    0x0E30_0003,
    0x0E30_0102,
    0x0E33_0014,
    0x0E34_0102,
    0x0E38_0003,
    0x3001_001F,
    0x3602_0003,
    0x3603_0003,
    0x360A_000B,
    0x3613_001F,
    0x6635_0003,
    0x6636_0003,
];
pub const CONTENTS_COLUMNS: &[u32] = &[
    0x0017_0003,
    0x001A_001F,
    0x0036_0003,
    0x0037_001F,
    0x0039_0040,
    0x0042_001F,
    0x0057_000B,
    0x0058_000B,
    0x0070_001F,
    0x0071_0102,
    0x0E03_001F,
    0x0E04_001F,
    0x0E06_0040,
    0x0E07_0003,
    0x0E08_0003,
    0x0E17_0003,
    0x0E30_0003,
    0x0E30_0102,
    0x0E33_0014,
    0x0E34_0102,
    0x0E38_0003,
    0x0E3C_0102,
    0x0E3D_0102,
    0x1097_0003,
    0x3008_0040,
    0x3013_0102,
    0x65C6_0003,
];
pub const ASSOC_COLUMNS: &[u32] = &[
    0x001A_001F,
    0x0E07_0003,
    0x0E17_0003,
    0x3001_001F,
    0x3008_0040,
    0x6800_001F,
    0x6803_000B,
    0x6805_1003,
    0x682F_001F,
    0x7003_0003,
    0x7004_0102,
    0x7005_0102,
    0x7006_001F,
    0x7007_0003,
];
// Keep both address properties in the first CEB byte for recipient-reader interoperability.
// TCOLDESC remains sorted by tag; this order assigns the independent iBit values.
pub const RECIPIENT_COLUMNS: &[u32] = &[
    0x0C15_0003,
    0x3003_001F,
    0x39FE_001F,
    0x0FFF_0102,
    0x3001_001F,
    0x3002_001F,
    0x0E0F_000B,
    0x300B_0102,
    0x0FF9_0102,
    0x0FFE_0003,
    0x3900_0003,
    0x39FF_001F,
    0x3A40_000B,
    0x5FFD_0003,
    0x5FFF_0003,
];
pub const ATTACHMENT_COLUMNS: &[u32] = &[0x0E20_0003, 0x0E21_0003, 0x3001_001F, 0x3704_001F, 0x3705_0003, 0x370B_0003];
pub const SEARCH_COLUMNS: &[u32] = &[
    0x0017_0003,
    0x001A_001F,
    0x0036_0003,
    0x0037_001F,
    0x0042_001F,
    0x0057_000B,
    0x0058_000B,
    0x0E03_001F,
    0x0E04_001F,
    0x0E05_001F,
    0x0E06_0040,
    0x0E07_0003,
    0x0E08_0003,
    0x0E17_0003,
    0x0E2A_000B,
    0x3008_0040,
    0x67F1_0003,
];

#[cfg(test)]
#[path = "writer_limits_tests.rs"]
mod limits_tests;

#[path = "update.rs"]
pub mod update;
