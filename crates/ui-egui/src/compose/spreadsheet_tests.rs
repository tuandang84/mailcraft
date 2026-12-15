// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::*;
use crate::compose::tests::{app, window};

const RANGE: &str = "<table><tr><td>Quantity</td><td>Price</td></tr><tr><td></td><td>12,30</td></tr></table>";

struct SpreadsheetClipboard;

impl crate::RichClipboard for SpreadsheetClipboard {
    fn put(&self, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn html(&self) -> Option<String> {
        Some(RANGE.to_string())
    }
}

#[test]
fn a_pasted_table_fits_the_composer_and_has_one_position() {
    let fragment = mailcraft_mime_model::rich::from_html_for_compose(RANGE);
    let paragraph = fragment.paragraphs().first().unwrap();
    let mut layout = Layout::default();
    let ctx = egui::Context::default();
    let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
        layout.paras.push(Layout::default().lay(ui.ctx(), paragraph, 0, false, &[], &Tokens::light(), 96.0, &mut crate::fonts::Chooser::none()));
    });
    frame.textures_delta.clear();
    let p = layout.paras.first().unwrap();
    let object = p.tables.first().unwrap();
    assert_eq!(p.chars, 1);
    assert!(object.rect.min.x >= 0.0 && object.rect.max.x <= 96.5 && object.rect.height() >= 48.0, "{:?}", object.rect);
    assert_eq!(layout.table_hit(object.rect.center().to_vec2()), Some(0));
    assert_eq!(layout.hit(object.rect.left_center().to_vec2()), 0);
    assert_eq!(layout.hit(object.rect.right_center().to_vec2()), 1);
    assert_eq!(layout.caret(0).min.x, object.rect.left());
    assert_eq!(layout.caret(1).min.x, object.rect.right());
}

#[test]
fn centered_and_right_aligned_text_stay_inside_their_cells() {
    let fragment =
        mailcraft_mime_model::rich::from_html_for_compose(r#"<table><tr><td align="center">Centered</td><td align="right">123,45</td></tr></table>"#);
    let source = fragment.paragraphs()[0].runs[0].table.as_deref().unwrap();
    let ctx = egui::Context::default();
    let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
        let tokens = Tokens::light();
        table::TableLayout::new(ui.ctx(), source, &tokens, 240.0, &[]).paint(ui.painter(), pos2(40.0, 40.0), &tokens, &[]);
    });
    frame.textures_delta.clear();
    let shapes = frame.shapes.iter().filter_map(|clipped| match &clipped.shape {
        egui::Shape::Text(text) => Some((text.galley.text(), text.galley.rect.translate(text.pos.to_vec2()), clipped.clip_rect)),
        _ => None,
    });
    let mut found = 0;
    for (text, bounds, cell) in shapes {
        match text {
            "Centered" => assert!((bounds.center().x - cell.center().x).abs() < 1.0, "{bounds:?} in {cell:?}"),
            "123,45" => assert!((bounds.right() - (cell.right() - 4.0)).abs() < 1.0, "{bounds:?} in {cell:?}"),
            _ => continue,
        }
        assert!(cell.contains_rect(bounds), "{bounds:?} in {cell:?}");
        found += 1;
    }
    assert_eq!(found, 2);
}

#[test]
fn paste_save_reopen_copy_remove_and_undo_keep_the_grid() {
    let mut a = app();
    a.services.clipboard = Some(Box::new(SpreadsheetClipboard));
    a.execute("mail.new", json!({"to":"test@example.org", "subject":"Grid"})).unwrap();
    a.want_body_focus();
    let mut h = window(a);
    h.event(Event::Paste("Quantity\tPrice\n\t12,30".into()));
    h.run_steps(2);
    let a = h.state_mut();
    let saved = a.execute("compose.saveDraft", json!({})).unwrap()["draft"].as_u64().unwrap();
    a.execute("compose.close", json!({})).unwrap();
    a.execute("mail.editDraft", json!({"id": saved})).unwrap();
    a.execute("compose.select", json!({"from": 0, "to": 1})).unwrap();
    let copied = a.execute("edit.copy", json!({})).unwrap();
    assert_eq!(copied["text"], "Quantity\tPrice\n\t12,30");
    assert_eq!(copied["html"].as_str().unwrap().matches("<td ").count(), 4);
    a.execute("edit.cut", json!({})).unwrap();
    let (cut, _) = body(a, Which::Message).unwrap();
    assert!(cut.text().paragraphs().iter().all(|p| p.runs.iter().all(|r| r.table.is_none())));
    a.execute("compose.undo", json!({})).unwrap();
    let (body, _) = body(a, Which::Message).unwrap();
    assert!(body.text().paragraphs().iter().flat_map(|p| &p.runs).any(|r| r.table.is_some()));
}

#[test]
fn plain_mode_draws_the_actual_table_text_in_one_object() {
    let fragment = mailcraft_mime_model::rich::from_html_for_compose(RANGE);
    let paragraph = fragment.paragraphs().first().unwrap();
    let ctx = egui::Context::default();
    let mut chars = 0;
    let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
        let tokens = Tokens::light();
        let para = Layout::default().lay(ui.ctx(), paragraph, 0, true, &[], &tokens, 240.0, &mut crate::fonts::Chooser::none());
        chars = para.chars;
        let table = para.tables.first().unwrap();
        table.grid.paint(ui.painter(), pos2(40.0, 40.0), &tokens, &[]);
    });
    frame.textures_delta.clear();
    assert_eq!(chars, 1);
    assert!(frame.shapes.iter().any(|clipped| matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text() == fragment.to_plain())));
}

