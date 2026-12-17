// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Durable undo journal for the infrastructure pages that [MS-PST] permits changing in place.
//! Message data remains in the PST. The temporary journal contains only the header and maps.

use super::Result;
use mailcraft_pst::writer::update::Commit;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"MCPSTTX2";
const PREFIX: usize = 8 + 8 + 564 + 32;
const LIMIT: u64 = 160 << 20;

/// Bytes transferred through file I/O, before any operating-system cache. These are not
/// physical disk-sector counts. Both borrowed NDB readers and direct transaction I/O pass
/// through this wrapper; journal traffic is recorded separately from mailbox traffic.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct IoStats {
    pub read: u64,
    pub written: u64,
    pub journal_read: u64,
    pub journal_written: u64,
}

pub(super) struct MeasuredFile {
    file: File,
    read: u64,
    written: u64,
}
impl MeasuredFile {
    fn new(file: File) -> Self {
        Self { file, read: 0, written: 0 }
    }
}
impl std::ops::Deref for MeasuredFile {
    type Target = File;
    fn deref(&self) -> &File {
        &self.file
    }
}
impl Read for MeasuredFile {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        let n = self.file.read(bytes)?;
        self.read = self.read.saturating_add(n as u64);
        Ok(n)
    }
}
impl Write for MeasuredFile {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let n = self.file.write(bytes)?;
        self.written = self.written.saturating_add(n as u64);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}
impl Seek for MeasuredFile {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(pos)
    }
}

#[cfg(test)]
#[path = "pst_transaction_tests.rs"]
mod tests;

fn hash(b: &[u8]) -> Vec<u8> {
    ring::digest::digest(&ring::digest::SHA256, b).as_ref().to_vec()
}
fn io<T>(r: std::io::Result<T>) -> Result<T> {
    r.map_err(|e| e.to_string())
}
fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        let parent = path.parent().unwrap_or(Path::new("."));
        io(File::open(parent).and_then(|f| f.sync_all()))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
fn number(b: &[u8], at: usize) -> Result<u64> {
    let v: [u8; 8] = b.get(at..at.saturating_add(8)).ok_or("truncated PST journal")?.try_into().map_err(|_| "invalid PST journal number")?;
    Ok(u64::from_le_bytes(v))
}
fn journal_path(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_os_string();
    p.push(".txn");
    PathBuf::from(p)
}
fn write_at(file: &mut (impl Write + Seek), at: u64, bytes: &[u8]) -> Result<()> {
    io(file.seek(SeekFrom::Start(at)))?;
    io(file.write_all(bytes))
}
fn header(file: &mut (impl Read + Seek)) -> Result<Vec<u8>> {
    let mut h = vec![0; 564];
    io(file.seek(SeekFrom::Start(0)))?;
    io(file.read_exact(&mut h))?;
    Ok(h)
}

