// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Unicode NDB copy-on-write updates, from [MS-PST] 2.6.1.
//! Data and index pages are written only into previously free space. Infrastructure changes
//! are returned to the caller, which MUST journal and durably commit them before reporting success.

use super::*;
use crate::bytes::{u16_at, u32_at, u64_at};
use crate::header::{Bref, Header};
use std::collections::{BTreeSet, HashMap};
use std::io::Read;

#[path = "compact.rs"]
mod compact;

#[cfg(test)]
#[path = "update_tests.rs"]
mod tests;

fn err<T>(v: crate::Result<T>) -> Result<T> {
    v.map_err(|e| e.to_string())
}
fn u64le(b: &[u8], at: usize) -> Result<u64> {
    err(u64_at(b, at))
}
fn u32le(b: &[u8], at: usize) -> Result<u32> {
    err(u32_at(b, at))
}
fn u16le(b: &[u8], at: usize) -> Result<u16> {
    err(u16_at(b, at))
}

#[derive(Clone)]
struct Page {
    bref: Bref,
    level: u8,
    entries: Vec<Vec<u8>>,
    dirty: bool,
}
impl Page {
    fn key(&self) -> Result<u64> {
        self.entries.first().map_or(Ok(0), |e| u64le(e, 0))
    }
}

/// One infrastructure page and its before/after images, for a write-ahead undo journal.
pub struct Infrastructure {
    pub offset: u64,
    pub before: Vec<u8>,
    pub after: Vec<u8>,
}
pub struct Commit {
    pub old_len: u64,
    pub new_len: u64,
    pub pages: Vec<Infrastructure>,
    pub bytes_read: u64,
    pub bytes_written: u64,
}

/// A single bounded transaction. Dropping before committing leaves the old header, maps,
/// nodes and blocks usable; the caller truncates any uncommitted extension to `old_len`.
pub struct Update<W> {
    out: W,
    header: Vec<u8>,
    old_len: u64,
    eof: u64,
    allocation_limit: u64,
    nbt: Bref,
    bbt: Bref,
    next_block: u64,
    next_page: u64,
    temporary: u64,
    pages: HashMap<(u8, u64), Page>,
    maps: BTreeMap<u64, (Vec<u8>, Vec<u8>)>,
    freed: Vec<(u64, u64)>,
    map_index: u64,
    candidates: Vec<u64>,
    scan: BTreeMap<u64, usize>,
    read: u64,
    written: u64,
    operations: usize,
}

