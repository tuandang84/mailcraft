// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Working-store projection with stable NIDs and changed-message detection.
use super::*;
use std::collections::HashMap;
use std::sync::Weak;
use writer::update::Update;
#[cfg(test)]
thread_local! { static LAST_IO: std::cell::Cell<transaction::IoStats> = const {
    std::cell::Cell::new(transaction::IoStats { read: 0, written: 0, journal_read: 0, journal_written: 0 })
}; }
#[cfg(test)]
pub(crate) fn last_io() -> (u64, u64) {
    let stats = LAST_IO.get();
    (stats.read, stats.written)
}
#[cfg(test)]
pub(crate) fn last_journal_io() -> (u64, u64) {
    let stats = LAST_IO.get();
    (stats.journal_read, stats.journal_written)
}

struct SavedMessage {
    of: Weak<Message>,
    stored: StoredMessage,
    nid: u32,
    size: i32,
}
pub(crate) struct Disk {
    header: Vec<u8>,
    manifest: Manifest,
    messages: BTreeMap<Id, SavedMessage>,
    nodes: BTreeMap<u32, [u8; 32]>,
}
fn fingerprint(n: &Node) -> [u8; 32] {
    fn visit(n: &Node, h: &mut ring::digest::Context) {
        h.update(&n.nid.to_le_bytes());
        h.update(&n.parent.to_le_bytes());
        h.update(&(n.blocks.len() as u64).to_le_bytes());
        for b in &n.blocks {
            h.update(&(b.len() as u64).to_le_bytes());
            h.update(b);
        }
        h.update(&(n.subnodes.len() as u64).to_le_bytes());
        for s in &n.subnodes {
            visit(s, h);
        }
    }
    let mut h = ring::digest::Context::new(&ring::digest::SHA256);
    visit(n, &mut h);
    let mut sum = [0; 32];
    sum.copy_from_slice(h.finish().as_ref());
    sum
}
fn native_nodes(mb: &Mailbox, manifest: &Manifest, folders: &BTreeMap<u32, Folder>) -> Result<Vec<Node>> {
    let mut nodes = Vec::new();
    for f in folders.values() {
        nodes.extend(folder(f, folders)?);
    }
    nodes.extend(support_nodes(mb, manifest)?);
    nodes.push(store_node(mb, manifest)?);
    Ok(nodes)
}
impl Disk {
    pub(crate) fn maintain(&mut self, path: &Path) -> Result<()> {
        for history in [true, false] {
            let mut tx = transaction::Transaction::begin(path)?;
            let mut header = vec![0; 564];
            tx.file.seek(std::io::SeekFrom::Start(0)).and_then(|_| tx.file.read_exact(&mut header)).map_err(|e| e.to_string())?;
            if header != self.header {
                return Err("PST changed before compaction".into());
            }
            let mut update = Update::open(&mut tx.file)?;
            let mut refs = HashMap::new();
            let plan = if history {
                if update.release_history()?.0 == 0 {
                    continue;
                }
                for saved in self.messages.values() {
                    refs.extend(content::locations(update.content_roots(saved.nid)?, &saved.stored)?);
                }
                update.prepare()?
            } else {
                let Some(plan) = update.pack()? else { break };
                plan
            };
            if plan.new_len.saturating_sub(plan.old_len) > 32 << 20 {
                return Err("PST maintenance temporary space limit".into());
            }
            let new_header = plan.pages.iter().find(|p| p.offset == 0).ok_or("missing header")?.after.clone();
            tx.commit(plan)?;
            self.header = new_header;
            if history {
                content::forget(path);
                content::register(path, refs, true);
            }
        }
        Ok(())
    }
    pub(super) fn opened(path: &Path, manifest: Manifest, mb: &Mailbox, stored: BTreeMap<Id, StoredMessage>) -> Result<Self> {
        let (_, mut folders) = projection(mb, Some(&manifest))?;
        let mids: BTreeMap<_, _> = manifest.messages.iter().copied().collect();
        let mut messages = BTreeMap::new();
        for (&id, m) in &mb.messages {
            messages.insert(
                id,
                SavedMessage {
                    of: Arc::downgrade(m),
                    stored: stored.get(&id).ok_or("PST stored message missing")?.clone(),
                    nid: *mids.get(&id).ok_or("PST message NID missing")?,
                    size: 0,
                },
            );
        }
        let mut file = crate::io::regular_file(path).map_err(|e| e.to_string())?;
        let mut header = vec![0; 564];
        file.read_exact(&mut header).map_err(|e| e.to_string())?;
        let mut pst = Pst::open(file).map_err(|e| e.to_string())?;
        let password_missing = pst.store().map_err(|e| e.to_string())?.properties.int(0x67FF).is_none();
        let mut sizes = BTreeMap::new();
        for saved in messages.values_mut() {
            let Some(PropValue::Int32(size)) = pst.read_property(&MessageRef::item(Nid(saved.nid)), 0x0E08, 4).map_err(|e| e.to_string())? else {
                return Err("PST native message size missing".into());
            };
            saved.size = size;
            sizes.insert(saved.nid, size);
        }
        message_sizes(&mut folders, &sizes)?;
        let mut nodes: BTreeMap<_, _> = native_nodes(mb, &manifest, &folders)?.into_iter().map(|n| (n.nid, fingerprint(&n))).collect();
        if password_missing {
            // Repair the original unprotected preview on its next save without copying payloads.
            nodes.remove(&0x21);
        }
        if manifest.native_schema < NATIVE_SCHEMA {
            nodes.clear();
        }
        Ok(Self { header, manifest, messages, nodes })
    }
    pub(crate) fn matches(&self, path: &Path) -> bool {
        let Ok(mut file) = crate::io::regular_file(path) else { return false };
        let mut header = vec![0; 564];
        file.read_exact(&mut header).is_ok()
            && header == self.header
            && file
                .metadata()
                .is_ok_and(|m| m.len() == self.header.get(184..192).and_then(|b| <[u8; 8]>::try_from(b).ok()).map(u64::from_le_bytes).unwrap_or(0))
    }
    pub(crate) fn created(path: &Path, mb: &Mailbox) -> Result<Self> {
        let (manifest, _) = projection(mb, None)?;
        let mut pst = Pst::open(crate::io::regular_file(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let mut stored = BTreeMap::new();
        let mut refs = HashMap::new();
        for &(id, mid) in &manifest.messages {
            let m = mb.messages.get(&id).ok_or("PST message missing")?;
            let s = StoredMessage::of(m)?;
            refs.extend(content::capture(&mut pst, mid, &s)?);
            stored.insert(id, s);
        }
        content::register(path, refs, true);
        Self::opened(path, manifest, mb, stored)
    }
    pub(crate) fn save(&mut self, path: &Path, mb: &Mailbox) -> Result<crate::store::Saved> {
        self.save_with(path, mb, None)
    }

    pub(crate) fn save_with(
        &mut self,
        path: &Path,
        mb: &Mailbox,
        external: Option<&dyn Fn(&Message) -> Result<Message>>,
    ) -> Result<crate::store::Saved> {
        #[cfg(test)]
        LAST_IO.set(transaction::IoStats::default());
        let (manifest, mut folders) = projection(mb, Some(&self.manifest))?;
        let mut sizes: BTreeMap<_, _> = manifest.messages.iter().map(|(id, mid)| (*mid, self.messages.get(id).map_or(0, |s| s.size))).collect();
        message_sizes(&mut folders, &sizes)?;
        let nodes: BTreeMap<_, _> = native_nodes(mb, &manifest, &folders)?.iter().map(|n| (n.nid, fingerprint(n))).collect();
        let mut changed = Vec::new();
        let upgrade = self.manifest.native_schema < NATIVE_SCHEMA;
        for &(id, mid) in &manifest.messages {
            let m = mb.messages.get(&id).ok_or("PST message missing")?;
            if !upgrade && self.messages.get(&id).is_some_and(|s| std::ptr::eq(s.of.as_ptr(), Arc::as_ptr(m))) {
                continue;
            }
            let stored = StoredMessage::of(m)?;
            let same = self.messages.get(&id).is_some_and(|s| serde_json::to_vec(&s.stored).ok() == serde_json::to_vec(&stored).ok());
            if !same || upgrade {
                changed.push((id, mid, stored));
            }
        }
        let removed: Vec<_> = self.messages.iter().filter(|(id, _)| !mb.messages.contains_key(id)).map(|(_, m)| m.nid).collect();
        if changed.is_empty() && removed.is_empty() && nodes == self.nodes {
            for (&id, m) in &mb.messages {
                if let Some(s) = self.messages.get_mut(&id) {
                    s.of = Arc::downgrade(m);
                }
            }
            return Ok(crate::store::Saved { unchanged: true, ..Default::default() });
        }
        // Prepare only small changes here. New/replaced messages are streamed one at a time
        // through the transaction handle, so a batch never hydrates an entire mailbox.
        let mut prepared = Vec::new();
        for (id, mid, stored) in &changed {
            let m = mb.messages.get(id).ok_or("PST message missing")?;
            let old = self.messages.get(id);
            let metadata_only = external.is_none()
                && old.is_some_and(|s| {
                    s.stored.attachments == stored.attachments
                        && s.stored.message.attachments == stored.message.attachments
                        && s.stored.message.to == stored.message.to
                        && s.stored.message.cc == stored.message.cc
                        && s.stored.message.bcc == stored.message.bcc
                });
            let parent = *manifest.folder_ids.get(&m.folder).ok_or("PST message folder missing")?;
            if metadata_only {
                prepared.push((*id, *mid, parent, Some(metadata_values(m, stored)?)));
            } else {
                prepared.push((*id, *mid, parent, None));
            }
        }
        let mut tx = transaction::Transaction::begin(path)?;
        let mut current = vec![0; 564];
        tx.file.seek(std::io::SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        tx.file.read_exact(&mut current).map_err(|e| e.to_string())?;
        if current != self.header {
            return Err("PST changed outside MailCraft before the transaction; reopen it before saving".into());
        }
        let mut update = Update::open(&mut tx.file)?;
        if upgrade {
            update.archive_unlisted_messages(&manifest.messages.iter().map(|(_, nid)| *nid).collect())?;
        }
        let changed_lookup: BTreeMap<_, _> = changed.iter().map(|(id, _, s)| (*id, s)).collect();
        for (id, mid, parent, values) in prepared {
            let m = mb.messages.get(&id).ok_or("PST message missing")?;
            if let Some(mut values) = values {
                let old = &self.messages.get(&id).ok_or("PST old message missing")?.stored;
                let stored = changed_lookup.get(&id).ok_or("PST changed message missing")?;
                let mut removed = Vec::new();
                for (previous, next, prop) in [
                    (old.text, stored.text, 0x1000),
                    (old.html, stored.html, 0x1013),
                    (old.original, stored.original, ORIGINAL),
                    (old.hidden, stored.hidden, HIDDEN),
                    (old.headers, stored.headers, HEADERS),
                ] {
                    if previous == next {
                        continue;
                    }
                    match next {
                        None if prop == 0x1000 => values.push(V::text(prop, "")),
                        None => removed.push(prop),
                        Some(r) => {
                            let bytes = match prop {
                                0x1000 if PartRef::of(m.body.text.as_bytes()) == r => Arc::new(m.body.text.as_bytes().to_vec()),
                                0x1013 if m.body.html.is_some() => Arc::new(m.body.html.as_ref().ok_or("PST HTML missing")?.as_bytes().to_vec()),
                                ORIGINAL if m.original.as_ref().is_some_and(|o| !o.data.is_empty()) => {
                                    m.original.as_ref().ok_or("PST original missing")?.data.clone()
                                }
                                HIDDEN if !m.hidden_text.is_empty() => Arc::new(m.hidden_text.as_bytes().to_vec()),
                                HEADERS if !m.header_block.data.is_empty() => m.header_block.data.clone(),
                                _ => content::fetch_from(update.reader(), path, &r.model())?,
                            };
                            if prop == 0x1000 {
                                values.push(V::text(prop, std::str::from_utf8(&bytes).map_err(|_| "PST body is not UTF-8")?));
                            } else {
                                values.push(V::binary(prop, bytes.as_ref().clone()));
                            }
                        }
                    }
                }
                if values.iter().any(|v| v.bytes.len() as u64 > MAX_PART) {
                    return Err("PST message property exceeds 64 MiB".into());
                }
                sizes.insert(mid, update.patch_message_properties(mid, parent, &values, &removed)?);
            } else {
                let whole =
                    if let Some(load) = external { load(m)? } else { content::hydrate(m, |r| content::fetch_from(update.reader(), path, r))? };
                let node = message_node(mid, parent, &whole)?;
                sizes.insert(mid, i32::try_from(writer::node_size(&node)?).map_err(|_| "PST message size exceeds 2 GiB")?);
                update.put(node, true)?;
            }
        }
        message_sizes(&mut folders, &sizes)?;
        let projected = native_nodes(mb, &manifest, &folders)?;
        let nodes: BTreeMap<_, _> = projected.iter().map(|n| (n.nid, fingerprint(n))).collect();
        for n in projected {
            if self.nodes.get(&n.nid) != nodes.get(&n.nid) {
                update.put(n, false)?;
            }
        }
        for &id in self.nodes.keys() {
            if !nodes.contains_key(&id) {
                update.remove(id, false)?;
            }
        }
        for mid in removed {
            update.remove(mid, true)?;
        }
        let mut refs = HashMap::new();
        for (_, mid, stored) in &changed {
            refs.extend(content::locations(update.content_roots(*mid)?, stored)?);
        }
        let plan = update.prepare()?;
        let new_header = plan.pages.iter().find(|p| p.offset == 0).ok_or("PST commit is missing its header")?.after.clone();
        let stats = tx.commit(plan)?;
        let bytes = stats.written;
        #[cfg(test)]
        LAST_IO.set(stats);
        log::info!(
            "incremental PST save: {} bytes read, {bytes} bytes written; journal {} read, {} written; {} changed messages",
            stats.read,
            stats.journal_read,
            stats.journal_written,
            changed.len()
        );
        for (id, mid, stored) in changed {
            self.messages.insert(
                id,
                SavedMessage {
                    of: mb.messages.get(&id).map(Arc::downgrade).unwrap_or_default(),
                    stored,
                    nid: mid,
                    size: *sizes.get(&mid).ok_or("PST native message size missing")?,
                },
            );
        }
        self.messages.retain(|id, _| mb.messages.contains_key(id));
        content::register(path, refs, false);
        self.header = new_header;
        self.manifest = manifest;
        self.nodes = nodes;
        Ok(crate::store::Saved { bytes, ..Default::default() })
    }
}
fn metadata_values(m: &Message, stored: &StoredMessage) -> Result<Vec<V>> {
    let flags = i32::from(m.read) | if m.draft { 8 } else { 0 } | if m.attachments.is_empty() { 0 } else { 0x10 };
    Ok(vec![
        V::text(0x0037, &m.subject),
        V::int(0x0E07, flags),
        V::int(0x0E08, i32::try_from(m.size()).map_err(|_| "PST message too large")?),
        V::text(0x0E02, &display(&m.bcc)),
        V::text(0x0E03, &display(&m.cc)),
        V::text(0x0E04, &display(&m.to)),
        V::int(
            0x0017,
            match m.importance {
                mailcraft_model::Importance::Low => 0,
                mailcraft_model::Importance::Normal => 1,
                mailcraft_model::Importance::High => 2,
            },
        ),
        V::time(0x0039, ft(m.date)),
        V::time(0x0E06, ft(m.received)),
        V::time(0x3008, ft(m.received)),
        V::text(0x0C1A, &m.from.name),
        V::text(0x0C1E, "SMTP"),
        V::text(0x0C1F, &m.from.email),
        V::text(0x5D01, &m.from.email),
        V::text(0x0042, &m.from.name),
        V::text(0x0065, &m.from.email),
        V::binary(0x0C19, one_off(&m.from.name, &m.from.email)),
        V::text(0x1035, &format!("<{}>", m.message_id)),
        V::int(
            0x1090,
            match m.flag {
                FlagStatus::None => 0,
                FlagStatus::Complete => 1,
                FlagStatus::Flagged => 2,
            },
        ),
        V::int(
            0x1081,
            if m.forwarded {
                104
            } else if m.answered {
                102
            } else {
                0
            },
        ),
        V::binary(MESSAGE, serde_json::to_vec(stored).map_err(|e| e.to_string())?),
    ])
}
