// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Layout of the table objects pasted into a message.

use std::sync::Arc;

use egui::{
    Color32, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2, pos2,
    text::{Galley, LayoutJob},
    vec2,
};
use mailcraft_model::rich::{CellAlignment, PastedTable, Style, TableCell};
use mailcraft_model::signature::Picture;

use crate::theme::Tokens;

const PADDING: f32 = 4.0;
const MIN_ROW: f32 = 24.0;

struct Cell {
    row: usize,
    index: usize,
    rect: Rect,
    text: Arc<Galley>,
    body: Option<CellBody>,
    background: Option<Color32>,
}

struct CellBody {
    paragraphs: Vec<super::Para>,
    size: Vec2,
    alignment: CellAlignment,
}

impl CellBody {
    fn new(ctx: &egui::Context, cell: &TableCell, pictures: &[Picture], tokens: &Tokens, room: f32) -> Self {
        let mut tokens = *tokens;
        if let Some(paper) = cell.background.as_deref().and_then(|color| Color32::from_hex(color).ok()) {
            tokens.surface = paper;
            tokens.text = crate::reading::colors::readable(tokens.text, paper);
            tokens.accent_text = crate::reading::colors::readable(tokens.accent_text, paper);
        }
        let mut layout = super::Layout::default();
        let mut fonts = crate::fonts::Chooser::new(ctx);
        let paragraphs: Vec<_> = cell.body().paragraphs().iter().map(|p| layout.lay(ctx, p, 0, false, pictures, &tokens, room, &mut fonts)).collect();
        fonts.finish(ctx);
        let width = paragraphs.iter().map(|p| p.pictures.iter().map(|picture| picture.rect.right()).fold(p.galley.size().x, f32::max));
        let size = vec2(width.fold(0.0_f32, f32::max), paragraphs.iter().map(super::Para::height).sum());
        Self { paragraphs, size, alignment: cell.alignment }
    }

    fn paint(&self, painter: &Painter, rect: Rect, pictures: &[Picture], tokens: &Tokens) {
        let painter = painter.with_clip_rect(rect);
        let mut y = rect.top() + PADDING;
        for paragraph in &self.paragraphs {
            let width = paragraph.pictures.iter().map(|picture| picture.rect.right()).fold(paragraph.galley.size().x, f32::max);
            let spare = (rect.width() - 2.0 * PADDING - width).max(0.0);
            let x = rect.left()
                + PADDING
                + match self.alignment {
                    CellAlignment::Left => 0.0,
                    CellAlignment::Center => spare / 2.0,
                    CellAlignment::Right => spare,
                };
            let at = pos2(x, y);
            painter.galley(at, paragraph.galley.clone(), tokens.text);
            for picture in &paragraph.pictures {
                super::paint_picture(&painter, pictures, picture.id, picture.rect.translate(at.to_vec2()), tokens);
            }
            y += paragraph.height();
        }
    }
}

pub(super) struct TableLayout {
    pub size: Vec2,
    cells: Vec<Cell>,
    plain: Option<Arc<Galley>>,
}

impl TableLayout {
    pub fn plain(ctx: &egui::Context, table: &PastedTable, tokens: &Tokens, room: f32) -> Self {
        let mut job = LayoutJob::default();
        job.wrap.max_width = room;
        // Plain text is drawn in the window's own fonts (#582).
        job.append(&table.plain(), 0.0, super::text_format(&Style::default(), true, tokens, &mut crate::fonts::Chooser::none()));
        let text = ctx.fonts_mut(|f| f.layout_job(job));
        Self { size: text.size(), cells: Vec::new(), plain: Some(text) }
    }

