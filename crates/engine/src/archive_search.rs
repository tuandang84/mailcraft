// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Text-only archive searches with a disposable, incremental word index beside the PST.

use std::cell::Cell;
use std::path::Path;
use std::sync::{Arc, atomic::Ordering};

use mailcraft_model::{ContentRef, Message};

use super::{SearchJob, Searched};
use crate::{Session, words};

// Bound both dictionary and postings; messages beyond either limit still get a full text search.
const MAX_CACHED_WORDS: usize = 1_000_000;
const MAX_CACHED_TERMS: usize = 32_000_000;
const MAX_CACHED_MESSAGES: usize = 150_000;

#[derive(Debug, Default)]
pub(super) struct Cache {
    index: words::Index,
    terms: usize,
    entries: usize,
}

impl Cache {
    pub(super) fn open(path: &Path, mailbox: &mailcraft_model::Mailbox) -> Self {
        let file = crate::store::words_file(path);
        if std::fs::symlink_metadata(&file).is_ok_and(|m| !m.is_file() || m.len() > 256 << 20) {
            return Self::default();
        }
        let mut index = words::open_or_new(&file);
        let stale: Vec<_> = index.ids().filter(|id| mailbox.messages.get(id).is_none_or(|m| !index.current(*id, words::fingerprint(m)))).collect();
        if !stale.is_empty() {
            for id in stale {
                index.remove(id);
            }
            index.compact();
        }
        Self { entries: index.len(), terms: index.term_count(), index }
    }
    fn has_room(&self) -> bool {
        self.entries < MAX_CACHED_MESSAGES && self.terms < MAX_CACHED_TERMS && self.index.word_count() < MAX_CACHED_WORDS
    }
    fn remember(&mut self, original: &Arc<Message>, loaded: &Message) {
        if !self.has_room() {
            return;
        }
        let doc = words::Doc::with_hidden(loaded, &loaded.body.text, &loaded.hidden_text, words::fingerprint(original));
        let count = doc.word_count();
        if doc.complete() && self.index.word_count().saturating_add(count) <= MAX_CACHED_WORDS && self.terms.saturating_add(count) <= MAX_CACHED_TERMS
        {
            self.index.insert(doc, Some(original));
            if self.entries.is_multiple_of(128) {
                self.index.flush();
            }
            self.terms = self.terms.saturating_add(count);
            self.entries = self.entries.saturating_add(1);
        }
    }
}

pub(super) fn reader(path: &Path) -> impl Fn(&Path, &ContentRef) -> Result<Arc<Vec<u8>>, String> + use<> {
    let file = crate::io::regular_file(path).ok().filter(|f| f.try_lock_shared().is_ok());
    move |path, r| match &file {
        Some(file) => crate::pst_store::content::fetch_from(file, path, r),
        None => crate::store::fetch(path, r),
    }
}

impl super::Lease {
    pub fn indexed(&self) -> usize {
        self.indexed.load(Ordering::Relaxed)
    }
    /// Builds the index beside the reader in the background. The builder shares the cache but not
    /// the lease, so closing the reader stops it at its next message rather than keeping the
    /// archive locked while the last words are written.
    pub fn warm(self: &Arc<Self>, mailbox: mailcraft_model::Mailbox) {
        let cache = Arc::clone(&self.search);
        let indexed = Arc::clone(&self.indexed);
        let live = Arc::clone(&self.live);
        let path = self.path.clone();
        let started = std::thread::Builder::new().name("archive index".into()).spawn(move || {
            let mut messages: Vec<_> = mailbox.messages.values().collect();
            messages.sort_unstable_by_key(|m| std::cmp::Reverse((m.date, m.id)));
            for batch in messages.chunks(64) {
                if !live.load(Ordering::Acquire) {
                    break;
                }
                let fetch = reader(&path);
                for &m in batch {
                    let mut cache = cache.lock().unwrap_or_else(|error| error.into_inner());
                    if !live.load(Ordering::Acquire) {
                        return;
                    }
                    if cache.index.current(m.id, words::fingerprint(m)) {
                        cache.index.note_seen(m);
                    } else if cache.has_room()
                        && let Ok(loaded) = text_only(m, &path, &fetch)
                    {
                        cache.remember(m, &loaded);
                    }
                    let len = cache.index.len();
                    drop(cache);
                    indexed.store(len, Ordering::Relaxed);
                }
                cache.lock().unwrap_or_else(|error| error.into_inner()).index.flush();
            }
        });
        if let Ok(handle) = started {
            *self.warm.lock().unwrap_or_else(|error| error.into_inner()) = Some(handle);
        }
    }
}

