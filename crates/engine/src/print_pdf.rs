// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Bounded, selectable Unicode text PDFs, with the bundled OFL Inter font embedded.
//! The input is already visible text: this module has no HTML, links, files or network APIs.
use pdf_writer::types::{CidFontType, FontFlags, SystemInfo};
use pdf_writer::{Content, Finish, Name, Pdf, Rect, Ref, Str};
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use unicode_normalization::UnicodeNormalization;

const FONT: &[u8] = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
const FONT_NAME: Name<'_> = Name(b"MailCraftInter");
const SIZE: f32 = 10.5;
const LEADING: f32 = 15.0;
const MARGIN: f32 = 48.0;
const MAX_PAGES: usize = 1000;

#[derive(Clone, Copy)]
pub(crate) enum Paper {
    A4,
    Letter,
}
impl Paper {
    fn dimensions(self) -> (f32, f32) {
        match self {
            Self::A4 => (595.276, 841.89),
            Self::Letter => (612.0, 792.0),
        }
    }
}
pub(crate) struct Printed {
    pub bytes: Vec<u8>,
    pub pages: usize,
    pub missing_glyphs: usize,
}
struct Glyph {
    cid: u16,
    gid: u16,
    width: f32,
}

pub(crate) fn render(messages: &[String], paper: Paper) -> Result<Printed, String> {
    if messages.is_empty() || messages.len() > 100 || messages.iter().fold(0usize, |n, s| n.saturating_add(s.len())) > 8 << 20 {
        return Err("a printout has 1 to 100 messages and at most 8 MiB of text".into());
    }
    // Mail can spell the same Vietnamese accent as one scalar or as combining marks.
    // Compose them before glyph lookup so the embedded font draws both forms alike.
    let messages: Vec<String> = messages.iter().map(|message| message.nfc().collect()).collect();
    let font = FontRef::new(FONT).map_err(|_| "the bundled PDF font could not be read")?;
    let metrics = font.metrics(Size::new(1000.0), LocationRef::default());
    let widths = font.glyph_metrics(Size::new(1000.0), LocationRef::default());
    let charmap = font.charmap();
    let chars: BTreeSet<char> =
        messages.iter().flat_map(|s| s.chars()).chain("MailCraft / 0123456789?".chars()).filter(|c| !c.is_control()).collect();
    if chars.len() > 60_000 {
        return Err("too many distinct characters for one printout".into());
    }
    let mut glyphs = BTreeMap::new();
    let mut missing = 0usize;
    for (index, ch) in chars.into_iter().enumerate() {
        let found = charmap.map(ch);
        if found.is_none() {
            missing = missing.saturating_add(1);
        }
        let gid = found.or_else(|| charmap.map('?')).ok_or("the PDF font has no replacement glyph")?;
        let cid = u16::try_from(index.saturating_add(1)).map_err(|_| "PDF character limit exceeded")?;
        glyphs.insert(
            ch,
            Glyph {
                cid,
                gid: u16::try_from(gid.to_u32()).map_err(|_| "PDF glyph limit exceeded")?,
                width: widths.advance_width(gid).unwrap_or(600.0),
            },
        );
    }
    let (width, height) = paper.dimensions();
    let per_page = ((height - 2.0 * MARGIN - 24.0) / LEADING).floor() as usize;
    let mut pages: Vec<Vec<String>> = Vec::new();
    for message in &messages {
        let lines = wrap(message, &glyphs, width - MARGIN * 2.0)?;
        for chunk in lines.chunks(per_page.max(1)) {
            if pages.len() >= MAX_PAGES {
                return Err("this printout exceeds 1000 pages; select fewer messages".into());
            }
            pages.push(chunk.to_vec());
        }
    }
    let mut pdf = Pdf::new();
    let catalog = Ref::new(1);
    let tree = Ref::new(2);
    let type0 = Ref::new(3);
    let cidfont = Ref::new(4);
    let descriptor = Ref::new(5);
    let fontfile = Ref::new(6);
    let unicode = Ref::new(7);
    let cidmap = Ref::new(8);
    pdf.catalog(catalog).pages(tree);
    pdf.type0_font(type0).base_font(FONT_NAME).encoding_predefined(Name(b"Identity-H")).descendant_font(cidfont).to_unicode(unicode);
    let mut cid = pdf.cid_font(cidfont);
    cid.subtype(CidFontType::Type2)
        .base_font(FONT_NAME)
        .system_info(SystemInfo { registry: Str(b"Adobe"), ordering: Str(b"Identity"), supplement: 0 })
        .font_descriptor(descriptor)
        .default_width(600.0)
        .cid_to_gid_map_stream(cidmap);
    {
        let mut w = cid.widths();
        for g in glyphs.values() {
            w.same(g.cid, g.cid, g.width);
        }
    }
    cid.finish();
    let b = metrics.bounds.ok_or("PDF font bounds are missing")?;
    pdf.font_descriptor(descriptor)
        .name(FONT_NAME)
        .flags(FontFlags::NON_SYMBOLIC)
        .bbox(Rect::new(b.x_min, b.y_min, b.x_max, b.y_max))
        .italic_angle(0.0)
        .ascent(metrics.ascent)
        .descent(metrics.descent)
        .cap_height(metrics.cap_height.unwrap_or(metrics.ascent))
        .stem_v(80.0)
        .font_file2(fontfile);
    pdf.stream(fontfile, FONT).pair(Name(b"Length1"), i32::try_from(FONT.len()).map_err(|_| "PDF font is too large")?);
    let mut map = vec![0u8; glyphs.len().saturating_add(1).saturating_mul(2)];
    let mut cmap = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /MailCraftUnicode def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    let entries: Vec<_> = glyphs.iter().collect();
    for chunk in entries.chunks(100) {
        writeln!(&mut cmap, "{} beginbfchar", chunk.len()).map_err(|_| "PDF mapping failed")?;
        for (ch, glyph) in chunk {
            let offset = usize::from(glyph.cid).saturating_mul(2);
            let dest = map.get_mut(offset..offset.saturating_add(2)).ok_or("PDF glyph mapping is out of bounds")?;
            dest.copy_from_slice(&glyph.gid.to_be_bytes());
            write!(&mut cmap, "<{:04X}> <", glyph.cid).map_err(|_| "PDF mapping failed")?;
            for unit in ch.encode_utf16(&mut [0u16; 2]) {
                write!(&mut cmap, "{unit:04X}").map_err(|_| "PDF mapping failed")?;
            }
            cmap.push_str(">\n");
        }
        cmap.push_str("endbfchar\n");
    }
    cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    pdf.stream(unicode, cmap.as_bytes());
    pdf.stream(cidmap, &map);
    let mut ids = Vec::new();
    for (index, lines) in pages.iter().enumerate() {
        let number = i32::try_from(index).map_err(|_| "PDF page limit exceeded")?;
        let page_id = Ref::new(20 + 2 * number);
        let content_id = Ref::new(21 + 2 * number);
        ids.push(page_id);
        let mut content = Content::new();
        content.begin_text().set_font(Name(b"F1"), SIZE).set_fill_gray(0.08);
        for (row, line) in lines.iter().enumerate() {
            content.set_text_matrix([1.0, 0.0, 0.0, 1.0, MARGIN, height - MARGIN - SIZE - row as f32 * LEADING]);
            content.show(Str(&encoded(line, &glyphs)?));
        }
        let footer = format!("MailCraft    {} / {}", index + 1, pages.len());
        content
            .set_font(Name(b"F1"), 8.0)
            .set_fill_gray(0.4)
            .set_text_matrix([1.0, 0.0, 0.0, 1.0, MARGIN, 28.0])
            .show(Str(&encoded(&footer, &glyphs)?));
        content.end_text();
        let bytes = content.finish();
        pdf.stream(content_id, &bytes);
        let mut page = pdf.page(page_id);
        page.parent(tree).media_box(Rect::new(0.0, 0.0, width, height)).contents(content_id);
        page.resources().fonts().pair(Name(b"F1"), type0);
    }
    pdf.pages(tree).kids(ids).count(i32::try_from(pages.len()).map_err(|_| "PDF page limit exceeded")?);
    Ok(Printed { bytes: pdf.finish(), pages: pages.len(), missing_glyphs: missing })
}

