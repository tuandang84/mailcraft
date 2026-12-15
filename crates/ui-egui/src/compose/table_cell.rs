// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Collect a cell's text, then change the bound message through the command registry.

use serde_json::json;

use crate::{MailApp, dialogs};

pub struct Edit {
    pub compose: u64,
    at: usize,
    row: usize,
    cell: usize,
    expected: String,
    text: String,
    error: String,
}

impl Edit {
    pub fn open(app: &MailApp, at: usize, row: usize, cell: usize) -> Option<Self> {
        let compose = app.session.compose.as_ref()?;
        let table = compose.body.text().table_at(at)?;
        let text = table.rows().get(row)?.get(cell)?.text();
        Some(Self { compose: compose.id, at, row, cell, expected: text.clone(), text, error: String::new() })
    }

    pub fn show(&mut self, app: &mut MailApp, ctx: &egui::Context) -> bool {
        let mut close = false;
        let mut apply = false;
        let open = dialogs::window(ctx, tl!("Edit Table Cell"), 440.0, |ui| {
            ui.label(tl!("Cell text"));
            let field = crate::text_menu::field(
                ui.add(
                    egui::TextEdit::multiline(&mut self.text)
                        .id(egui::Id::unique("mailcraft-table-cell-text"))
                        .char_limit(mailcraft_model::rich::MAX_CHARS)
                        .desired_width(f32::INFINITY)
                        .desired_rows(5),
                ),
            );
            if self.error.is_empty() {
                crate::text_menu::hold(&field);
            }
            if !self.error.is_empty() {
                ui.colored_label(crate::theme::Tokens::get(ctx).red, &self.error);
            }
            let (ok, cancel) = dialogs::buttons(ui, tl!("Apply"), true);
            apply = ok;
            close = cancel;
        });
        if apply && !close {
            match app.execute(
                "compose.tableCell",
                json!({"compose": self.compose, "at": self.at, "row": self.row, "cell": self.cell, "expected": self.expected, "text": self.text}),
            ) {
                Ok(_) => {
                    close = true;
                    app.want_body_focus();
                }
                Err(error) => self.error = error,
            }
        }
        close || !open
    }
}
