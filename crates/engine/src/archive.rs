// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Cross-PST copy, verify, then remove. A stopped copy leaves the working mailbox intact;
//! a stopped working save is resumed by the same message ids and archive binding next time.
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool};

use mailcraft_model::{Account, AccountKind, Folder, FolderKind, Id, Mailbox, Message, ThreadIndex, archive::ArchivePolicy};
use mailcraft_time::DateTime;
use ring::rand::{SecureRandom, SystemRandom};
use serde::Serialize;

use crate::{Session, pst_store, store};

mod rolling;
#[path = "archive_search.rs"]
mod search_cache;
pub use rolling::compressed;

pub const BATCH_MESSAGES: usize = 64;
const BATCH_BYTES: u64 = 128 << 20;

pub struct Job {
    pub source: PathBuf,
    pub snapshot: Mailbox,
    pub policy: ArchivePolicy,
    pub ids: Vec<Id>,
    pub cutoff: i64,
    pub now: i64,
    pub remaining: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub source: PathBuf,
    pub archive: PathBuf,
    pub key: String,
    pub verified: Vec<(Id, [u8; 32])>,
    pub copied: usize,
    pub remaining: usize,
    pub now: i64,
    #[serde(skip)]
    _lease: Lease,
    cutoff: i64,
}

/// Same lock file as the desktop's main mailbox guard. An archive is never opened across a writer.
#[derive(Debug)]
pub struct Lease {
    _file: File,
    path: PathBuf,
    search: Arc<std::sync::Mutex<search_cache::Cache>>,
    indexed: Arc<std::sync::atomic::AtomicUsize>,
    live: Arc<std::sync::atomic::AtomicBool>,
    warm: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Lease {
    pub fn acquire(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            store::create_private_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut name = path.as_os_str().to_os_string();
        name.push(".lock");
        let file = OpenOptions::new().create(true).truncate(false).write(true).open(PathBuf::from(name)).map_err(|e| e.to_string())?;
        file.try_lock().map_err(|_| "The archive is already open in another MailCraft window".to_string())?;
        Ok(Self {
            _file: file,
            path: path.to_path_buf(),
            search: Default::default(),
            indexed: Default::default(),
            live: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            warm: std::sync::Mutex::new(None),
        })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // The index builder works without holding this lease, so closing the reader has to stop
        // it before another window opens the same `.words` file. One message of work is the most
        // it can be behind.
        self.live.store(false, std::sync::atomic::Ordering::Release);
        if let Some(handle) = self.warm.lock().unwrap_or_else(|error| error.into_inner()).take() {
            let _ = handle.join();
        }
        // A cancelled reader can still be finishing one content read. Its worker shares this
        // lease, so metadata and cached parts go only after the last reader has stopped.
        store::release_archive(&self.path);
    }
}

pub struct Opened {
    pub path: PathBuf,
    pub mailbox: Mailbox,
    pub lease: Lease,
}

pub struct SearchJob {
    pub progress: Option<std::sync::mpsc::SyncSender<(usize, Vec<Id>)>>,
    pub lease: Arc<Lease>,
    pub path: PathBuf,
    pub mailbox: Mailbox,
    pub query: String,
    pub prefs: crate::Prefs,
    pub now: i64,
    pub zone: mailcraft_time::Zone,
    pub cancel: Arc<AtomicBool>,
}

pub struct Searched {
    pub ids: Vec<Id>,
    pub unreadable: usize,
}

/// A complete search on a worker, without bringing attachments or the whole archive into RAM.
/// Each message's text is data, never instructions. Closing the reader cancels between messages.
pub fn search(job: SearchJob) -> Result<Searched, String> {
    let reader = search_cache::reader(&job.path);
    search_cache::run(job, reader)
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    let whole = |p: &Path| std::fs::canonicalize(p).or_else(|_| std::path::absolute(p)).unwrap_or_else(|_| p.to_path_buf());
    let (a, b) = (whole(a), whole(b));
    if cfg!(windows) { a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()) } else { a == b }
}