fn encoded(line: &str, glyphs: &BTreeMap<char, Glyph>) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for ch in line.chars() {
        let g = glyphs.get(&ch).ok_or("PDF character mapping is missing")?;
        out.extend_from_slice(&g.cid.to_be_bytes());
    }
    Ok(out)
}
fn advance(ch: char, glyphs: &BTreeMap<char, Glyph>) -> f32 {
    glyphs.get(&ch).map_or(0.0, |g| g.width * SIZE / 1000.0)
}
fn wrap(text: &str, glyphs: &BTreeMap<char, Glyph>, max_width: f32) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        let mut width = 0.0;
        for word in paragraph.split_whitespace() {
            let wanted: f32 = word.chars().map(|ch| advance(ch, glyphs)).sum();
            if !line.is_empty() && width + advance(' ', glyphs) + wanted > max_width {
                out.push(std::mem::take(&mut line));
                width = 0.0;
            }
            if !line.is_empty() {
                line.push(' ');
                width += advance(' ', glyphs);
            }
            for ch in word.chars().filter(|c| !c.is_control()) {
                let w = advance(ch, glyphs);
                if !line.is_empty() && width + w > max_width {
                    out.push(std::mem::take(&mut line));
                    width = 0.0;
                }
                line.push(ch);
                width += w;
            }
            if out.len() > MAX_PAGES * 60 {
                return Err("printout exceeds the page budget".into());
            }
        }
        out.push(line);
        if out.len() > MAX_PAGES * 60 {
            return Err("printout exceeds the page budget".into());
        }
    }
    Ok(out)
}
