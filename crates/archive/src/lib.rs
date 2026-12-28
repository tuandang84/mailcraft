// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Local archive. Independent Zstd frames; the small catalogue never loads bodies.
#![cfg(not(target_arch = "wasm32"))]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
use rayon::prelude::*;
use rusqlite::{Connection, OpenFlags, params};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const CAP: usize = 64 << 20;
const NATIVE_CAP: usize = 384 << 20;
pub struct Native {
    pub folder: String,
    pub sender: String,
    pub subject: String,
    pub date: i64,
    pub fingerprint: [u8; 32],
    pub data: Vec<u8>,
}
pub struct Entry {
    pub id: i64,
    pub folder: String,
    pub subject: String,
    pub sender: String,
    pub date: i64,
    pub bytes: u32,
}
pub struct Store(Connection);
struct Frame {
    compressed: Vec<u8>,
    hash: Vec<u8>,
    subject: String,
    sender: String,
    date: i64,
}
fn payload(raw: &[u8]) -> Result<&[u8]> {
    if raw.starts_with(b"From ") {
        return raw.splitn(2, |&c| c == b'\n').nth(1).ok_or_else(|| "missing envelope".into());
    }
    Ok(raw)
}
fn encode(raw: &[u8]) -> Result<Frame> {
    if raw.is_empty() || raw.len() > CAP {
        return Err("invalid message size".into());
    }
    let body = payload(raw)?;
    let head = body.get(..body.len().min(256 * 1024)).unwrap_or_default();
    let end = head
        .windows(4)
        .position(|v| v == b"\r\n\r\n")
        .map(|x| x + 4)
        .or_else(|| head.windows(2).position(|v| v == b"\n\n").map(|x| x + 2))
        .unwrap_or(head.len());
    let m = mailcraft_mime::parse(head.get(..end).unwrap_or_default());
    let clean =
        |s: String| s.chars().filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')).take(1024).collect();
    let compressed = zstd::bulk::compress(raw, 6)?;
    Ok(Frame {
        compressed,
        hash: Sha256::digest(raw).to_vec(),
        subject: clean(m.subject),
        sender: clean(format!("{} {}", m.from.name, m.from.email)),
        date: m.date,
    })
}
impl Store {
    pub fn rolling(path: &Path, key: &str, create: bool) -> Result<Self> {
        let store = if create && !path.exists() {
            let db = Self::create(path)?;
            db.0.execute_batch("BEGIN; CREATE TABLE owner(binding TEXT NOT NULL); CREATE TABLE native(id INTEGER PRIMARY KEY REFERENCES mail(id), fingerprint BLOB UNIQUE NOT NULL); PRAGMA user_version=2;")?;
            db.0.execute("INSERT INTO owner VALUES(?)", [key])?;
            db.0.execute_batch("COMMIT")?;
            db
        } else {
            Self::open(path, true)?
        };
        store.check_owner(key)?;
        store.0.execute_batch("PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;")?;
        Ok(store)
    }
    pub fn is_native(&self) -> Result<bool> {
        Ok(self.0.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? == 2)
    }
    pub fn check_owner(&self, key: &str) -> Result<()> {
        if !self.is_native()? || self.0.query_row("SELECT binding FROM owner", [], |r| r.get::<_, String>(0))? != key {
            return Err("Wrong rolling archive".into());
        }
        Ok(())
    }
    pub fn native(&self, id: i64) -> Result<Vec<u8>> {
        read_limit(&self.0, id, NATIVE_CAP)
    }
    pub fn lookup(&self, fingerprint: &[u8; 32]) -> Result<Option<i64>> {
        use rusqlite::OptionalExtension;
        Ok(self.0.query_row("SELECT id FROM native WHERE fingerprint=?", [fingerprint.as_slice()], |r| r.get(0)).optional()?)
    }
    pub fn append_native(&mut self, batch: Vec<Native>) -> Result<()> {
        let frames = batch
            .into_par_iter()
            .map(|m| -> Result<_> {
                if m.data.is_empty() || m.data.len() > NATIVE_CAP {
                    return Err("Oversized native message".into());
                }
                let frame = Frame {
                    compressed: zstd::bulk::compress(&m.data, 6)?,
                    hash: Sha256::digest(&m.data).to_vec(),
                    subject: m.subject,
                    sender: m.sender,
                    date: m.date,
                };
                Ok((m.folder, m.fingerprint, m.data.len(), frame))
            })
            .collect::<Result<Vec<_>>>()?;
        let tx = self.0.transaction()?;
        for (folder, hash, len, frame) in frames {
            let id = insert(&tx, &folder, len, frame)?;
            tx.execute("INSERT INTO native VALUES(?,?)", params![id, hash.as_slice()])?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn create(path: &Path) -> Result<Self> {
        File::create_new(path)?;
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA application_id=1296253238; PRAGMA user_version=1;
        CREATE TABLE mail(id INTEGER PRIMARY KEY,folder TEXT NOT NULL,subject TEXT NOT NULL,sender TEXT NOT NULL,date INTEGER NOT NULL,bytes INTEGER NOT NULL,hash BLOB NOT NULL);
        CREATE TABLE frames(id INTEGER PRIMARY KEY REFERENCES mail(id),data BLOB NOT NULL);
        CREATE INDEX recent ON mail(date DESC,id DESC);")?;
        Ok(Self(db))
    }
    pub fn open(path: &Path, write: bool) -> Result<Self> {
        let db = Connection::open_with_flags(path, if write { OpenFlags::SQLITE_OPEN_READ_WRITE } else { OpenFlags::SQLITE_OPEN_READ_ONLY })?;
        db.execute_batch("PRAGMA trusted_schema=OFF;")?;
        if db.query_row("PRAGMA application_id", [], |r| r.get::<_, i64>(0))? != 1296253238
            || !matches!(db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?, 1 | 2)
        {
            return Err("unrecognized archive".into());
        }
        Ok(Self(db))
    }
    pub fn list(&self) -> Result<Vec<Entry>> {
        let mut q = self.0.prepare("SELECT id,folder,subject,sender,date,bytes FROM mail ORDER BY date DESC,id DESC")?;
        let rows = q.query_map([], |r| {
            Ok(Entry { id: r.get(0)?, folder: r.get(1)?, subject: r.get(2)?, sender: r.get(3)?, date: r.get(4)?, bytes: r.get(5)? })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
    pub fn eml(&self, id: i64) -> Result<Vec<u8>> {
        if self.is_native()? {
            return Err("Open native mail with MailCraft".into());
        }
        let raw = read(&self.0, id)?;
        let mut out = Vec::new();
        if !raw.starts_with(b"From ") {
            return Ok(raw);
        }
        for line in payload(&raw)?.split_inclusive(|&c| c == b'\n') {
            let escaped = line.starts_with(b">") && line.iter().skip_while(|&&c| c == b'>').take(5).copied().eq(b"From ".iter().copied());
            out.extend_from_slice(if escaped { line.get(1..).unwrap_or_default() } else { line });
        }
        Ok(out)
    }
    /// Reconstruct a Thunderbird folder in original order, including its separators and flags.
    pub fn restore_mbox(&self, folder: &str, target: &Path) -> Result<usize> {
        let mut q = self.0.prepare("SELECT id FROM mail WHERE folder=? ORDER BY id")?;
        let mut ids = q.query_map([folder], |r| r.get(0))?.peekable();
        if ids.peek().is_none() || target.exists() {
            return Err("missing folder or output already exists".into());
        }
        let stage = target.with_extension("partial");
        let mut out = File::create_new(&stage)?;
        let mut count = 0;
        for id in ids {
            let raw = read(&self.0, id?)?;
            if !raw.starts_with(b"From ") {
                return Err("only original mbox folders can be restored this way".into());
            }
            out.write_all(&raw)?;
            count += 1;
        }
        out.sync_all()?;
        drop(out);
        std::fs::hard_link(&stage, target)?;
        std::fs::remove_file(stage)?;
        Ok(count)
    }
    pub fn copy_eml(&mut self, bytes: &[u8]) -> Result<i64> {
        if self.is_native()? {
            return Err("Use the rolling archive worker".into());
        }
        let frame = encode(bytes)?;
        let tx = self.0.transaction()?;
        if let Some(id) = tx
            .prepare("SELECT id FROM mail WHERE folder='MailCraft' AND hash=?")?
            .query_map([&frame.hash], |r| r.get::<_, i64>(0))?
            .next()
            .transpose()?
        {
            if read(&tx, id)? == bytes {
                return Ok(id);
            }
            return Err("digest mismatch".into());
        }
        let id = insert(&tx, "MailCraft", bytes.len(), frame)?;
        if read(&tx, id)? != bytes {
            return Err("verification failed".into());
        }
        tx.commit()?;
        Ok(id)
    }
}
fn insert(db: &Connection, folder: &str, n: usize, f: Frame) -> Result<i64> {
    db.execute(
        "INSERT INTO mail(folder,subject,sender,date,bytes,hash) VALUES(?,?,?,?,?,?)",
        params![folder, f.subject, f.sender, f.date, u32::try_from(n)?, f.hash],
    )?;
    let id = db.last_insert_rowid();
    db.execute("INSERT INTO frames VALUES(?,?)", params![id, f.compressed])?;
    Ok(id)
}
fn read(db: &Connection, id: i64) -> Result<Vec<u8>> {
    read_limit(db, id, CAP)
}
fn read_limit(db: &Connection, id: i64, cap: usize) -> Result<Vec<u8>> {
    let (size, hash, data): (u32, Vec<u8>, Vec<u8>) = db.query_row(
        "SELECT bytes,hash,data FROM mail JOIN frames USING(id) WHERE id=? AND length(data)<=? AND length(hash)=32",
        params![id, i64::try_from(zstd::zstd_safe::compress_bound(cap))?],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let size = usize::try_from(size)?;
    if size > cap {
        return Err("message too large".into());
    }
    let bytes = zstd::bulk::decompress(&data, size)?;
    if bytes.len() != size || Sha256::digest(&bytes).as_slice() != hash {
        return Err("damaged archive record".into());
    }
    Ok(bytes)
}

fn flush(db: &mut Connection, folder: &str, batch: &mut Vec<Vec<u8>>) -> Result<()> {
    let frames = batch.par_iter().map(|raw| encode(raw)).collect::<Result<Vec<_>>>()?;
    let tx = db.transaction()?;
    for (raw, frame) in batch.drain(..).zip(frames) {
        insert(&tx, folder, raw.len(), frame)?;
    }
    tx.commit()?;
    Ok(())
}
// Thunderbird sometimes has a damaged or non-dated envelope. Require its status
// header too: a bare From line in a quoted conversation is not a delimiter.
fn import_file(db: &mut Connection, path: &Path, folder: &str) -> Result<(usize, u64, Vec<u8>)> {
    let file = File::open(path)?;
    let before = file.metadata()?;
    if !before.is_file() {
        return Err("expected regular mbox".into());
    }
    let mut input = BufReader::with_capacity(1 << 20, file);
    let mut raw = Vec::new();
    let mut batch = Vec::new();
    let mut total = 0;
    let mut count = 0;
    let mut hash = Sha256::new();
    let mut line = Vec::new();
    let mut candidate = None;
    loop {
        line.clear();
        if (&mut input).take(CAP as u64 + 1).read_until(b'\n', &mut line)? == 0 {
            break;
        }
        if let Some(offset) = candidate.take()
            && line.starts_with(b"X-Mozilla-Status:")
            && offset > 0
        {
            let next = raw.split_off(offset);
            total += raw.len();
            count += 1;
            batch.push(std::mem::replace(&mut raw, next));
            if total >= 64 << 20 || batch.len() >= 512 {
                flush(db, folder, &mut batch)?;
                total = 0;
            }
        }
        if line.starts_with(b"From ") {
            candidate = Some(raw.len());
        }
        if raw.len().saturating_add(line.len()) > CAP {
            return Err("oversized Thunderbird record or unrecognized separator".into());
        }
        hash.update(&line);
        raw.extend_from_slice(&line);
    }
    if !raw.starts_with(b"From ") {
        return Err("not Thunderbird mbox".into());
    }
    batch.push(raw);
    flush(db, folder, &mut batch)?;
    count += 1;
    if before.modified()? != path.metadata()?.modified()? || before.len() != path.metadata()?.len() {
        return Err("source changed".into());
    }
    Ok((count, before.len(), hash.finalize().to_vec()))
}
pub fn import(dest: &Path, files: &[std::path::PathBuf]) -> Result<()> {
    if files.is_empty() || dest.exists() {
        return Err("supply source files and a new destination".into());
    }
    let stage = dest.with_extension("partial");
    let mut store = Store::create(&stage)?;
    let mut expected = Vec::new();
    for path in files {
        let name = path.file_name().and_then(|s| s.to_str()).ok_or("invalid folder")?;
        if expected.iter().any(|(n, _, _)| *n == name) {
            return Err("duplicate folder name".into());
        }
        let (count, bytes, digest) = import_file(&mut store.0, path, name)?;
        println!("Stored {count} records, {bytes} bytes");
        expected.push((name, count, digest));
    }
    drop(store);
    let store = Store::open(&stage, false)?;
    if store.0.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? != "ok" {
        return Err("database check failed".into());
    }
    let mut q = store.0.prepare("SELECT id FROM mail WHERE folder=? ORDER BY id")?;
    for (name, count, digest) in expected {
        let mut hash = Sha256::new();
        let mut actual = 0;
        for id in q.query_map([name], |r| r.get(0))? {
            hash.update(read(&store.0, id?)?);
            actual += 1;
        }
        if count != actual || hash.finalize().as_slice() != digest {
            return Err("mbox verification failed".into());
        }
        println!("Verified {actual} records, complete mbox SHA-256 matches");
    }
    drop(q);
    drop(store);
    std::fs::hard_link(&stage, dest)?;
    std::fs::remove_file(stage)?;
    Ok(())
}
#[cfg(test)]
mod tests;