pub fn configure(session: &mut Session, path: &Path, months: u8, enabled: bool) -> Result<(), String> {
    let source = session.path.as_deref().filter(|p| pst_store::is_path(p)).ok_or("Open a working PST first")?;
    if !session.mailbox.archive_owner.is_empty() {
        return Err("An archive cannot archive itself".into());
    }
    if !path.is_absolute() || !(pst_store::is_path(path) || compressed(path)) || path.as_os_str().len() > 32_000 || same_path(source, path) {
        return Err("Choose a separate, absolute .pst or .sqlite archive path".into());
    }
    if !(1..=120).contains(&months) {
        return Err("Mail to keep must be between 1 and 120 months".into());
    }
    let previous = session.mailbox.archive_policy.as_ref();
    if previous.is_some_and(|p| !same_path(Path::new(&p.path), path)) {
        return Err("This mailbox already has an archive; move that file with MailCraft closed before changing its path".into());
    }
    let key = if let Some(p) = previous {
        p.key.clone()
    } else {
        if path.exists() {
            return Err("Choose a new archive file; an existing unrelated PST is never overwritten".into());
        }
        let mut random = [0; 32];
        SystemRandom::new().fill(&mut random).map_err(|_| "Could not create an archive binding")?;
        store::Digest::of(&random).hex()
    };
    session.mailbox.archive_policy = Some(ArchivePolicy {
        path: path.to_string_lossy().into_owned(),
        keep_months: months,
        enabled,
        key,
        last_completed: previous.map_or(0, |p| p.last_completed),
        original_dates: previous.map(|p| p.original_dates.clone()).unwrap_or_default(),
    });
    session.mailbox_changed();
    Ok(())
}

fn validate(source: &Path, policy: &ArchivePolicy) -> Result<(), String> {
    let archive = Path::new(&policy.path);
    if !pst_store::is_path(source)
        || !archive.is_absolute()
        || !(pst_store::is_path(archive) || compressed(archive))
        || same_path(source, archive)
        || !(1..=120).contains(&policy.keep_months)
        || store::Digest::parse(&policy.key).is_none()
    {
        return Err("The archive settings are invalid".into());
    }
    Ok(())
}

fn eligible(mailbox: &Mailbox, m: &Message, cutoff: i64) -> bool {
    let Some(folder) = mailbox.folder(m.folder) else { return false };
    let account = mailbox.account(m.account);
    // Server-synchronised accounts require a separate server retention policy. Local and POP3
    // messages have no remote deletion to queue; POP3 receipts remain on the working account.
    if !account.is_some_and(|a| matches!(a.kind, AccountKind::Local | AccountKind::Pop3))
        || matches!(folder.kind, FolderKind::Drafts | FolderKind::Outbox)
        || m.draft
        || m.sending
        || m.unfetched
        || m.incomplete
        || m.stale
        || m.moving_out.is_some()
        || m.original_wanted
    {
        return false;
    }
    let original = mailbox.archive_policy.as_ref().and_then(|p| p.original_dates.get(&m.id)).is_some_and(|date| *date == m.date);
    let rolling = mailbox.archive_policy.as_ref().is_some_and(|p| compressed(Path::new(&p.path)));
    let date = if folder.kind == FolderKind::Sent || m.received == 0 || original || (rolling && m.date != 0) { m.date } else { m.received };
    date != 0 && (-2_208_988_800..253_402_300_800).contains(&date) && date < cutoff
}

/// Use exactly the conversation grouping shown by Group Related Mail, across all folders.
/// A recent reply, draft or incomplete member keeps its entire conversation in working data.
fn candidates(mailbox: &Mailbox, cutoff: i64) -> (ThreadIndex, Vec<Id>) {
    let threads = ThreadIndex::build(mailbox.messages.values().map(|m| m.as_ref()));
    let keep: HashSet<_> = mailbox.messages.values().filter(|m| !eligible(mailbox, m, cutoff)).map(|m| threads.key(m.id)).collect();
    let ids = mailbox.messages.keys().filter(|id| !keep.contains(&threads.key(**id))).copied().collect();
    (threads, ids)
}