fn recover_locked(path: &Path, file: &mut MeasuredFile) -> Result<bool> {
    let jp = journal_path(path);
    let mut j = match crate::io::regular_file(&jp) {
        Ok(f) => f,
        Err(_) if !jp.exists() => return Ok(false),
        Err(e) => return Err(e.to_string()),
    };
    let len = io(j.metadata())?.len();
    if len > LIMIT {
        return Err("PST recovery journal exceeds its limit; both files were preserved".into());
    }
    let mut bytes = Vec::new();
    io(j.read_to_end(&mut bytes))?;
    if bytes.len() < PREFIX
        || bytes.get(..8) != Some(MAGIC)
        || bytes.get(PREFIX - 32..PREFIX) != Some(hash(bytes.get(..PREFIX - 32).ok_or("short PST journal")?).as_slice())
    {
        return Err("PST recovery journal is damaged; the PST and journal were preserved".into());
    }
    let old_len = number(&bytes, 8)?;
    let old_header = bytes.get(16..580).ok_or("missing PST recovery header")?;
    if old_len != number(old_header, 184)? || !(271360..=mailcraft_pst::writer::MAX_FILE_BYTES).contains(&old_len) {
        return Err("invalid PST recovery length".into());
    }
    let now = header(file)?;
    let mut pages = Vec::new();
    let mut committed = false;
    if bytes.len() > PREFIX {
        let frame_len = number(&bytes, PREFIX).ok().and_then(|n| usize::try_from(n).ok()).filter(|n| *n <= LIMIT as usize);
        if let Some(end) = frame_len.and_then(|n| PREFIX.checked_add(8)?.checked_add(n))
            && let Some(frame) = bytes.get(PREFIX + 8..end)
            && frame.len() >= 564 + 8 + 32
            && frame.get(frame.len() - 32..) == Some(hash(frame.get(..frame.len() - 32).ok_or("short recovery frame")?).as_slice())
        {
            let new_header = frame.get(..564).ok_or("missing final PST header")?;
            let count = usize::try_from(number(frame, 564)?).map_err(|_| "PST recovery page count overflow")?;
            if count > 140_000 {
                return Err("too many PST recovery pages".into());
            }
            let mut at = 572usize;
            let mut seen = std::collections::BTreeSet::new();
            for _ in 0..count {
                let offset = number(frame, at)?;
                let size = usize::try_from(number(frame, at + 8)?).map_err(|_| "PST journal page size overflow")?;
                at = at.checked_add(16).ok_or("PST recovery offset overflow")?;
                let amap = offset >= 0x4400 && (offset - 0x4400).is_multiple_of(253952);
                if (offset != 0x4200 && !amap) || size != 512 || offset + 512 > old_len || !seen.insert(offset) {
                    return Err("PST recovery journal names an invalid infrastructure page".into());
                }
                let before = frame.get(at..at + size).ok_or("PST journal page is truncated")?;
                pages.push((offset, before.to_vec()));
                at += size;
            }
            if at != frame.len() - 32 {
                return Err("invalid PST recovery frame length".into());
            }
            if let Some(marker) = bytes.get(end..end + 40)
                && marker.get(..8) == Some(b"COMMIT02")
                && marker.get(8..) == Some(hash(new_header).as_slice())
            {
                let end = number(new_header, 184)?;
                let actual = io(file.metadata())?.len();
                if now != new_header
                    || !(271360..=mailcraft_pst::writer::MAX_FILE_BYTES).contains(&end)
                    || !(end - 0x4400).is_multiple_of(253952)
                    || (actual != end && !(actual == old_len && end < old_len))
                {
                    return Err("committed PST does not match its journal; both files were preserved".into());
                }
                if actual > end {
                    io(file.set_len(end))?;
                    io(file.sync_all())?;
                }
                committed = true;
            }
        } else if now != old_header {
            return Err("incomplete PST journal and changed header; both files were preserved".into());
        }
    } else if now != old_header {
        return Err("PST no longer matches the transaction that created its journal".into());
    }
    if !committed {
        for (offset, before) in pages {
            write_at(file, offset, &before)?;
        }
        io(file.sync_all())?;
        write_at(file, 0, old_header)?;
        io(file.set_len(old_len))?;
        io(file.sync_all())?;
    }
    drop(j);
    io(std::fs::remove_file(&jp))?;
    sync_directory(&jp)?;
    Ok(true)
}

pub fn recover(path: &Path) -> Result<bool> {
    if !journal_path(path).exists() {
        return Ok(false);
    }
    drop(crate::io::regular_file(path).map_err(|e| e.to_string())?);
    let mut file = MeasuredFile::new(io(OpenOptions::new().read(true).write(true).open(path))?);
    io(file.try_lock().map_err(std::io::Error::other))?;
    recover_locked(path, &mut file)
}