#[test]
fn table_cells_keep_an_inline_pictures_width_when_room_is_available() {
    use mailcraft_model::signature::Picture;

    let fragment = mailcraft_mime_model::rich::from_html_with_pictures_for_compose(
        "<table><tr><td>A<br><img src=\"cid:part@example.org\" width=\"120\"></td><td>Price</td></tr></table>",
        &mut |_| Some(7),
    );
    let source = fragment.table_at(0).unwrap();
    let pictures = [Picture {
        id: 7,
        name: "part.png".into(),
        mime: "image/png".into(),
        data: std::sync::Arc::new(Vec::new()),
        width: Some(120),
        alt: String::new(),
    }];
    let ctx = egui::Context::default();
    ctx.run_ui(egui::RawInput::default(), |ui| {
        for tokens in [Tokens::light(), Tokens::dark()] {
            let wide = table::TableLayout::new(ui.ctx(), source, &tokens, 480.0, &pictures);
            let (_, _, cell) = wide.cell_rects().next().unwrap();
            assert!(cell.width() >= 128.0 && cell.width() <= 129.0, "{cell:?}");
            let narrow = table::TableLayout::new(ui.ctx(), source, &tokens, 96.0, &pictures);
            assert!(narrow.size.x <= 96.5 && narrow.size.is_finite());
        }
    })
    .textures_delta
    .clear();
}

#[test]
fn double_clicking_a_cell_edits_its_text_without_changing_the_grid() {
    use egui_kittest::kittest::Queryable as _;

    let mut a = app();
    a.execute("mail.new", json!({"subject": "Offer"})).unwrap();
    a.execute("compose.set", json!({"body": ""})).unwrap();
    a.execute("edit.paste", json!({"html": RANGE})).unwrap();
    let mut h = window(a);
    // This harness advances a quarter second per frame; keep both clicks within its delay.
    h.ctx.options_mut(|options| options.input_options.max_double_click_delay = 1.0);
    let at = h.state().hit.rect("composeTableCell", (1 << 8) | 1).unwrap().center();
    for _ in 0..2 {
        for pressed in [true, false] {
            h.event(Event::PointerMoved(at));
            h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            h.step();
        }
    }
    h.run_steps(3);
    assert_eq!(h.state().dialog.as_ref().map(|d| d.name()), Some("tableCell"));
    h.event(Event::Key { key: Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
    h.step();
    h.event(Event::Text("18,75".into()));
    h.run_steps(2);
    h.get_by_label("Apply").click();
    h.run_steps(3);
    assert!(h.state().dialog.is_none());
    assert_eq!(h.state().session.compose.as_ref().unwrap().body.text().to_plain(), "Quantity\tPrice\n\t18,75");
    h.state_mut().execute("compose.undo", json!({})).unwrap();
    assert_eq!(h.state().session.compose.as_ref().unwrap().body.text().to_plain(), "Quantity\tPrice\n\t12,30");
}

#[test]
fn changing_theme_refreshes_cached_paragraphs_and_table_cell_glyphs() {
    use std::sync::Arc;

    let ctx = egui::Context::default();
    ctx.set_visuals(egui::Visuals::light());
    let fragment = mailcraft_mime_model::rich::from_html_for_compose("<p>Hello, supplier</p><table><tr><td>Part A</td><td>12.30</td></tr></table>");
    let mut layout = Layout::default();
    let tokens = Tokens::dark();
    let key = LayoutKey { width: 400, dark: true, scale: 1, plain: false, pictures: 0, fonts: 0 };
    // A theme command takes effect while drawing; egui rebuilds its glyph atlas next frame.
    ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.ctx().set_visuals(egui::Visuals::dark());
        layout.sync(ui.ctx(), fragment.paragraphs(), &[], key, &tokens, 400.0);
    })
    .textures_delta
    .clear();
    let previous = layout.paras.first().unwrap().galley.clone();
    let old_fill = layout.atlas;
    let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
        // The ribbon can fill more of the replacement atlas than the old body did. Its fill
        // ratio alone cannot identify a new atlas.
        ui.fonts_mut(|fonts| {
            fonts.layout_no_wrap(
                "ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghijklmnopqrstuvwxyz 0123456789".into(),
                egui::FontId::proportional(24.0),
                tokens.text,
            )
        });
        assert!(ui.fonts(|fonts| fonts.font_atlas_fill_ratio()) >= old_fill);
        layout.sync(ui.ctx(), fragment.paragraphs(), &[], key, &tokens, 400.0);
        for paragraph in &layout.paras {
            ui.painter().galley(pos2(20.0, 20.0), paragraph.galley.clone(), tokens.text);
            for table in &paragraph.tables {
                table.grid.paint(ui.painter(), pos2(20.0, 50.0), &tokens, &[]);
            }
        }
    });
    frame.textures_delta.clear();
    assert!(!Arc::ptr_eq(&previous, &layout.paras.first().unwrap().galley), "theme changes must discard old glyph coordinates");
    let mut checked = 0;
    for shape in frame.shapes {
        if let egui::Shape::Text(text) = shape.shape {
            let current = ctx.fonts_mut(|fonts| fonts.layout_job((*text.galley.job).clone()));
            assert_eq!(*text.galley, *current, "{} retained glyphs from the previous atlas", text.galley.text());
            checked += usize::from(!text.galley.text().is_empty());
        }
    }
    assert!(checked >= 3, "the paragraph and both table cells were checked");
}