fn text_only(m: &Arc<Message>, path: &Path, fetch: &impl Fn(&Path, &ContentRef) -> Result<Arc<Vec<u8>>, String>) -> Result<Arc<Message>, String> {
    let Some(kept) = m.kept.as_deref() else { return Ok(m.clone()) };
    let text = kept.text.filter(|_| m.body.text.is_empty() || kept.failed);
    let hidden = kept.hidden.filter(|_| m.hidden_text.is_empty() || kept.failed);
    if text.is_none() && hidden.is_none() {
        return Ok(m.clone());
    }
    let mut copy = Message::clone(m);
    if let Some(reference) = text {
        copy.body.text = String::from_utf8_lossy(&fetch(path, &reference)?).into_owned();
    }
    if let Some(reference) = hidden {
        copy.hidden_text = String::from_utf8_lossy(&fetch(path, &reference)?).into_owned();
    }
    Ok(Arc::new(copy))
}

pub(super) fn run(job: SearchJob, fetch: impl Fn(&Path, &ContentRef) -> Result<Arc<Vec<u8>>, String>) -> Result<Searched, String> {
    if job.cancel.load(Ordering::Relaxed) {
        return Err("Archive search cancelled".into());
    }
    let mut session = Session::in_zone(job.mailbox, job.now, job.zone);
    session.prefs = job.prefs;
    session.view.search = job.query;
    let query = session.search_query();
    // Only workers take this lock. A superseded worker stops between messages before the next
    // one continues building the same index; nothing on the UI thread waits for it.
    let mut cache = job.lease.search.lock().unwrap_or_else(|error| error.into_inner());
    if job.cancel.load(Ordering::Relaxed) {
        return Err("Archive search cancelled".into());
    }
    let sets: Vec<_> = (0..query.len()).map(|i| query.words_of(i).map(|(fields, words)| cache.index.matching(words, fields))).collect();
    let mut found = Vec::new();
    let mut unreadable = 0usize;
    let mut last = std::time::Instant::now();
    for (done, m) in session.mailbox.messages.values().enumerate() {
        if let Some(tx) = &job.progress
            && last.elapsed().as_millis() >= 120
        {
            let _ = tx.try_send((done, found.iter().map(|&(_, id)| id).collect()));
            last = std::time::Instant::now();
        }
        if job.cancel.load(Ordering::Relaxed) {
            return Err("Archive search cancelled".into());
        }
        if !query.may_match_without_body(m, |at| session.offset_at(at)) {
            continue;
        }
        if !query.reads_bodies() {
            found.push((m.date, m.id));
            continue;
        }
        let indexed = cache.index.seen(m) || cache.index.current(m.id, words::fingerprint(m));
        let known = indexed.then(|| cache.index.slot_of(m.id)).flatten();
        let verify = Cell::new(false);
        let matches = if let Some(slot) = known {
            query.matches_with(
                m,
                |at| session.offset_at(at),
                |i| {
                    let set = sets.get(i)?.as_ref()?;
                    if !set.has(slot) {
                        return Some(false);
                    }
                    if query.is_address_term(i) {
                        return None;
                    }
                    let (_, words) = query.words_of(i)?;
                    if words.len() <= 1 {
                        return Some(true);
                    }
                    if query.term_reads_body(i) {
                        verify.set(true);
                        return Some(true);
                    }
                    None
                },
            )
        } else {
            verify.set(query.reads_bodies());
            query.matches_in(m, |at| session.offset_at(at))
        };
        let matches = if verify.get() {
            match text_only(m, &job.path, &fetch) {
                Ok(loaded) => {
                    if !indexed {
                        cache.remember(m, &loaded);
                    }
                    query.matches_in(&loaded, |at| session.offset_at(at))
                }
                Err(_) => {
                    unreadable = unreadable.saturating_add(1);
                    false
                }
            }
        } else {
            matches
        };
        if matches {
            found.push((m.date, m.id));
        }
    }
    if job.cancel.load(Ordering::Relaxed) {
        return Err("Archive search cancelled".into());
    }
    cache.index.flush();
    found.sort_unstable_by(|a, b| b.cmp(a));
    Ok(Searched { ids: found.into_iter().map(|(_, id)| id).collect(), unreadable })
}

#[cfg(test)]
#[path = "archive_search_tests.rs"]
mod tests;
