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

#[derive(Default)]
pub(crate) struct Preview {
    key: Option<(PathBuf, u64)>,
    pub(super) pending: Option<Receiver<Result<Value, String>>>,
    estimate: Option<(u64, u64)>,
    retry: f64,
}

pub(crate) fn estimate(app: &mut MailApp) -> Option<u64> {
    let worker = app.services.preview_pst.as_ref()?;
    let path = app.session.path.as_ref()?;
    let rev = app.session.rev();
    let state = &mut app.pst_preview;
    if app.compacting_pst.is_some() || app.session.dirty || app.session.importing_pst() {
        return None;
    }
    if state.key.as_ref().is_none_or(|(p, r)| p != path || *r != rev) {
        if state.pending.as_ref().is_some_and(|rx| matches!(rx.try_recv(), Err(TryRecvError::Empty))) {
            return None;
        }
        state.key = Some((path.clone(), rev));
        state.estimate = None;
        state.pending = Some(worker(path.clone()));
    }
    if let Some(rx) = &state.pending {
        match rx.try_recv() {
            Ok(Ok(value)) => state.estimate = value.get("before").and_then(Value::as_u64).zip(value.get("reclaimed").and_then(Value::as_u64)),
            Err(TryRecvError::Empty) => return None,
            _ => state.estimate = None,
        }
        state.pending = None;
    }
    state.estimate.map(|(_, bytes)| bytes)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn idle(app: &mut MailApp, ctx: &egui::Context) {
    if !app.autosave
        || app.read_only
        || app.services.preview_pst.is_none()
        || app.session.path.as_ref().is_none_or(|p| p.extension().is_none_or(|e| !e.eq_ignore_ascii_case("pst")))
    {
        return;
    }
    ctx.request_repaint_after(std::time::Duration::from_secs(30));
    let now = crate::now_ms();
    if now - app.archive.last_input < 120_000.0
        || now < app.pst_preview.retry
        || app.session.rev() != app.saved_rev
        || app.syncing()
        || app.opening.is_some()
        || app.after_save.is_some()
        || app.closing_after_save.is_some()
        || app.data_removed
        || crate::archive::in_use(app)
        || app.session.all_composing().next().is_some()
        || app.dialog.is_some()
    {
        return;
    }
    if estimate(app).is_some() && app.pst_preview.estimate.is_some_and(|(size, bytes)| bytes > size / 5) {
        app.pst_preview.retry = now + 86_400_000.0;
        let _ = app.run("file.compactPst", json!({}));
    }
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
    app.pst_preview.key = None;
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