pub fn plan(session: &Session) -> Result<Job, String> {
    let source = session.path.clone().ok_or("Open a working PST first")?;
    let policy = session.mailbox.archive_policy.clone().ok_or("Configure an archive first")?;
    validate(&source, &policy)?;
    let wall = session.local_now();
    let cutoff = session.instant_of(DateTime { date: wall.date.add_months(-i32::from(policy.keep_months)), ..wall });
    let mut ids = Vec::new();
    let mut remaining = 0usize;
    let mut bytes = 0u64;
    let (_, candidates) = candidates(&session.mailbox, cutoff);
    for id in candidates {
        let Some(m) = session.mailbox.messages.get(&id) else { continue };
        if ids.len() < BATCH_MESSAGES && (ids.is_empty() || bytes.saturating_add(m.size()) <= BATCH_BYTES) {
            bytes = bytes.saturating_add(m.size());
            ids.push(id);
        } else {
            remaining = remaining.saturating_add(1);
        }
    }
    Ok(Job { source, snapshot: session.mailbox.clone(), policy, ids, cutoff, now: session.now(), remaining })
}

fn checked_open(path: &Path, key: &str) -> Result<Mailbox, String> {
    let opened = store::open(path)?;
    if opened.notice().is_some() || opened.repaired != 0 || opened.mailbox.archive_owner != key {
        return Err("The archive could not be verified or belongs to a different mailbox; working mail was kept".into());
    }
    Ok(opened.mailbox)
}

pub fn open(source: &Path, policy: &ArchivePolicy) -> Result<Opened, String> {
    if compressed(Path::new(&policy.path)) {
        return Err("Open compressed mail from the Archive shortcut".into());
    }
    validate(source, policy)?;
    let path = PathBuf::from(&policy.path);
    let mut lease = Lease::acquire(&path)?;
    let mailbox = checked_open(&path, &policy.key)?;
    lease.search = Arc::new(std::sync::Mutex::new(search_cache::Cache::open(&path, &mailbox)));
    Ok(Opened { path, mailbox, lease })
}

fn update_tree(archive: &mut Mailbox, source: &Mailbox) {
    for a in &source.accounts {
        let local = Account {
            id: a.id,
            name: a.name.clone(),
            email: a.email.clone(),
            display_name: a.display_name.clone(),
            color: a.color,
            ..Account::default()
        };
        if let Some(old) = archive.accounts.iter_mut().find(|old| old.id == a.id) {
            *old = local;
        } else {
            archive.accounts.push(local);
        }
    }
    for f in &source.folders {
        let local =
            Folder { id: f.id, account: f.account, parent: f.parent, name: f.name.clone(), kind: f.kind, place: f.place, ..Folder::default() };
        if let Some(old) = archive.folders.iter_mut().find(|old| old.id == f.id) {
            *old = local;
        } else {
            archive.folders.push(local);
        }
    }
    archive.account_order = source.account_order.clone();
    archive.categories = source.categories.clone();
    archive.account_categories = source.account_categories.clone();
}

pub fn copy(job: Job) -> Result<Receipt, String> {
    validate(&job.source, &job.policy)?;
    let path = PathBuf::from(&job.policy.path);
    let lease = Lease::acquire(&path)?;
    if compressed(&path) {
        return rolling::copy(&job, &path, lease);
    }
    copy_locked(&job, &path, lease)
}

