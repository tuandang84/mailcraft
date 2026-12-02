// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Rewrite only live PST objects, retaining content still needed by the session's Undo steps.
use super::*;
use crate::pst_store::{self, content};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Compacted {
    pub before: u64,
    pub after: u64,
    pub reclaimed: u64,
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
    let source = crate::io::regular_file(&file_path).map_err(|e| e.to_string())?;
    source.try_lock().map_err(|e| format!("PST is in use; close the other application before compacting: {e}"))?;
    let before = source.metadata().map_err(|e| e.to_string())?.len();
    // An Undo step may name an old immutable root that the live PST no longer needs. Keep
    // those parts in the existing, verified staging store so Undo survives the replacement.
    let held: Vec<_> = lock(&shared.held).held.iter().filter_map(Weak::upgrade).collect();
    let mut preserved = HashSet::new();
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
            let bytes = content::fetch_from(&source, path, &r)?;
            stash(path, &Digest(r.sha256), &bytes)?;
        }
    }
    let mut out = AtomicFile::create(&file_path).map_err(|e| e.to_string())?;
    let after = pst_store::write(&mut out, mailbox, |id| {
        let m = mailbox.messages.get(&id).ok_or_else(|| format!("no message with id {id}"))?;
        content::hydrate(m, |r| content::fetch_from(&source, path, r)).map(Arc::new)
    })?;
    out.flush().map_err(|e| e.to_string())?;
    // Read the freshly written projection before touching the original. The writer checks
    // every lazy part's length and digest while copying it, one message at a time.
    let (verified, _) = pst_store::open(&out.tmp, &OpenProgress::default())?;
    if verified.messages.len() != mailbox.messages.len() || verified.folders != mailbox.folders {
        return Err("PST compaction verification failed; the original was preserved".into());
    }
    if !stamp.still(&file_path) {
        return Err("PST changed during compaction; the original was preserved".into());
    }
    out.commit().map_err(|e| e.to_string())?;
    drop(source);
    content::forget(path);
    st.stamp = Stamp::of(&file_path, after, None);
    st.pst = Some(pst_store::Disk::created(&file_path, mailbox)?);
    st.newest = seq;
    st.ahead = None;
    Ok(Compacted { before, after, reclaimed: before.saturating_sub(after) })
}