pub(super) struct Transaction {
    pub(super) file: MeasuredFile,
    journal: Option<MeasuredFile>,
    path: PathBuf,
    completed: bool,
}
impl Transaction {
    pub(super) fn begin(path: &Path) -> Result<Self> {
        // Refuse links/reparse points using the same rule as mailbox reads.
        drop(crate::io::regular_file(path).map_err(|e| e.to_string())?);
        let mut file = MeasuredFile::new(io(OpenOptions::new().read(true).write(true).open(path))?);
        io(file.try_lock().map_err(std::io::Error::other))?;
        recover_locked(path, &mut file)?;
        let old_len = io(file.metadata())?.len();
        let h = header(&mut file)?;
        let mut options = OpenOptions::new();
        options.write(true).read(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x80000000);
        }
        let mut journal = MeasuredFile::new(io(options.open(journal_path(path)))?);
        let mut prefix = MAGIC.to_vec();
        prefix.extend_from_slice(&old_len.to_le_bytes());
        prefix.extend_from_slice(&h);
        prefix.extend_from_slice(&hash(&prefix));
        if let Err(e) = journal.write_all(&prefix).and_then(|_| journal.sync_all()) {
            drop(journal);
            let _ = std::fs::remove_file(journal_path(path));
            return Err(e.to_string());
        }
        sync_directory(path)?;
        Ok(Self { file, journal: Some(journal), path: path.to_path_buf(), completed: false })
    }
    fn journal(&mut self, plan: &Commit) -> Result<Vec<u8>> {
        let new_header = plan.pages.iter().find(|p| p.offset == 0).ok_or("PST commit is missing header")?.after.clone();
        let old: Vec<_> = plan.pages.iter().filter(|p| p.offset != 0 && p.offset < plan.old_len).collect();
        let mut frame = new_header.clone();
        frame.extend_from_slice(&(old.len() as u64).to_le_bytes());
        for p in old {
            frame.extend_from_slice(&p.offset.to_le_bytes());
            frame.extend_from_slice(&(p.before.len() as u64).to_le_bytes());
            frame.extend_from_slice(&p.before);
        }
        frame.extend_from_slice(&hash(&frame));
        if frame.len() as u64 > LIMIT - PREFIX as u64 - 48 {
            return Err("PST transaction journal is too large".into());
        }
        let j = self.journal.as_mut().ok_or("PST transaction is closed")?;
        io(j.write_all(&(frame.len() as u64).to_le_bytes()))?;
        io(j.write_all(&frame))?;
        io(j.sync_all())?;
        Ok(new_header)
    }
    pub(super) fn commit(mut self, plan: Commit) -> Result<IoStats> {
        io(self.file.sync_all())?;
        let new_header = self.journal(&plan)?;
        // Mark AMaps invalid before their first in-place modification. A journal always
        // restores the original valid header if the process stops anywhere before COMMIT02.
        let mut dirty = header(&mut self.file)?;
        *dirty.get_mut(248).ok_or("PST header too short")? = 0;
        let unique = u32::try_from(number(&dirty, 40)? & 0xFFFFFFFF)
            .map_err(|_| "invalid PST transaction counter")?
            .checked_add(1)
            .ok_or("PST transaction counter exhausted")?;
        dirty.get_mut(40..44).ok_or("PST header too short")?.copy_from_slice(&unique.to_le_bytes());
        let crc = mailcraft_pst::crc32(dirty.get(8..524).ok_or("PST header too short")?);
        dirty.get_mut(524..528).ok_or("PST header too short")?.copy_from_slice(&crc.to_le_bytes());
        let crc = mailcraft_pst::crc32(dirty.get(8..479).ok_or("PST header too short")?);
        dirty.get_mut(4..8).ok_or("PST header too short")?.copy_from_slice(&crc.to_le_bytes());
        // The final valid header is installed only after every infrastructure page is durable.
        write_at(&mut self.file, 0, &dirty)?;
        io(self.file.sync_all())?;
        for p in &plan.pages {
            if p.offset == 0 {
                continue;
            }
            write_at(&mut self.file, p.offset, &p.after)?;
        }
        // Until the commit marker is durable rollback still needs the old tail.
        if plan.new_len >= plan.old_len {
            io(self.file.set_len(plan.new_len))?;
        }
        io(self.file.sync_all())?;
        write_at(&mut self.file, 0, &new_header)?;
        io(self.file.sync_all())?;
        let mut marker = b"COMMIT02".to_vec();
        marker.extend_from_slice(&hash(&new_header));
        let j = self.journal.as_mut().ok_or("PST transaction is closed")?;
        io(j.write_all(&marker))?;
        io(j.sync_all())?;
        let stats = IoStats { read: self.file.read, written: self.file.written, journal_read: j.read, journal_written: j.written };
        self.completed = true;
        self.journal = None;
        if plan.new_len < plan.old_len {
            io(self.file.set_len(plan.new_len))?;
            io(self.file.sync_all())?;
        }
        // A durable commit marker makes failed/late deletion harmless to recovery.
        if let Err(e) = std::fs::remove_file(journal_path(&self.path)).map_err(|e| e.to_string()).and_then(|_| sync_directory(&self.path)) {
            log::warn!("PST journal cleanup deferred: {e}");
        }
        Ok(stats)
    }
}
impl Drop for Transaction {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        self.journal = None;
        if let Err(e) = recover_locked(&self.path, &mut self.file) {
            log::error!("PST transaction needs recovery on next open: {e}");
        }
    }
}