    pub fn new(ctx: &egui::Context, table: &PastedTable, tokens: &Tokens, room: f32, pictures: &[Picture]) -> Self {
        let columns = usize::from(table.columns());
        let mut occupied = vec![0; columns];
        let mut widths = vec![24.0_f32; columns];
        let mut heights = vec![MIN_ROW; table.rows().len()];
        let mut cells = Vec::new();
        // One chooser for the table: a cell's family is looked up once, and what isn't here yet is
        // asked for once, at the end (#1493).
        let mut fonts = crate::fonts::Chooser::new(ctx);
        for (row_index, row) in table.rows().iter().enumerate() {
            let mut column = 0;
            for (cell_index, cell) in row.iter().enumerate() {
                while occupied.get(column).is_some_and(|end| *end > row_index) {
                    column += 1;
                }
                if column >= columns {
                    break;
                }
                let end_column = (column + usize::from(cell.colspan)).min(columns);
                let end_row = (row_index + usize::from(cell.rowspan)).min(table.rows().len());
                if end_column <= column || end_row <= row_index {
                    continue;
                }
                let mut job = LayoutJob {
                    halign: match cell.alignment {
                        CellAlignment::Left => egui::Align::Min,
                        CellAlignment::Center => egui::Align::Center,
                        CellAlignment::Right => egui::Align::Max,
                    },
                    ..Default::default()
                };
                let background =
                    cell.background.as_deref().and_then(mailcraft_model::rich::safe_color).and_then(|color| Color32::from_hex(&color).ok());
                let mut format = |style: &Style| {
                    let style = style.clone().clean();
                    let mut format = super::text_format(&style, false, tokens, &mut fonts);
                    let paper = if format.background != Color32::TRANSPARENT { format.background } else { background.unwrap_or(tokens.surface) };
                    let ink = if style.link.is_some() {
                        tokens.accent_text
                    } else {
                        style.color.as_deref().and_then(|c| Color32::from_hex(c).ok()).unwrap_or(tokens.text)
                    };
                    format.color = if tokens.high_contrast {
                        crate::reading::colors::readable_strong(ink, paper)
                    } else {
                        crate::reading::colors::readable(ink, paper)
                    };
                    format.underline.color = format.color;
                    format
                };
                for (i, line) in cell.lines.iter().enumerate() {
                    if i > 0 {
                        job.append("\n", 0.0, format(&Style::default()));
                    }
                    for run in line {
                        if run.picture.is_none() {
                            job.append(&run.text, 0.0, format(&run.style));
                        }
                    }
                }
                let rich = cell.lines.iter().flatten().any(|run| run.picture.is_some()).then_some(cell);
                let wanted = rich
                    .map_or_else(
                        || ctx.fonts_mut(|f| f.layout_job(job.clone()).size().x),
                        |cell| CellBody::new(ctx, cell, pictures, tokens, 440.0).size.x,
                    )
                    .min(440.0)
                    + 2.0 * PADDING;
                let per_column = wanted / (end_column - column) as f32;
                for (slot, width) in occupied.iter_mut().zip(&mut widths).take(end_column).skip(column) {
                    *slot = (*slot).max(end_row);
                    *width = width.max(per_column);
                }
                cells.push((row_index, cell_index, end_row, column, end_column, job, background, rich));
                column = end_column;
            }
        }
        fonts.finish(ctx);
        let total = widths.iter().sum::<f32>();
        let scale = (room / total).min(1.0);
        widths.iter_mut().for_each(|w| *w *= scale);
        let edges = |sizes: &[f32]| {
            std::iter::once(0.0)
                .chain(sizes.iter().scan(0.0, |sum, size| {
                    *sum += size;
                    Some(*sum)
                }))
                .collect::<Vec<_>>()
        };
        let xs = edges(&widths);
        let mut laid = Vec::new();
        for (row, cell_index, end_row, column, end_column, mut job, background, rich) in cells {
            let (Some(&left), Some(&right)) = (xs.get(column), xs.get(end_column)) else { continue };
            job.wrap.max_width = (right - left - 2.0 * PADDING).max(1.0);
            let body = rich.map(|cell| CellBody::new(ctx, cell, pictures, tokens, job.wrap.max_width));
            let text = ctx.fonts_mut(|f| f.layout_job(job));
            let Some(spanned) = heights.get_mut(row..end_row) else { continue };
            let missing = (body.as_ref().map_or(text.size().y, |body| body.size.y) + 2.0 * PADDING - spanned.iter().sum::<f32>()).max(0.0);
            if let Some(last) = spanned.last_mut() {
                *last += missing;
            }
            laid.push((row, cell_index, end_row, left, right, text, background, body));
        }
        let ys = edges(&heights);
        let cells = laid
            .into_iter()
            .filter_map(|(row, index, end_row, left, right, text, background, body)| {
                let rect = Rect::from_min_max(pos2(left, *ys.get(row)?), pos2(right, *ys.get(end_row)?));
                Some(Cell { row, index, rect, text, background, body })
            })
            .collect();
        Self { size: vec2(total * scale, heights.iter().sum()), cells, plain: None }
    }

    pub fn cell_at(&self, at: Pos2) -> Option<(usize, usize)> {
        self.cells.iter().find(|cell| cell.rect.contains(at)).map(|cell| (cell.row, cell.index))
    }

    pub fn cell_rects(&self) -> impl Iterator<Item = (usize, usize, Rect)> + '_ {
        self.cells.iter().map(|cell| (cell.row, cell.index, cell.rect))
    }

    pub fn paint(&self, painter: &Painter, at: Pos2, tokens: &Tokens, pictures: &[Picture]) {
        if let Some(text) = &self.plain {
            painter.galley(at, text.clone(), tokens.text);
            return;
        }
        for cell in &self.cells {
            let rect = cell.rect.translate(at.to_vec2());
            if let Some(background) = cell.background {
                painter.rect_filled(rect, 0.0, background);
            }
            painter.rect_stroke(rect, 0.0, Stroke::new(1.0, tokens.border), StrokeKind::Inside);
            if let Some(body) = &cell.body {
                body.paint(painter, rect, pictures, tokens);
                continue;
            }
            let x = match cell.text.job.halign {
                egui::Align::Min => rect.left() + PADDING,
                egui::Align::Center => rect.center().x,
                egui::Align::Max => rect.right() - PADDING,
            };
            painter.with_clip_rect(rect).galley(pos2(x, rect.top() + PADDING), cell.text.clone(), tokens.text);
        }
    }
}
