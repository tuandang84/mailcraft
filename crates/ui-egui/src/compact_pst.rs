// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! PST maintenance runs through the engine's store on the host's worker thread.
use crate::MailApp;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, TryRecvError},
};

pub(crate) struct Pending {
    path: PathBuf,
    rev: u64,
    result: Receiver<Result<Value, String>>,
}

pub(crate) fn start(app: &mut MailApp) -> Option<Result<Value, String>> {
    let worker = app.services.compact_pst.as_ref()?;
    if app.compacting_pst.is_some() {
        return Some(Err(tl!("PST compaction is already running").into()));
    }
    if app.services.saver.as_ref().is_some_and(|saver| saver.progress().is_some()) {
        return Some(Err(tl!("Wait for the current save to finish before compacting").into()));
    }
    if app.session.importing_pst() {
        return Some(Err(tl!("Wait for the import to finish before compacting").into()));
    }
    let Some(path) = app.session.path.as_ref().filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pst"))) else {
        return Some(Err(tl!("Open a working PST first").into()));
    };
    let result = worker(path.clone(), app.session.mailbox.clone());
    app.compacting_pst = Some(Pending { path: path.clone(), rev: app.session.rev(), result });
    app.status(tl!("Compacting PST…"));
    Some(Ok(json!({"pending": "compactPst"})))
}

pub(crate) fn poll(app: &mut MailApp) {
    let Some(pending) = &app.compacting_pst else { return };
    let result = match pending.result.try_recv() {
        Ok(result) => result,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Err(tl!("PST compaction stopped; the original database was preserved").into()),
    };
    let Some(pending) = app.compacting_pst.take() else { return };
    match result {
        Ok(report) => {
            if app.session.path.as_ref() == Some(&pending.path) && app.session.rev() == pending.rev {
                app.saved_rev = app.saved_rev.max(pending.rev);
                app.session.dirty = false;
                app.session.note_saved();
            }
            let bytes = report.get("reclaimed").and_then(Value::as_u64).unwrap_or(0);
            app.status(crate::i18n::fmt(tl!("PST compacted. Reclaimed {size} MiB."), &[("size", &format!("{:.1}", bytes as f64 / 1_048_576.0))]));
        }
        Err(error) => app.status(crate::i18n::fmt(tl!("Couldn't compact PST: {error}"), &[("error", &error)])),
    }
}
