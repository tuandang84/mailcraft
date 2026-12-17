// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Reclaim history and move the high end of a Unicode store into *committed* holes.
//! Block IDs never change. Each pass uses copy-on-write pages and its own durable commit.
use super::*;

impl<W: Read + Write + Seek> Update<W> {
    /// Simulate history removal in the in-memory trees. No pages are written until prepare.
    pub fn release_history(&mut self) -> Result<(usize, u64)> {
        self.allocation_limit = self.old_len.saturating_add(32 << 20).min(MAX_FILE_BYTES);
        let mut ids = Vec::new();
        let mut budget = MAX_NODES.saturating_mul(2);
        self.collect_ids(self.nbt, 0, &mut budget, &mut ids, 31)?;
        for &id in &ids {
            self.remove(id, false)?;
        }
        let free = self.freed.iter().try_fold(u64le(&self.header, 200)?, |n, (_, size)| n.checked_add(*size).ok_or("PST free space overflow"))?;
        if free > self.old_len {
            return Err("PST free space exceeds file length".into());
        }
        Ok((ids.len(), free))
    }

    /// Evacuate whole allocation regions. Reserve room for alignment gaps and new index pages.
    pub fn pack(mut self) -> Result<Option<Commit>> {
        let free = u64le(&self.header, 200)?;
        let regions = self.old_len.saturating_sub(AMAP_START) / AMAP_SPAN;
        let spare = free.saturating_sub(self.old_len / 40) / AMAP_SPAN;
        let remove = spare.min(regions.saturating_sub(1));
        if remove == 0 {
            return Ok(None);
        }
        let limit = self.old_len.saturating_sub(remove.saturating_mul(AMAP_SPAN));
        self.allocation_limit = limit;
        self.map_index = 0;
        self.candidates = (1..regions.saturating_sub(remove)).rev().collect();
        let mut visited = BTreeSet::new();
        for kind in [0x81, 0x80] {
            self.move_tree(kind, self.root(kind), None, limit, &mut visited)?;
        }
        let commit = self.finish_update(true)?;
        Ok((commit.new_len < commit.old_len).then_some(commit))
    }

    fn move_tree(&mut self, kind: u8, bref: Bref, level: Option<u8>, limit: u64, visited: &mut BTreeSet<u64>) -> Result<bool> {
        if visited.len() >= 500_000 || !visited.insert(bref.ib) {
            return Err("invalid or oversized PST page tree".into());
        }
        let mut page = self.page(kind, bref, level)?;
        page.dirty = bref.ib >= limit;
        for entry in &mut page.entries {
            if page.level > 0 {
                let child = Bref { bid: u64le(entry, 8)?, ib: u64le(entry, 16)? };
                page.dirty |= self.move_tree(kind, child, page.level.checked_sub(1), limit, visited)?;
            } else if kind == 0x80 && u64le(entry, 8)? >= limit {
                let bid = u64le(entry, 0)?;
                let old = u64le(entry, 8)?;
                let data = self.block(bid)?;
                let size = data.len().saturating_add(16).div_ceil(64).saturating_mul(64);
                let dest = self.allocate(size as u64, 64)?;
                if dest >= limit {
                    return Err("PST lacks contiguous free space for compaction".into());
                }
                let mut bytes = self.read_at(old, size)?;
                set(&mut bytes, size.saturating_sub(14), &signature(dest, bid).to_le_bytes())?;
                self.write_at(dest, &bytes)?;
                set(entry, 8, &dest.to_le_bytes())?;
                self.freed.push((old, size as u64));
                page.dirty = true;
            }
        }
        let dirty = page.dirty;
        if dirty {
            self.pages.insert((kind, bref.ib), page);
        }
        Ok(dirty)
    }

    pub(super) fn trim_tail(&mut self) -> Result<()> {
        while self.eof > AMAP_START + AMAP_SPAN {
            let i = (self.eof.saturating_sub(AMAP_START) / AMAP_SPAN).saturating_sub(1);
            let reserved = 1usize
                .saturating_add(usize::from(i.is_multiple_of(8)))
                .saturating_add(usize::from(i >= 128 && i.saturating_sub(128).is_multiple_of(496)));
            if self.map(i)?.iter().skip(reserved).any(|b| *b != 0) {
                break;
            }
            self.eof = self.eof.saturating_sub(AMAP_SPAN);
        }
        self.map_index = 0;
        Ok(())
    }
}
