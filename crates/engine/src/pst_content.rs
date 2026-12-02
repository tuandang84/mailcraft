// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! On-demand content backed by immutable, retained PST roots; the existing store cache bounds RAM.
use super::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy)]
pub(super) struct Location {
    roots: (u64, u64),
    attachment: Option<Nid>,
    property: u16,
}
type Index = HashMap<ContentRef, Location>;
struct FileIndex {
    created: Option<std::time::SystemTime>,
    refs: Index,
}
fn indexes() -> &'static Mutex<HashMap<PathBuf, FileIndex>> {
    static INDEX: OnceLock<Mutex<HashMap<PathBuf, FileIndex>>> = OnceLock::new();
    INDEX.get_or_init(Default::default)
}
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
fn key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub(super) fn locations(roots: (u64, u64), stored: &StoredMessage) -> Result<Index> {
    let mut refs = Index::new();
    for (r, property) in
        [(stored.text, 0x1000), (stored.html, 0x1013), (stored.original, ORIGINAL), (stored.hidden, HIDDEN), (stored.headers, HEADERS)]
    {
        if let Some(r) = r {
            refs.insert(r.model(), Location { roots, attachment: None, property });
        }
    }
    for (i, r) in stored.attachments.iter().enumerate() {
        refs.insert(r.model(), Location { roots, attachment: Some(Nid(nid(i, 0x8000, 5)?)), property: 0x3701 });
    }
    Ok(refs)
}
pub(super) fn register(path: &Path, entries: Index, _replace: bool) {
    let mut all = lock(indexes());
    let created = std::fs::metadata(path).ok().and_then(|m| m.created().ok());
    let entry = all.entry(key(path)).or_insert_with(|| FileIndex { created, refs: Index::new() });
    if entry.created != created {
        entry.refs.clear();
        entry.created = created;
    }
    entry.refs.extend(entries);
}
/// A full compaction changes every root. Its caller has preserved the old parts for Undo.
pub(crate) fn forget(path: &Path) {
    lock(indexes()).remove(&key(path));
}
pub(super) fn capture<R: Read + Seek>(pst: &mut Pst<R>, mid: u32, stored: &StoredMessage) -> Result<Index> {
    locations(pst.content_roots(Nid(mid)).map_err(|e| e.to_string())?, stored)
}
pub(crate) fn fetch(path: &Path, r: &ContentRef) -> Result<Arc<Vec<u8>>> {
    let file = crate::io::regular_file(path).map_err(|e| e.to_string())?;
    file.try_lock_shared().map_err(|e| format!("{BUSY_CONTENT}: {e}"))?;
    fetch_from(file, path, r)
}
pub(crate) fn fetch_from<R: Read + Seek>(reader: R, path: &Path, r: &ContentRef) -> Result<Arc<Vec<u8>>> {
    if r.len > MAX_PART {
        return Err("PST content exceeds its size limit".into());
    }
    let loc = lock(indexes()).get(&key(path)).and_then(|i| i.refs.get(r)).copied();
    let Some(loc) = loc else {
        // Imports and downloads can spool a part before the next PST transaction owns it.
        // The staging reader verifies the requested length and SHA-256 as well.
        return crate::store::staged_content(path, r)
            .ok_or_else(|| "PST content reference is not in this open mailbox or its import staging area".into());
    };
    let value = Pst::retained_property(reader, loc.roots, loc.attachment, loc.property, MAX_PART).map_err(|e| e.to_string())?;
    let bytes = match value {
        PropValue::String(s) if loc.property == 0x1000 => s.into_bytes(),
        PropValue::Binary(b) if loc.property != 0x1000 => b,
        _ => return Err("PST content property is missing or damaged".into()),
    };
    if PartRef::of(&bytes).model() != *r {
        return Err("PST content length or SHA-256 does not match its metadata".into());
    }
    Ok(Arc::new(bytes))
}
pub(crate) fn evictable(path: &Path, m: &Message) -> Option<Message> {
    let stored = StoredMessage::of(m).ok()?;
    let refs = lock(indexes());
    let here = &refs.get(&key(path))?.refs;
    if stored
        .text
        .iter()
        .chain(&stored.html)
        .chain(&stored.attachments)
        .chain(&stored.original)
        .chain(&stored.hidden)
        .chain(&stored.headers)
        .any(|r| !here.contains_key(&r.model()))
    {
        return None;
    }
    stored.deferred().ok().filter(|lean| lean != m)
}

pub(crate) fn whole(m: &Message, path: &Path) -> Result<Message> {
    hydrate(m, |r| crate::store::fetch(path, r))
}
pub(crate) fn hydrate(m: &Message, mut fetch: impl FnMut(&ContentRef) -> Result<Arc<Vec<u8>>>) -> Result<Message> {
    if m.size() > 256 << 20 {
        return Err("PST message exceeds the 256 MiB content budget".into());
    }
    let mut m = m.clone();
    if (m.body_is_kept() || m.kept.as_ref().is_some_and(|k| k.failed))
        && let Some(k) = m.kept.take()
    {
        let same_text = m.body.text.is_empty() || m.body.text == crate::store::UNAVAILABLE || k.same_text(&m.body.text);
        if let Some(r) = k.text.filter(|_| m.body.text.is_empty() || m.body.text == crate::store::UNAVAILABLE) {
            m.body.text = String::from_utf8(fetch(&r)?.as_ref().clone()).map_err(|_| "PST body is not UTF-8")?;
        }
        if let Some(r) = k.html.filter(|_| same_text && m.body.html.is_none()) {
            m.body.html = Some(String::from_utf8(fetch(&r)?.as_ref().clone()).map_err(|_| "PST HTML is not UTF-8")?);
        }
        if let Some(r) = k.hidden.filter(|_| same_text && m.hidden_text.is_empty()) {
            m.hidden_text = String::from_utf8(fetch(&r)?.as_ref().clone()).map_err(|_| "PST hidden text is not UTF-8")?;
        }
    }
    for a in &mut m.attachments {
        if let Some(r) = a.kept.filter(|_| a.data.is_empty()) {
            a.data = fetch(&r)?;
        }
        a.kept = None;
    }
    if let Some(o) = &mut m.original {
        if let Some(r) = o.kept.filter(|_| o.data.is_empty()) {
            o.data = fetch(&r)?;
        }
        o.kept = None;
    }
    if let Some(r) = m.header_block.kept.filter(|_| m.header_block.data.is_empty()) {
        m.header_block = mailcraft_model::HeaderBlock::read(&fetch(&r)?).ok_or("PST header block is damaged")?;
    }
    Ok(m)
}