impl<W: Read + Write + Seek> Update<W> {
    /// Borrow the transaction handle to read retained, previously committed content. The
    /// caller must not write or change its length; the old infrastructure stays intact.
    pub fn reader(&mut self) -> &mut W {
        &mut self.out
    }
    pub fn open(mut out: W) -> Result<Self> {
        let old_len = io(out.seek(SeekFrom::End(0)))?;
        let mut header = vec![0; 564];
        io(out.seek(SeekFrom::Start(0)))?;
        io(out.read_exact(&mut header))?;
        let h = err(Header::parse(&header))?;
        if h.version != 23
            || h.encryption != crate::Encryption::None
            || header.get(248) != Some(&2)
            || old_len != h.file_eof
            || !(AMAP_START + AMAP_SPAN..=MAX_FILE_BYTES).contains(&old_len)
            || !old_len.saturating_sub(AMAP_START).is_multiple_of(AMAP_SPAN)
        {
            return Err("PST is not a clean, supported MailCraft Unicode store".into());
        }
        let last_map = (old_len.saturating_sub(AMAP_START) / AMAP_SPAN).saturating_sub(1);
        let mut dlist = vec![0; 512];
        io(out.seek(SeekFrom::Start(0x4200)))?;
        io(out.read_exact(&mut dlist))?;
        if dlist.get(496..498) != Some(&[0x86, 0x86]) || crc32(dlist.get(..496).ok_or("PST DList too short")?) != u32le(&dlist, 500)? {
            return Err("damaged PST allocation density list".into());
        }
        let mut choices = Vec::new();
        for i in 0..dlist.get(1).copied().unwrap_or(0).min(119) as usize {
            let e = u32le(&dlist, 8usize.saturating_add(i.saturating_mul(4)))?;
            let index = u64::from(e & 0xFFFFF);
            if index <= last_map && e >> 20 > 0 {
                choices.push((e >> 20, index));
            }
        }
        choices.sort();
        let mut candidates: Vec<_> = choices.into_iter().map(|(_, i)| i).collect();
        if !candidates.contains(&last_map) {
            candidates.insert(0, last_map);
        }
        let map_index = candidates.pop().unwrap_or(last_map);
        let next_block = u64le(&header, 516)?;
        let next_page = u64le(&header, 32)?;
        if next_block < 4 || next_page < 4 || next_block & 3 != 0 || next_page & 3 != 0 {
            return Err("invalid PST allocation counters".into());
        }
        Ok(Self {
            out,
            header,
            old_len,
            eof: old_len,
            allocation_limit: MAX_FILE_BYTES,
            nbt: h.nbt,
            bbt: h.bbt,
            next_block,
            next_page,
            temporary: 1 << 63,
            pages: HashMap::new(),
            maps: BTreeMap::new(),
            freed: Vec::new(),
            map_index,
            candidates,
            scan: BTreeMap::new(),
            read: 1076,
            written: 0,
            operations: 0,
        })
    }
    fn read_at(&mut self, at: u64, len: usize) -> Result<Vec<u8>> {
        if at.checked_add(len as u64).is_none_or(|end| end > self.eof) {
            return Err("PST read outside file".into());
        }
        let mut bytes = vec![0; len];
        io(self.out.seek(SeekFrom::Start(at)))?;
        io(self.out.read_exact(&mut bytes))?;
        self.read = self.read.saturating_add(len as u64);
        Ok(bytes)
    }
    fn write_at(&mut self, at: u64, bytes: &[u8]) -> Result<()> {
        checked_end(at, bytes.len() as u64)?;
        io(self.out.seek(SeekFrom::Start(at)))?;
        io(self.out.write_all(bytes))?;
        self.written = self.written.saturating_add(bytes.len() as u64);
        Ok(())
    }
    fn page(&mut self, kind: u8, bref: Bref, level: Option<u8>) -> Result<Page> {
        if let Some(p) = self.pages.get(&(kind, bref.ib)) {
            if level.is_some_and(|v| v != p.level) {
                return Err("PST B-tree level mismatch".into());
            }
            return Ok(p.clone());
        }
        if !bref.ib.is_multiple_of(512) || bref.ib < AMAP_START {
            return Err("invalid PST B-tree address".into());
        }
        let b = self.read_at(bref.ib, 512)?;
        let depth = *b.get(491).ok_or("PST page missing level")?;
        let width = *b.get(490).ok_or("PST page missing width")? as usize;
        let count = *b.get(488).ok_or("PST page missing count")? as usize;
        let expected_width = if depth == 0 && kind == 0x81 { 32 } else { 24 };
        if depth > 8
            || (depth > 0 && count == 0)
            || level.is_some_and(|v| v != depth)
            || width != expected_width
            || count > 488usize.checked_div(width).ok_or("invalid PST entry width")?
            || b.get(496..498) != Some(&[kind, kind])
            || u64le(&b, 504)? != bref.bid
            || u16le(&b, 498)? != signature(bref.ib, bref.bid)
            || crc32(b.get(..496).ok_or("PST page too short")?) != u32le(&b, 500)?
        {
            return Err("damaged PST B-tree page".into());
        }
        let mut entries = Vec::with_capacity(count);
        let mut prev = None;
        for e in b.get(..count.saturating_mul(width)).ok_or("PST entries outside page")?.chunks_exact(width) {
            let k = u64le(e, 0)?;
            if prev.is_some_and(|p| p >= k) {
                return Err("PST B-tree keys out of order".into());
            }
            prev = Some(k);
            entries.push(e.to_vec());
        }
        Ok(Page { bref, level: depth, entries, dirty: false })
    }
    fn root(&self, kind: u8) -> Bref {
        if kind == 0x81 { self.nbt } else { self.bbt }
    }
    fn find(&mut self, kind: u8, key: u64) -> Result<Option<Vec<u8>>> {
        let mut bref = self.root(kind);
        let mut level = None;
        for _ in 0..9 {
            let p = self.page(kind, bref, level)?;
            if p.level == 0 {
                return Ok(p.entries.iter().find(|e| u64le(e, 0).ok() == Some(key)).cloned());
            }
            let at = p.entries.partition_point(|e| u64le(e, 0).is_ok_and(|k| k <= key)).saturating_sub(1);
            let Some(e) = p.entries.get(at) else { return Ok(None) };
            bref = Bref { bid: u64le(e, 8)?, ib: u64le(e, 16)? };
            level = p.level.checked_sub(1);
        }
        Err("PST B-tree exceeds depth limit".into())
    }
    fn new_page(&mut self, kind: u8, level: u8, entries: Vec<Vec<u8>>) -> Result<Page> {
        self.temporary = self.temporary.checked_add(512).ok_or("PST temporary page overflow")?;
        let p = Page { bref: Bref { bid: 0, ib: self.temporary }, level, entries, dirty: true };
        self.pages.insert((kind, p.bref.ib), p.clone());
        Ok(p)
    }
    fn branch(p: &Page) -> Result<Vec<u8>> {
        Ok([p.key()?.to_le_bytes(), p.bref.bid.to_le_bytes(), p.bref.ib.to_le_bytes()].concat())
    }
    fn edit(&mut self, kind: u8, bref: Bref, level: Option<u8>, key: u64, value: Option<Vec<u8>>) -> Result<Vec<Page>> {
        let mut p = self.page(kind, bref, level)?;
        if p.level == 0 {
            let at = p.entries.partition_point(|e| u64le(e, 0).is_ok_and(|k| k < key));
            let found = p.entries.get(at).is_some_and(|e| u64le(e, 0).ok() == Some(key));
            if found {
                if value.as_ref() == p.entries.get(at) {
                    return Ok(vec![p]);
                }
                p.entries.remove(at);
            } else if value.is_none() {
                return Ok(vec![p]);
            }
            if let Some(v) = value {
                p.entries.insert(at, v);
            }
        } else {
            let at = p.entries.partition_point(|e| u64le(e, 0).is_ok_and(|k| k <= key)).saturating_sub(1);
            let e = p.entries.get(at).ok_or("empty internal PST page")?;
            let child = Bref { bid: u64le(e, 8)?, ib: u64le(e, 16)? };
            let children = self.edit(kind, child, p.level.checked_sub(1), key, value)?;
            for empty in children.iter().filter(|p| p.entries.is_empty() && p.bref.ib < 1 << 63) {
                self.freed.push((empty.bref.ib, 512));
            }
            let branches = children.iter().filter(|p| !p.entries.is_empty()).map(Self::branch).collect::<Result<Vec<_>>>()?;
            p.entries.splice(at..at.saturating_add(1), branches);
        }
        p.dirty = true;
        let width = if p.level == 0 && kind == 0x81 { 32 } else { 24 };
        let mut result = Vec::new();
        if p.entries.len() > 488usize.checked_div(width).ok_or("invalid PST entry width")? {
            let other = p.entries.split_off(p.entries.len() / 2);
            result.push(self.new_page(kind, p.level, other)?);
        }
        self.pages.insert((kind, p.bref.ib), p.clone());
        result.insert(0, p);
        if self.pages.len() > 250_000 {
            return Err("PST transaction has too many index pages".into());
        }
        Ok(result)
    }
    fn tree_set(&mut self, kind: u8, key: u64, value: Option<Vec<u8>>) -> Result<()> {
        self.operations = self.operations.saturating_add(1);
        if self.operations > 16_000_000 {
            return Err("PST transaction operation limit".into());
        }
        let roots = self.edit(kind, self.root(kind), None, key, value)?;
        let mut root = if roots.len() == 1 {
            roots.first().ok_or("missing PST root")?.clone()
        } else {
            let level = roots.first().ok_or("missing PST root")?.level.checked_add(1).filter(|v| *v <= 8).ok_or("PST index too deep")?;
            self.new_page(kind, level, roots.iter().map(Self::branch).collect::<Result<_>>()?)?
        };
        if root.entries.is_empty() && root.level > 0 {
            if root.bref.ib < 1 << 63 {
                self.freed.push((root.bref.ib, 512));
            }
            root = self.new_page(kind, 0, Vec::new())?;
        }
        if kind == 0x81 {
            self.nbt = root.bref;
        } else {
            self.bbt = root.bref;
        }
        Ok(())
    }
    fn map(&mut self, index: u64) -> Result<&mut Vec<u8>> {
        let base = AMAP_START.checked_add(index.checked_mul(AMAP_SPAN).ok_or("PST map overflow")?).ok_or("PST map overflow")?;
        if !self.maps.contains_key(&index) {
            let bytes = if base < self.old_len {
                let b = self.read_at(base, 512)?;
                if b.get(496..498) != Some(&[0x84, 0x84])
                    || u64le(&b, 504)? != base
                    || crc32(b.get(..496).ok_or("PST map too short")?) != u32le(&b, 500)?
                {
                    return Err("damaged PST allocation map".into());
                }
                b
            } else {
                vec![0; 512]
            };
            let mut after = bytes.get(..496).ok_or("PST map too short")?.to_vec();
            let reserved = 1usize
                .saturating_add(usize::from(index.is_multiple_of(8)))
                .saturating_add(usize::from(index >= 128 && index.saturating_sub(128).is_multiple_of(496)));
            if base >= self.old_len {
                for b in after.iter_mut().take(reserved) {
                    *b = 0xFF;
                }
            } else if after.iter().take(reserved).any(|b| *b != 0xFF) {
                return Err("PST allocation map does not reserve its infrastructure pages".into());
            }
            self.maps.insert(index, (bytes, after));
        }
        Ok(&mut self.maps.get_mut(&index).ok_or("PST map missing")?.1)
    }
    fn allocate(&mut self, bytes: u64, align: u64) -> Result<u64> {
        let slots = bytes.div_ceil(64) as usize;
        for _ in 0..(MAX_FILE_BYTES / AMAP_SPAN + 1) {
            let index = self.map_index;
            let base = AMAP_START.saturating_add(index.saturating_mul(AMAP_SPAN));
            let end = checked_end(base, AMAP_SPAN)?;
            if end > self.allocation_limit {
                return Err("PST maintenance allocation budget exhausted".into());
            }
            let mut first = self.scan.get(&index).copied().unwrap_or(0);
            let map = self.map(index)?;
            while first.saturating_add(slots) <= 3968 {
                if !base.saturating_add((first as u64).saturating_mul(64)).is_multiple_of(align) {
                    first = first.saturating_add(1);
                    continue;
                }
                let occupied = (first..first.saturating_add(slots)).find(|s| map.get(s / 8).is_none_or(|b| b & (0x80 >> (s % 8)) != 0));
                if let Some(used) = occupied {
                    first = used.saturating_add(1);
                    continue;
                }
                for s in first..first.saturating_add(slots) {
                    *map.get_mut(s / 8).ok_or("PST allocation outside map")? |= 0x80 >> (s % 8);
                }
                self.scan.insert(index, first.saturating_add(slots));
                self.eof = self.eof.max(end);
                return Ok(base.saturating_add((first as u64).saturating_mul(64)));
            }
            self.map_index = if let Some(next) = self.candidates.pop() { next } else { self.eof.saturating_sub(AMAP_START) / AMAP_SPAN };
        }
        Err("PST is full (32 GiB limit); compact it or use another file".into())
    }
    fn block_entry(&mut self, bid: u64) -> Result<Vec<u8>> {
        self.find(0x80, bid & !1)?.ok_or_else(|| "PST block not found".into())
    }
    fn block(&mut self, bid: u64) -> Result<Vec<u8>> {
        let e = self.block_entry(bid)?;
        let at = u64le(&e, 8)?;
        let cb = u16le(&e, 16)? as usize;
        if cb > DATA_MAX {
            return Err("PST block exceeds maximum".into());
        }
        let size = cb.saturating_add(16).div_ceil(64).saturating_mul(64);
        let b = self.read_at(at, size)?;
        let t = size.saturating_sub(16);
        if u16le(&b, t)? as usize != cb
            || u64le(&b, t.saturating_add(8))? & !1 != bid & !1
            || u16le(&b, t.saturating_add(2))? != signature(at, bid & !1)
            || crc32(b.get(..cb).ok_or("short PST block")?) != u32le(&b, t.saturating_add(4))?
        {
            return Err("damaged PST block".into());
        }
        Ok(b.get(..cb).ok_or("short PST block")?.to_vec())
    }
    fn reference(&mut self, bid: u64, add: bool, depth: usize) -> Result<()> {
        if bid == 0 {
            return Ok(());
        }
        if depth > 32 {
            return Err("PST reference tree too deep".into());
        }
        let mut e = self.block_entry(bid)?;
        let refs = u16le(&e, 18)?;
        if refs < 2 {
            return Err("PST live block has an invalid reference count".into());
        }
        let next = if add {
            refs.checked_add(1).ok_or("PST block reference overflow")?
        } else {
            refs.checked_sub(1).filter(|r| *r >= 1).ok_or("PST block reference underflow")?
        };
        if next == 1 {
            if bid & 2 != 0 {
                let b = self.block(bid)?;
                for child in Self::children(&b)? {
                    self.reference(child, false, depth.saturating_add(1))?;
                }
            }
            self.freed.push((u64le(&e, 8)?, u64::from(u16le(&e, 16)?).saturating_add(16).div_ceil(64).saturating_mul(64)));
            self.tree_set(0x80, bid & !1, None)?;
        } else {
            set(&mut e, 18, &next.to_le_bytes())?;
            self.tree_set(0x80, bid & !1, Some(e))?;
        }
        Ok(())
    }
    fn children(b: &[u8]) -> Result<Vec<u64>> {
        let count = u16le(b, 2)? as usize;
        if count > 1021 {
            return Err("PST internal block has too many entries".into());
        }
        let mut out = Vec::new();
        for i in 0..count {
            match (b.first(), b.get(1)) {
                (Some(1), Some(1 | 2)) => out.push(u64le(b, 8usize.saturating_add(i.saturating_mul(8)))?),
                (Some(2), Some(0)) => {
                    out.push(u64le(b, 16usize.saturating_add(i.saturating_mul(24)))?);
                    out.push(u64le(b, 24usize.saturating_add(i.saturating_mul(24)))?);
                }
                (Some(2), Some(1)) => out.push(u64le(b, 16usize.saturating_add(i.saturating_mul(16)))?),
                _ => return Err("PST internal block has invalid type".into()),
            }
        }
        Ok(out)
    }
    fn write_block(&mut self, data: &[u8], internal: bool) -> Result<u64> {
        if data.len() > DATA_MAX {
            return Err("PST data block exceeds 8176 bytes".into());
        }
        let size = data.len().saturating_add(16).div_ceil(64).saturating_mul(64);
        let at = self.allocate(size as u64, 64)?;
        let bid = self.next_block | if internal { 2 } else { 0 };
        self.next_block = self.next_block.checked_add(4).ok_or("PST BID overflow")?;
        let mut bytes = data.to_vec();
        bytes.resize(size.saturating_sub(16), 0);
        bytes.extend_from_slice(&(data.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&signature(at, bid).to_le_bytes());
        bytes.extend_from_slice(&crc32(data).to_le_bytes());
        bytes.extend_from_slice(&bid.to_le_bytes());
        self.write_at(at, &bytes)?;
        let e = [
            bid.to_le_bytes().to_vec(),
            at.to_le_bytes().to_vec(),
            (data.len() as u16).to_le_bytes().to_vec(),
            2u16.to_le_bytes().to_vec(),
            vec![0; 4],
        ]
        .concat();
        self.tree_set(0x80, bid, Some(e))?;
        Ok(bid)
    }
    fn data_ids(&mut self, bid: u64) -> Result<Vec<u64>> {
        if bid == 0 {
            return Ok(Vec::new());
        }
        if bid & 2 == 0 {
            return Ok(vec![bid]);
        }
        let b = self.block(bid)?;
        if b.first() != Some(&1) {
            return Err("PST data tree has invalid type".into());
        }
        let mut ids = Vec::new();
        match b.get(1) {
            Some(1) => ids = Self::children(&b)?,
            Some(2) => {
                for child in Self::children(&b)? {
                    let x = self.block(child)?;
                    if x.get(..2) != Some(&[1, 1]) {
                        return Err("PST XXBLOCK has invalid child".into());
                    }
                    ids.extend(Self::children(&x)?);
                }
            }
            _ => return Err("PST data tree has invalid level".into()),
        }
        if ids.len() > 1021 * 1021 || ids.iter().any(|bid| bid & 2 != 0) {
            return Err("PST data tree has too many or invalid blocks".into());
        }
        Ok(ids)
    }
    fn data_piece(&mut self, bytes: &[u8], old: Option<u64>) -> Result<u64> {
        if let Some(bid) = old {
            let e = self.block_entry(bid)?;
            if u16le(&e, 16)? as usize == bytes.len() && self.block(bid)? == bytes {
                self.reference(bid, true, 0)?;
                return Ok(bid);
            }
        }
        self.write_block(bytes, false)
    }
    fn data_tree(&mut self, blocks: &[Vec<u8>], old: u64) -> Result<u64> {
        if blocks.is_empty() {
            return Ok(0);
        }
        let old_ids = self.data_ids(old)?;
        if blocks.len() == 1 {
            return self.data_piece(blocks.first().ok_or("PST block missing")?, old_ids.first().copied());
        }
        if blocks.len() > 1021 * 1021 || blocks.iter().take(blocks.len().saturating_sub(1)).any(|b| b.len() != DATA_MAX) {
            return Err("invalid PST data tree".into());
        }
        let mut roots = Vec::new();
        for (group_index, group) in blocks.chunks(1021).enumerate() {
            let total = group.iter().map(Vec::len).sum::<usize>();
            let mut x = vec![1, 1];
            x.extend_from_slice(&(group.len() as u16).to_le_bytes());
            x.extend_from_slice(&small(total)?.to_le_bytes());
            for (i, b) in group.iter().enumerate() {
                x.extend_from_slice(&self.data_piece(b, old_ids.get(group_index.saturating_mul(1021).saturating_add(i)).copied())?.to_le_bytes());
            }
            roots.push((self.write_block(&x, true)?, total));
        }
        if roots.len() == 1 {
            return Ok(roots.first().ok_or("missing PST data root")?.0);
        }
        let mut x = vec![1, 2];
        x.extend_from_slice(&(roots.len() as u16).to_le_bytes());
        let total = roots.iter().try_fold(0usize, |n, r| n.checked_add(r.1)).ok_or("PST data tree length overflow")?;
        x.extend_from_slice(&small(total)?.to_le_bytes());
        for r in roots {
            x.extend_from_slice(&r.0.to_le_bytes());
        }
        self.write_block(&x, true)
    }
    fn sub_entries(&mut self, bid: u64) -> Result<BTreeMap<u32, (u64, u64)>> {
        let mut out = BTreeMap::new();
        if bid == 0 {
            return Ok(out);
        }
        let top = self.block(bid)?;
        let leaves = match top.get(..2) {
            Some([2, 0]) => vec![top],
            Some([2, 1]) => {
                let mut leaves = Vec::new();
                for child in Self::children(&top)? {
                    leaves.push(self.block(child)?);
                }
                leaves
            }
            _ => return Err("PST subnode tree has invalid type".into()),
        };
        for b in leaves {
            if b.get(..2) != Some(&[2, 0]) {
                return Err("PST subnode tree has invalid leaf".into());
            }
            for i in 0..u16le(&b, 2)? as usize {
                if out.len() >= MAX_NODES {
                    return Err("too many PST subnode entries".into());
                }
                let nid = u64le(&b, 8usize.saturating_add(i.saturating_mul(24)))?;
                let nid = u32::try_from(nid).map_err(|_| "invalid PST subnode NID")?;
                if out
                    .insert(nid, (u64le(&b, 16usize.saturating_add(i.saturating_mul(24)))?, u64le(&b, 24usize.saturating_add(i.saturating_mul(24)))?))
                    .is_some()
                {
                    return Err("duplicate PST subnode entry".into());
                }
            }
        }
        Ok(out)
    }
    fn roots(&mut self, node: &Node, depth: usize, old: (u64, u64)) -> Result<(u64, u64)> {
        if depth > 16 || node.subnodes.len() > MAX_NODES {
            return Err("PST subnode limits exceeded".into());
        }
        if let Some((data, subs)) = node.reuse {
            self.reference(data, true, 0)?;
            self.reference(subs, true, 0)?;
            return Ok((data, subs));
        }
        let data = self.data_tree(&node.blocks, old.0)?;
        let previous = self.sub_entries(old.1)?;
        let mut sorted: Vec<_> = node.subnodes.iter().collect();
        sorted.sort_by_key(|n| n.nid);
        let mut leaves = Vec::new();
        let mut seen = BTreeSet::new();
        for group in sorted.chunks(340) {
            let mut b = vec![2, 0];
            b.extend_from_slice(&(group.len() as u16).to_le_bytes());
            b.extend_from_slice(&[0; 4]);
            for n in group {
                if !seen.insert(n.nid) {
                    return Err("duplicate PST subnode".into());
                }
                let roots = self.roots(n, depth.saturating_add(1), previous.get(&n.nid).copied().unwrap_or((0, 0)))?;
                b.extend_from_slice(&u64::from(n.nid).to_le_bytes());
                b.extend_from_slice(&roots.0.to_le_bytes());
                b.extend_from_slice(&roots.1.to_le_bytes());
            }
            leaves.push((group.first().ok_or("empty PST subnode leaf")?.nid, self.write_block(&b, true)?));
        }
        let sub = if leaves.is_empty() {
            0
        } else if leaves.len() == 1 {
            leaves.first().ok_or("PST subnode missing")?.1
        } else {
            if leaves.len() > 510 {
                return Err("too many PST subnodes".into());
            }
            let mut b = vec![2, 1];
            b.extend_from_slice(&(leaves.len() as u16).to_le_bytes());
            b.extend_from_slice(&[0; 4]);
            for (nid, bid) in leaves {
                b.extend_from_slice(&u64::from(nid).to_le_bytes());
                b.extend_from_slice(&bid.to_le_bytes());
            }
            self.write_block(&b, true)?
        };
        Ok((data, sub))
    }
    pub fn contains(&mut self, nid: u32) -> Result<bool> {
        Ok(self.find(0x81, nid.into())?.is_some())
    }
    pub fn content_roots(&mut self, nid: u32) -> Result<(u64, u64)> {
        let e = self.find(0x81, nid.into())?.ok_or("PST content node is missing")?;
        Ok((u64le(&e, 8)?, u64le(&e, 16)?))
    }
    fn archive(&mut self, entry: &[u8]) -> Result<()> {
        let index = u32le(&self.header, 44 + 31 * 4)?.checked_add(1).filter(|i| *i < 1 << 27).ok_or("PST history node overflow")?;
        set(&mut self.header, 44 + 31 * 4, &index.to_le_bytes())?;
        let nid = (index << 5) | 31;
        let mut retained = entry.to_vec();
        set(&mut retained, 0, &u64::from(nid).to_le_bytes())?;
        set(&mut retained, 24, &0u32.to_le_bytes())?;
        self.tree_set(0x81, nid.into(), Some(retained))
    }
    /// Replace a node. `preserve` keeps its old roots as a hidden NDB node for Undo content;
    /// explicit compaction drops that history. It never copies any of the old payload.
    pub fn put(&mut self, node: Node, preserve: bool) -> Result<()> {
        let old = self.find(0x81, node.nid.into())?;
        let previous = old.as_ref().map(|e| Ok::<_, String>((u64le(e, 8)?, u64le(e, 16)?))).transpose()?.unwrap_or((0, 0));
        let (data, sub) = self.roots(&node, 0, previous)?;
        if let Some(e) = old {
            if preserve {
                self.archive(&e)?;
            } else {
                self.reference(u64le(&e, 8)?, false, 0)?;
                self.reference(u64le(&e, 16)?, false, 0)?;
            }
        }
        let e = [
            u64::from(node.nid).to_le_bytes().to_vec(),
            data.to_le_bytes().to_vec(),
            sub.to_le_bytes().to_vec(),
            node.parent.to_le_bytes().to_vec(),
            vec![0; 4],
        ]
        .concat();
        let at = 44usize.saturating_add(((node.nid & 31) as usize).saturating_mul(4));
        let last = u32le(&self.header, at)?.max(node.nid >> 5);
        set(&mut self.header, at, &last.to_le_bytes())?;
        self.tree_set(0x81, node.nid.into(), Some(e))
    }
    pub fn remove(&mut self, nid: u32, preserve: bool) -> Result<()> {
        let Some(e) = self.find(0x81, nid.into())? else { return Ok(()) };
        if preserve {
            // Keep immutable Undo roots as LTP data, never as an orphaned live message.
            self.archive(&e)?;
        } else {
            self.reference(u64le(&e, 8)?, false, 0)?;
            self.reference(u64le(&e, 16)?, false, 0)?;
        }
        self.tree_set(0x81, nid.into(), None)
    }
    /// Upgrade old working stores that retained deleted objects as normal-message NIDs.
    /// Transfer their roots to LTP history nodes without discarding Undo data.
    pub fn archive_unlisted_messages(&mut self, live: &BTreeSet<u32>) -> Result<usize> {
        let mut ids = Vec::new();
        let mut budget = MAX_NODES.saturating_mul(2);
        self.collect_ids(self.nbt, 0, &mut budget, &mut ids, 4)?;
        let mut archived = 0usize;
        for id in ids {
            if !live.contains(&id) {
                self.remove(id, true)?;
                archived = archived.saturating_add(1);
            }
        }
        Ok(archived)
    }
    fn collect_ids(&mut self, bref: Bref, depth: usize, budget: &mut usize, ids: &mut Vec<u32>, kind: u32) -> Result<()> {
        if depth > 16 || *budget == 0 {
            return Err("PST message index traversal exceeds its limit".into());
        }
        *budget = budget.saturating_sub(1);
        let page = self.page(0x81, bref, None)?;
        for e in page.entries {
            *budget = budget.checked_sub(1).ok_or("PST message index traversal exceeds its limit")?;
            if page.level == 0 {
                let id = u32le(&e, 0)?;
                if id & 31 == kind {
                    ids.push(id);
                }
            } else {
                self.collect_ids(Bref { bid: u64le(&e, 8)?, ib: u64le(&e, 16)? }, depth.saturating_add(1), budget, ids, kind)?;
            }
        }
        Ok(())
    }
    /// Copy unchanged PC values by reference. Only the containing heap and subnode table are
    /// read, not body streams, attachment payloads or MIME originals.
    pub fn patch_properties(&mut self, nid: u32, parent: u32, changes: &[Value], remove: &[u16]) -> Result<()> {
        self.patch(nid, parent, changes, remove, false).map(|_| ())
    }
    /// Update a message and recompute its logical native size without loading payload streams.
    pub fn patch_message_properties(&mut self, nid: u32, parent: u32, changes: &[Value], remove: &[u16]) -> Result<i32> {
        self.patch(nid, parent, changes, remove, true)?.ok_or_else(|| "PST message size missing".into())
    }
    fn retained_size(&mut self, roots: (u64, u64), depth: usize, budget: &mut usize) -> Result<u64> {
        if depth > 16 || *budget == 0 {
            return Err("PST message size traversal exceeds its limit".into());
        }
        *budget = budget.saturating_sub(1);
        let mut size = if roots.0 == 0 {
            0
        } else if roots.0 & 2 == 0 {
            u64::from(u16le(&self.block_entry(roots.0)?, 16)?)
        } else {
            let b = self.block(roots.0)?;
            if b.first() != Some(&1) {
                return Err("PST message data tree has invalid type".into());
            }
            u64::from(u32le(&b, 4)?)
        };
        for (_, sub) in self.sub_entries(roots.1)? {
            size = size.checked_add(self.retained_size(sub, depth.saturating_add(1), budget)?).ok_or("PST message size overflow")?;
        }
        Ok(size)
    }
    fn node_size(&mut self, node: &Node, depth: usize, budget: &mut usize) -> Result<u64> {
        if let Some(roots) = node.reuse {
            return self.retained_size(roots, depth, budget);
        }
        if depth > 16 || *budget == 0 {
            return Err("PST message size traversal exceeds its limit".into());
        }
        *budget = budget.saturating_sub(1);
        let mut size = node.blocks.iter().try_fold(0u64, |sum, b| sum.checked_add(b.len() as u64).ok_or("PST message size overflow"))?;
        for sub in &node.subnodes {
            size = size.checked_add(self.node_size(sub, depth.saturating_add(1), budget)?).ok_or("PST message size overflow")?;
        }
        Ok(size)
    }
    fn patch(&mut self, nid: u32, parent: u32, changes: &[Value], remove: &[u16], message: bool) -> Result<Option<i32>> {
        let entry = self.find(0x81, nid.into())?.ok_or("PST node to patch is missing")?;
        let data = u64le(&entry, 8)?;
        let sub = u64le(&entry, 16)?;
        let original_header = self.read_at(0, 564)?;
        let h = err(Header::parse(&original_header))?;
        let limits = crate::Limits::default();
        let src = err(crate::source::Source::new(&mut self.out, &limits))?;
        let mut ndb = crate::ndb::Ndb::new(src, h, limits);
        let mut budget = crate::ltp::Budget::new(8 << 20, 8 << 20, crate::Cap::ItemSize);
        let ctx = err(crate::ltp::NodeData::load(&mut ndb, data, sub, &mut budget))?;
        let mut builder = Builder::default();
        let root = builder.heap.alloc(vec![0; 8])?;
        let mut records = BTreeMap::new();
        let replaced: BTreeSet<_> = changes.iter().map(|v| (v.tag >> 16) as u16).chain(remove.iter().copied()).collect();
        let mut used_subs = BTreeSet::new();
        for (id, ty, raw) in err(crate::ltp::pc_records(&ctx))? {
            if replaced.contains(&id) {
                continue;
            }
            let raw = match crate::prop::fixed_size(ty) {
                Some(n) if n <= 4 => raw,
                _ if raw == 0 => 0,
                _ if crate::heap::is_hid(raw) => builder.heap.alloc(err(ctx.heap.item(raw))?.to_vec())?,
                _ => {
                    used_subs.insert(raw);
                    raw
                }
            };
            records.insert(id, [ty.to_le_bytes().to_vec(), raw.to_le_bytes().to_vec()].concat());
        }
        // Retain structural subnodes and property streams that were not replaced.
        for (&sid, e) in &ctx.subnodes {
            if sid & 31 != 31 || used_subs.contains(&sid) {
                builder.subs.push(Node { nid: sid, reuse: Some((e.data, e.sub)), ..Node::default() });
            }
        }
        let mut next = ctx.subnodes.keys().copied().filter(|v| v & 31 == 31).max().unwrap_or((0xFFF << 5) | 31);
        for v in changes {
            let id = (v.tag >> 16) as u16;
            let ty = v.tag as u16;
            let raw = match crate::prop::fixed_size(ty) {
                Some(n) if n <= 4 => {
                    let mut raw = [0; 4];
                    set(&mut raw, 0, &v.bytes)?;
                    u32::from_le_bytes(raw)
                }
                None if v.bytes.is_empty() => 0,
                _ if v.bytes.len() <= 3580 => builder.heap.alloc(v.bytes.clone())?,
                _ => {
                    next = next.checked_add(32).ok_or("PST property subnode overflow")?;
                    builder.subs.push(Node { nid: next, blocks: v.bytes.chunks(DATA_MAX).map(<[u8]>::to_vec).collect(), ..Node::default() });
                    next
                }
            };
            records.insert(id, [ty.to_le_bytes().to_vec(), raw.to_le_bytes().to_vec()].concat());
        }
        let records: Vec<_> = records.into_iter().map(|(id, v)| [id.to_le_bytes().to_vec(), v].concat()).collect();
        let leaves = builder.heap.bth_into(root, 2, 6, &records)?;
        let size = if message {
            let mut size = builder.heap.byte_len()?;
            let mut budget = MAX_NODES;
            for sub in &builder.subs {
                size = size.checked_add(self.node_size(sub, 0, &mut budget)?).ok_or("PST message size overflow")?;
            }
            let size = i32::try_from(size).map_err(|_| "PST message size exceeds 2 GiB")?;
            let index = records.iter().position(|r| r.get(..4) == Some(&[0x08, 0x0E, 0x03, 0x00])).ok_or("PST message size property missing")?;
            let hid = *leaves.get(index / 128).ok_or("PST message size record missing")?;
            builder.heap.patch(hid, (index % 128).saturating_mul(8).saturating_add(4), &size.to_le_bytes())?;
            Some(size)
        } else {
            None
        };
        self.put(Node { nid, parent, blocks: builder.heap.finish(0xBC, root)?, subnodes: builder.subs, reuse: None }, true)?;
        Ok(size)
    }
    fn flush_tree(&mut self, kind: u8, bref: Bref, level: Option<u8>) -> Result<Bref> {
        let p = self.page(kind, bref, level)?;
        if !p.dirty {
            return Ok(bref);
        }
        let mut entries = p.entries.clone();
        if p.level > 0 {
            for e in &mut entries {
                let child = self.flush_tree(kind, Bref { bid: u64le(e, 8)?, ib: u64le(e, 16)? }, p.level.checked_sub(1))?;
                set(e, 8, &child.bid.to_le_bytes())?;
                set(e, 16, &child.ib.to_le_bytes())?;
            }
        }
        let at = self.allocate(512, 512)?;
        let bid = self.next_page;
        self.next_page = self.next_page.checked_add(4).ok_or("PST page ID overflow")?;
        let width = if p.level == 0 && kind == 0x81 { 32 } else { 24 };
        let mut bytes = entries.concat();
        bytes.resize(488, 0);
        bytes.extend_from_slice(&[entries.len() as u8, 488usize.checked_div(width).ok_or("invalid PST entry width")? as u8, width as u8, p.level]);
        bytes.extend_from_slice(&[0; 4]);
        let crc = crc32(&bytes);
        bytes.extend_from_slice(&[kind, kind]);
        bytes.extend_from_slice(&signature(at, bid).to_le_bytes());
        bytes.extend_from_slice(&crc.to_le_bytes());
        bytes.extend_from_slice(&bid.to_le_bytes());
        self.write_at(at, &bytes)?;
        if bref.ib < 1 << 63 {
            self.freed.push((bref.ib, 512));
        }
        Ok(Bref { bid, ib: at })
    }
    fn map_bytes(at: u64, kind: u8, data: &[u8]) -> Vec<u8> {
        let mut b = data.to_vec();
        b.resize(496, 0);
        let crc = crc32(&b);
        b.extend_from_slice(&[kind, kind]);
        b.extend_from_slice(&(if kind == 0x86 { signature(at, at) } else { 0 }).to_le_bytes());
        b.extend_from_slice(&crc.to_le_bytes());
        b.extend_from_slice(&at.to_le_bytes());
        b
    }
    pub fn prepare(mut self) -> Result<Commit> {
        self.finish_update(false)
    }
    fn finish_update(&mut self, trim: bool) -> Result<Commit> {
        let nbt = self.flush_tree(0x81, self.nbt, None)?;
        let bbt = self.flush_tree(0x80, self.bbt, None)?;
        // Space released by this transaction is never allocated until a subsequent commit.
        let mut freed_once = BTreeSet::new();
        for (at, size) in std::mem::take(&mut self.freed) {
            if at < AMAP_START || !at.is_multiple_of(64) || at.checked_add(size).is_none_or(|end| end > self.eof) {
                return Err("PST transaction frees an invalid allocation".into());
            }
            if !freed_once.insert(at) {
                return Err("PST transaction frees an allocation twice".into());
            }
            let index = at.checked_sub(AMAP_START).ok_or("PST free outside allocation region")? / AMAP_SPAN;
            let base = AMAP_START.saturating_add(index.saturating_mul(AMAP_SPAN));
            let first = (at.saturating_sub(base) / 64) as usize;
            let map = self.map(index)?;
            for s in first..first.saturating_add(size.div_ceil(64) as usize) {
                *map.get_mut(s / 8).ok_or("PST free outside map")? &= !(0x80 >> (s % 8));
            }
        }
        if trim {
            self.trim_tail()?;
        }
        // Materialize extension sparsely; no zeroing of existing mailbox data.
        if self.eof > self.old_len {
            self.write_at(self.eof.saturating_sub(1), &[0])?;
        }
        let mut pages = Vec::new();
        let mut free = u64le(&self.header, 200)?;
        let old_dlist = self.read_at(0x4200, 512)?;
        let mut density = BTreeMap::new();
        let count = old_dlist.get(1).copied().unwrap_or(0).min(119) as usize;
        for i in 0..count {
            let e = u32le(&old_dlist, 8usize.saturating_add(i.saturating_mul(4)))?;
            density.insert(u64::from(e & 0xFFFFF), e >> 20);
        }
        for (&index, (before, after)) in &self.maps {
            let base = AMAP_START.saturating_add(index.saturating_mul(AMAP_SPAN));
            let old_free =
                if base < self.old_len { before.get(..496).ok_or("short PST map")?.iter().map(|b| b.count_zeros() as u64 * 64).sum() } else { 0 };
            let slots: u32 = after.iter().map(|b| b.count_zeros()).sum();
            if base >= self.eof {
                free = free.checked_sub(old_free).ok_or("invalid PST free space")?;
                density.remove(&index);
                continue;
            }
            if before.get(..496) == Some(after.as_slice()) && base < self.old_len {
                continue;
            }
            free = free
                .checked_sub(old_free)
                .ok_or("PST free-space counter underflow")?
                .checked_add(u64::from(slots) * 64)
                .ok_or("PST free-space counter overflow")?;
            density.insert(index, slots);
            pages.push(Infrastructure { offset: base, before: before.clone(), after: Self::map_bytes(base, 0x84, after) });
            if base >= self.old_len {
                if index.is_multiple_of(8) {
                    pages.push(Infrastructure {
                        offset: base.saturating_add(512),
                        before: Vec::new(),
                        after: Self::map_bytes(base.saturating_add(512), 0x83, &[0xFF; 496]),
                    });
                }
                if index >= 128 && index.saturating_sub(128).is_multiple_of(496) {
                    pages.push(Infrastructure {
                        offset: base.saturating_add(1024),
                        before: Vec::new(),
                        after: Self::map_bytes(base.saturating_add(1024), 0x82, &[0xFF; 496]),
                    });
                }
            }
        }
        let mut density: Vec<_> = density.into_iter().map(|(i, s)| (s, i)).collect();
        density.sort_by(|a, b| b.cmp(a));
        density.truncate(119);
        let mut dl = vec![1, density.len() as u8, 0, 0];
        dl.extend_from_slice(&(self.map_index as u32).to_le_bytes());
        for (slots, index) in density {
            dl.extend_from_slice(&((index as u32) | (slots << 20)).to_le_bytes());
        }
        pages.push(Infrastructure { offset: 0x4200, before: old_dlist, after: Self::map_bytes(0x4200, 0x86, &dl) });
        let mut before = vec![0; 564];
        io(self.out.seek(SeekFrom::Start(0)))?;
        io(self.out.read_exact(&mut before))?;
        set(&mut self.header, 184, &self.eof.to_le_bytes())?;
        set(&mut self.header, 192, &self.eof.saturating_sub(AMAP_SPAN).to_le_bytes())?;
        set(&mut self.header, 200, &free.to_le_bytes())?;
        set(&mut self.header, 216, &nbt.bid.to_le_bytes())?;
        set(&mut self.header, 224, &nbt.ib.to_le_bytes())?;
        set(&mut self.header, 232, &bbt.bid.to_le_bytes())?;
        set(&mut self.header, 240, &bbt.ib.to_le_bytes())?;
        set(&mut self.header, 32, &self.next_page.to_le_bytes())?;
        set(&mut self.header, 516, &self.next_block.to_le_bytes())?;
        let unique = u32le(&self.header, 40)?.checked_add(2).ok_or("PST transaction counter exhausted; export a new PST")?;
        set(&mut self.header, 40, &unique.to_le_bytes())?;
        let crc = crc32(self.header.get(8..524).ok_or("PST header too short")?);
        set(&mut self.header, 524, &crc.to_le_bytes())?;
        let crc = crc32(self.header.get(8..479).ok_or("PST header too short")?);
        set(&mut self.header, 4, &crc.to_le_bytes())?;
        pages.push(Infrastructure { offset: 0, before, after: std::mem::take(&mut self.header) });
        Ok(Commit { old_len: self.old_len, new_len: self.eof, bytes_read: self.read.saturating_add(564), bytes_written: self.written, pages })
    }
}
