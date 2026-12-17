// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Reclaim obsolete PST blocks without creating a second database.
use super::*;
use crate::pst_store::{self, content};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Compacted {
    pub before: u64,
    pub after: u64,
    pub reclaimed: u64,
}

pub fn preview_pst(path: &Path) -> Result<Compacted, String> {
    let source = crate::io::regular_file(&resolve(path)).map_err(|e| e.to_string())?;
    source.try_lock_shared().map_err(|e| e.to_string())?;
    let before = source.metadata().map_err(|e| e.to_string())?.len();
    let (_, free) = mailcraft_pst::writer::update::Update::open(source)?.release_history()?;
    let reclaimed = (free.saturating_sub(before / 40) / 253952).min(before.saturating_sub(271360) / 253952) * 253952;
    Ok(Compacted { before, after: before.saturating_sub(reclaimed), reclaimed })
}

pub fn compact_pst(path: &Path, mailbox: &Mailbox) -> Result<Compacted, String> {
    if !pst_store::is_path(path) {
        return Err("Compact PST requires an open working PST".into());
    }
    let seq = next_seq();
    let shared = shared(path);
    let mut st = match shared.state.try_lock() {
        Ok(st) => st,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return Err(BUSY.into()),
    };
    let file_path = resolve(path);
    let stamp = st.stamp.as_ref().ok_or("Open the PST before compacting it")?;
    if st.pst.is_none() || !stamp.still(&file_path) || st.newest > seq {
        return Err("PST changed outside MailCraft; reopen it before compacting".into());
    }
    let disk = st.pst.as_mut().ok_or("Open a working PST first")?;
    if !disk.matches(&file_path) {
        return Err("PST changed outside MailCraft".into());
    }
    disk.save(&file_path, mailbox)?;
    st.ahead = None;
    st.newest = seq;
    st.stamp = Stamp::of(&file_path, fs::metadata(&file_path).map_err(|e| e.to_string())?.len(), None);
    let preview = preview_pst(&file_path)?;
    if preview.reclaimed == 0 {
        return Ok(preview);
    }
    let source = crate::io::regular_file(&file_path).map_err(|e| e.to_string())?;
    source.try_lock().map_err(|e| format!("PST is in use; close the other application before compacting: {e}"))?;
    let before = source.metadata().map_err(|e| e.to_string())?.len();
    // An Undo step may name an old immutable root that the live PST no longer needs. Keep
    // those parts in the existing, verified staging store so Undo survives history release.
    // 64 MiB staging + 32 MiB PST extension + 160 MiB journal bounds extra space to 256 MiB.
    let held: Vec<_> = lock(&shared.held).held.iter().filter_map(Weak::upgrade).collect();
    let mut preserved = HashSet::new();
    let mut staged = 0u64;
    for m in mailbox.messages.values() {
        preserved.extend(
            m.kept
                .iter()
                .flat_map(|k| k.text.iter().chain(&k.html).chain(&k.hidden))
                .copied()
                .chain(m.attachments.iter().filter_map(|a| a.kept))
                .chain(m.original.iter().filter_map(|o| o.kept))
                .chain(m.header_block.kept),
        );
    }
    for message in &held {
        let refs = message
            .kept
            .iter()
            .flat_map(|k| k.text.iter().chain(&k.html).chain(&k.hidden))
            .copied()
            .chain(message.attachments.iter().filter_map(|a| a.kept))
            .chain(message.original.iter().filter_map(|o| o.kept))
            .chain(message.header_block.kept);
        for r in refs.filter(|r| preserved.insert(*r)) {
            staged = staged.saturating_add(r.len);
            if staged > 64 << 20 {
                return Err("Undo data exceeds the compaction budget. Reopen the mailbox before compacting.".into());
            }
            let bytes = content::fetch_from(&source, path, &r)?;
            stash(path, &Digest(r.sha256), &bytes)?;
        }
    }
    drop(source);
    let result = st.pst.as_mut().ok_or("PST unavailable")?.maintain(&file_path);
    let after = fs::metadata(&file_path).map_err(|e| e.to_string())?.len();
    st.stamp = Stamp::of(&file_path, after, None);
    result?;
    Ok(Compacted { before, after, reclaimed: before.saturating_sub(after) })
}