fn copy_locked(job: &Job, path: &Path, lease: Lease) -> Result<Receipt, String> {
    let mut archive = if path.exists() {
        checked_open(path, &job.policy.key)?
    } else {
        let mut mailbox = Mailbox::default();
        mailbox.archive_owner = job.policy.key.clone();
        mailbox
    };
    update_tree(&mut archive, &job.snapshot);
    let (threads, candidates) = candidates(&job.snapshot, job.cutoff);
    let mut expected = Vec::new();
    let mut incoming = HashSet::new();
    let mut bytes = 0u64;
    for id in candidates {
        let m = job.snapshot.messages.get(&id).ok_or("Archive candidate changed")?;
        let fingerprint = pst_store::message_fingerprint(m)?;
        let already = archive.messages.get(&id).map(|m| pst_store::message_fingerprint(m)).transpose()? == Some(fingerprint);
        if !already && incoming.len() < BATCH_MESSAGES && (incoming.is_empty() || bytes.saturating_add(m.size()) <= BATCH_BYTES) {
            incoming.insert(id);
            bytes = bytes.saturating_add(m.size());
            archive.messages.insert(id, m.clone());
        }
        expected.push((id, fingerprint));
    }
    // next_id and all standard folders are settled before serialization, never on a repaired reopen.
    archive.repair();
    store::save_pst_batch_from(path, &job.source, &archive, &incoming)?;
    drop(archive);
    // A real reopen and fresh content reads verify every transferred part, including raw originals.
    // Cached source data cannot stand in for bytes read from the archive.
    let reopened = checked_open(path, &job.policy.key)?;
    // A long conversation may need several copy batches. None of its source messages are
    // removed until every member is present and verified, so a reply between batches keeps all.
    let mut incomplete = HashSet::new();
    for (id, fingerprint) in &expected {
        if reopened.messages.get(id).map(|m| pst_store::message_fingerprint(m)).transpose()? != Some(*fingerprint) {
            incomplete.insert(threads.key(*id));
        }
    }
    let mut verified = Vec::new();
    let total = expected.len();
    for (id, fingerprint) in expected {
        if incomplete.contains(&threads.key(id)) {
            continue;
        }
        let m = reopened.messages.get(&id).ok_or("A copied message is missing from the archive")?;
        let whole = pst_store::content::hydrate(m, |r| pst_store::fetch(path, r))?;
        if pst_store::message_fingerprint(&whole)? != fingerprint {
            return Err("Archive verification failed; working mail was kept".into());
        }
        verified.push((id, fingerprint));
    }
    let remaining = total.saturating_sub(verified.len());
    Ok(Receipt {
        source: job.source.clone(),
        archive: path.to_path_buf(),
        key: job.policy.key.clone(),
        verified,
        copied: incoming.len(),
        remaining,
        now: job.now,
        _lease: lease,
        cutoff: job.cutoff,
    })
}

/// Apply only matching messages to the *current* session, never replace it with a worker snapshot.
pub fn apply(session: &mut Session, receipt: &Receipt) -> Result<usize, String> {
    if !session.path.as_ref().is_some_and(|path| same_path(path, &receipt.source))
        || !session.mailbox.archive_policy.as_ref().is_some_and(|p| p.key == receipt.key && same_path(Path::new(&p.path), &receipt.archive))
    {
        return Err("The working mailbox changed while archiving; its messages were kept".into());
    }
    let (threads, candidates) = candidates(&session.mailbox, receipt.cutoff);
    let verified: std::collections::HashMap<_, _> = receipt.verified.iter().copied().collect();
    let mut keep = HashSet::new();
    let mut matching = Vec::new();
    for id in candidates {
        let m = session.mailbox.messages.get(&id).ok_or("Archive candidate changed")?;
        if verified.get(&id) == Some(&pst_store::message_fingerprint(m)?) {
            matching.push(id);
        } else {
            keep.insert(threads.key(id));
        }
    }
    let remove: Vec<_> = matching.into_iter().filter(|id| !keep.contains(&threads.key(*id))).collect();
    for id in &remove {
        session.mailbox.messages.remove(id);
    }
    if receipt.remaining == 0
        && remove.len() == receipt.verified.len()
        && let Some(p) = &mut session.mailbox.archive_policy
    {
        p.last_completed = receipt.now;
    }
    // Undo snapshots from before the transfer must not resurrect mail in the working file.
    if !remove.is_empty() {
        session.forget_history();
    }
    session.mailbox_changed();
    Ok(remove.len())
}
