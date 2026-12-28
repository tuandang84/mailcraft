// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Native messages keep all PST metadata and parts, including the raw original when available.
use super::*;
use mailcraft_archive::{Native, Store};
pub fn compressed(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("sqlite"))
}

pub(super) fn copy(job: &Job, path: &Path, lease: Lease) -> Result<Receipt, String> {
    let (threads, all) = candidates(&job.snapshot, job.cutoff);
    let groups: HashSet<_> = job.ids.iter().map(|id| threads.key(*id)).collect();
    let mut db = Store::rolling(path, &job.policy.key, job.policy.last_completed == 0).map_err(|e| e.to_string())?;
    let mut batch = Vec::new();
    let mut expected = Vec::new();
    let mut copied = 0;
    let mut bytes = 0usize;
    for &id in &all {
        if !groups.contains(&threads.key(id)) {
            continue;
        }
        let m = job.snapshot.message(id).ok_or("Missing message")?;
        let fingerprint = pst_store::message_fingerprint(m)?;
        expected.push((id, fingerprint));
        if db.lookup(&fingerprint).map_err(|e| e.to_string())?.is_some() {
            continue;
        }
        let whole = pst_store::content::hydrate(m, |r| pst_store::fetch(&job.source, r))?;
        let data = serde_json::to_vec(&whole).map_err(|e| e.to_string())?;
        let email = &job.snapshot.account(m.account).ok_or("Missing account")?.email;
        bytes = bytes.saturating_add(data.len());
        batch.push(Native {
            folder: format!("{email}/{}", job.snapshot.folder_path(m.folder)),
            sender: format!("{} {}", m.from.name, m.from.email),
            subject: m.subject.clone(),
            date: if m.date == 0 { m.received } else { m.date },
            fingerprint,
            data,
        });
        copied += 1;
        if bytes >= 64 << 20 || batch.len() >= 256 {
            db.append_native(std::mem::take(&mut batch)).map_err(|e| e.to_string())?;
            bytes = 0;
        }
    }
    if !batch.is_empty() {
        db.append_native(batch).map_err(|e| e.to_string())?;
    }
    drop(db);
    let check = Store::open(path, false).map_err(|e| e.to_string())?;
    check.check_owner(&job.policy.key).map_err(|e| e.to_string())?;
    for (_, fingerprint) in &expected {
        let row = check.lookup(fingerprint).map_err(|e| e.to_string())?.ok_or("Missing archive record")?;
        let raw = check.native(row).map_err(|e| e.to_string())?;
        let restored: Message = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        if pst_store::message_fingerprint(&restored)? != *fingerprint {
            return Err("Archive verification failed; working mail was kept".into());
        }
    }
    Ok(Receipt {
        source: job.source.clone(),
        archive: path.to_owned(),
        key: job.policy.key.clone(),
        remaining: all.len().saturating_sub(expected.len()),
        verified: expected,
        copied,
        now: job.now,
        _lease: lease,
        cutoff: job.cutoff,
    })
}
