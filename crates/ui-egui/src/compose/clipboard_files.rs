// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Paste copied files into the composer that owns the keyboard, through compose.attach.

use crate::MailApp;

/// Before a composer field sees an empty paste, give copied files to this message. Text and
/// screenshots still take their existing routes. A search box, popup, dialog or another window
/// never attaches files to a message behind it. Repeated passes cannot replay a consumed paste.
pub(super) fn paste(app: &mut MailApp, ui: &egui::Ui, field: egui::Id) {
    let ctx = ui.ctx();
    if app.dialog.is_some()
        || !app.asking.is_empty()
        || app.driven
        || crate::keys::active(ctx) != ui.layer_id()
        || !ui.is_enabled()
        || !ui.memory(|m| m.allows_interaction(ui.layer_id()) && m.focused().is_none_or(|id| id == field))
        || ctx.input(|i| i.viewport().focused == Some(false) || !i.events.iter().any(|e| matches!(e, egui::Event::Paste(text) if text.is_empty())))
        || !app.services.clipboard.as_deref().is_some_and(|b| b.has_files())
    {
        return;
    }
    let Some(compose) = app.session.compose_id() else { return };
    // Consume before reading: a busy/invalid clipboard must not delete selected text, paste a
    // thumbnail, or try the same attachment in a later field or frame.
    ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Paste(text) if text.is_empty())));
    let files = app.services.clipboard.as_deref().map(|b| b.files());
    match files {
        Some(Ok(paths)) if !paths.is_empty() => {
            let _ = crate::files::attach_all(app, &paths, Some(compose));
        }
        Some(Err(_)) => app.status(tl!("The copied files couldn't be attached. Copy them again and try Paste.").to_string()),
        _ => {}
    }
    ctx.request_repaint();
}

#[cfg(test)]
#[path = "clipboard_files_tests.rs"]
mod tests;
