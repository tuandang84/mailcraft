// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! A self-contained working PST: standard mail objects plus MailCraft's application state.
//! State is in named properties, never a companion JSON file. Payloads occur once, as native
//! PST body/attachment properties. Other Outlook files remain imports, not overwrite targets.

use mailcraft_model::{Body, ContentRef, FlagStatus, FolderKind, Id, KeptBody, Mailbox, Message};
use mailcraft_pst::{
    MessageRef, Nid, PropValue, Pst,
    writer::{self, Node, Row, Value as V, Writer},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, Write};
use std::path::Path;
use std::sync::Arc;

#[path = "pst_content.rs"]
pub(crate) mod content;
#[path = "pst_incremental.rs"]
mod incremental;
#[cfg(test)]
#[path = "pst_legacy_tests.rs"]
mod legacy_tests;
#[path = "pst_transaction.rs"]
mod transaction;
pub(crate) use content::whole as load_message;
pub(crate) use content::{evictable, fetch};
pub(crate) use incremental::Disk;
#[cfg(test)]
pub(crate) use incremental::{last_io, last_journal_io};
pub(crate) use transaction::recover;

type Result<T> = std::result::Result<T, String>;
const KEY: [u8; 16] = [0x4d, 0x43, 0x50, 0x53, 0x54, 0x73, 0x41, 0xc8, 0x93, 0x2d, 0x8b, 0x63, 0x4b, 0x2f, 0x70, 0x19];
const GUID: [u8; 16] = [0x42, 0xf1, 0x7a, 0x6c, 0x85, 0x4e, 0xb6, 0x47, 0x98, 0x1d, 0x31, 0x9a, 0x05, 0x82, 0xe9, 0x44];
const IPM: u32 = 0x8022;
const SEARCH: u32 = 0x8042;
const DELETED: u32 = 0x8062;
const MAX_PART: u64 = 64 << 20;
const STATE: u16 = 0x8000;
const MESSAGE: u16 = 0x8001;
const ORIGINAL: u16 = 0x8002;
const HIDDEN: u16 = 0x8003;
const HEADERS: u16 = 0x8004;
const NATIVE_SCHEMA: u32 = 1;
pub(crate) const BUSY_CONTENT: &str = "PST is busy; retry when the save finishes";

#[derive(Clone, Serialize, Deserialize)]
struct Manifest {
    kind: String,
    version: u32,
    #[serde(default)]
    native_schema: u32,
    mailbox: Mailbox,
    messages: Vec<(Id, u32)>,
    folders: BTreeMap<u32, (u32, String)>,
    #[serde(default)]
    folder_ids: BTreeMap<Id, u32>,
    #[serde(default)]
    account_ids: BTreeMap<Id, u32>,
    #[serde(default)]
    next_message: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PartRef([u8; 32], u64);
impl PartRef {
    fn of(bytes: &[u8]) -> Self {
        Self(crate::store::Digest::of(bytes).bytes(), bytes.len() as u64)
    }
    fn model(self) -> ContentRef {
        ContentRef { sha256: self.0, len: self.1 }
    }
    fn from_model(r: ContentRef) -> Self {
        Self(r.sha256, r.len)
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct StoredMessage {
    message: Message,
    text: Option<PartRef>,
    html: Option<PartRef>,
    attachments: Vec<PartRef>,
    original: Option<PartRef>,
    #[serde(default)]
    hidden: Option<PartRef>,
    #[serde(default)]
    headers: Option<PartRef>,
}
impl StoredMessage {
    fn of(m: &Message) -> Result<Self> {
        let mut message = m.clone();
        let k = m.kept.as_deref();
        let kept_text = k.and_then(|k| k.text).filter(|_| m.body.text.is_empty() || m.body.text == crate::store::UNAVAILABLE);
        let same_text = kept_text.is_some() || k.is_some_and(|k| k.same_text(&m.body.text));
        let text = kept_text.map(PartRef::from_model).or_else(|| (!m.body.text.is_empty()).then(|| PartRef::of(m.body.text.as_bytes())));
        let html =
            m.body.html.as_ref().map(|s| PartRef::of(s.as_bytes())).or_else(|| k.filter(|_| same_text).and_then(|k| k.html).map(PartRef::from_model));
        let hidden = if m.hidden_text.is_empty() {
            k.filter(|_| same_text).and_then(|k| k.hidden).map(PartRef::from_model)
        } else {
            Some(PartRef::of(m.hidden_text.as_bytes()))
        };
        let headers =
            if m.header_block.data.is_empty() { m.header_block.kept.map(PartRef::from_model) } else { Some(PartRef::of(&m.header_block.data)) };
        let attachments = m
            .attachments
            .iter()
            .map(|a| if a.data.is_empty() { a.kept.map(PartRef::from_model).unwrap_or_else(|| PartRef::of(&a.data)) } else { PartRef::of(&a.data) })
            .collect::<Vec<_>>();
        let original = m
            .original
            .as_ref()
            .map(|o| if o.data.is_empty() { o.kept.map(PartRef::from_model).unwrap_or_else(|| PartRef::of(&o.data)) } else { PartRef::of(&o.data) });
        if text.iter().chain(&html).chain(&attachments).chain(&original).chain(&hidden).chain(&headers).any(|r| r.1 > MAX_PART) {
            return Err("PST supports at most 64 MiB per message part".into());
        }
        message.body = Body::default();
        message.kept = None;
        message.hidden_text.clear();
        message.header_block = Default::default();
        for a in &mut message.attachments {
            a.data = Arc::default();
            a.kept = None;
        }
        if let Some(o) = &mut message.original {
            o.data = Arc::default();
            o.kept = None;
        }
        Ok(Self { message, text, html, attachments, original, hidden, headers })
    }
    fn deferred(&self) -> Result<Message> {
        if self.attachments.len() != self.message.attachments.len()
            || self.original.is_some() != self.message.original.is_some()
            || self
                .text
                .iter()
                .chain(&self.html)
                .chain(&self.attachments)
                .chain(&self.original)
                .chain(&self.hidden)
                .chain(&self.headers)
                .any(|r| r.1 > MAX_PART)
        {
            return Err("damaged PST content references".into());
        }
        let mut m = self.message.clone();
        let k = KeptBody {
            text: self.text.map(PartRef::model),
            html: self.html.map(PartRef::model),
            hidden: self.hidden.map(PartRef::model),
            text_hash: mailcraft_model::text_hash(""),
            ..KeptBody::default()
        };
        m.kept = (!k.is_empty()).then(|| Box::new(k));
        for (a, r) in m.attachments.iter_mut().zip(&self.attachments) {
            a.kept = (r.1 != 0).then(|| r.model());
        }
        if let (Some(o), Some(r)) = (&mut m.original, self.original) {
            o.kept = Some(r.model());
        }
        if let Some(r) = self.headers {
            m.header_block.kept = Some(r.model());
        }
        Ok(m)
    }
}

pub fn is_path(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pst"))
}

/// Canonical metadata plus SHA-256 and length of every content part, independent of residency.
pub fn message_fingerprint(message: &Message) -> Result<[u8; 32]> {
    let bytes = serde_json::to_vec(&StoredMessage::of(message)?).map_err(|e| e.to_string())?;
    Ok(crate::store::Digest::of(&bytes).bytes())
}
pub fn has_magic(path: &Path) -> bool {
    let mut b = [0; 4];
    crate::io::regular_file(path).is_ok_and(|mut f| f.read_exact(&mut b).is_ok() && &b == b"!BDN")
}
fn ft(time: i64) -> u64 {
    u64::try_from(time.saturating_add(11_644_473_600)).unwrap_or(0).saturating_mul(10_000_000)
}
fn count(n: usize) -> Result<i32> {
    i32::try_from(n).map_err(|_| "too many PST objects".into())
}
fn eid(nid: u32) -> Vec<u8> {
    writer::entry_id(&KEY, nid)
}
fn nid(index: usize, base: u32, ty: u32) -> Result<u32> {
    let i = u32::try_from(index).map_err(|_| "too many PST objects")?.checked_add(base).filter(|i| *i < (1 << 27)).ok_or("PST NID overflow")?;
    Ok((i << 5) | ty)
}
fn one_off(name: &str, email: &str) -> Vec<u8> {
    let mut b = vec![0u8; 4];
    b.extend([0x81, 0x2B, 0x1F, 0xA4, 0xBE, 0xA3, 0x10, 0x19, 0x9D, 0x6E, 0, 0xDD, 1, 0x0F, 0x54, 2]);
    b.extend([0, 0, 0, 0x80]);
    for s in [name, "SMTP", email] {
        b.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
        b.extend([0, 0]);
    }
    b
}
fn display(addresses: &[mailcraft_model::Address]) -> String {
    addresses.iter().map(|a| if a.name.is_empty() { a.email.as_str() } else { a.name.as_str() }).collect::<Vec<_>>().join("; ")
}
fn named() -> Result<Node> {
    let mut entries = Vec::new();
    // A spare empty string entry keeps the string stream materialized for PST readers.
    let mut props = vec![V::int(1, 251), V::binary(2, GUID.to_vec()), V::binary(4, vec![0; 4])];
    for index in 0u16..5 {
        let name = u32::from(index).saturating_add(1);
        let record = [name.to_le_bytes().to_vec(), 6u16.to_le_bytes().to_vec(), index.to_le_bytes().to_vec()].concat();
        entries.extend_from_slice(&record);
        props.push(V::binary(0x1000u16.saturating_add(((name ^ 6) % 251) as u16), record));
    }
    props.push(V::binary(3, entries));
    writer::properties(0x61, 0, &props)
}

fn message_node(mid: u32, parent: u32, m: &Message) -> Result<Node> {
    if m.size() > 256 << 20 {
        return Err("PST message exceeds the 256 MiB content budget".into());
    }
    if !m.is_loaded() || !m.header_block.is_loaded() {
        return Err(format!("message {} must have all content loaded before saving PST", m.id));
    }
    let lean = StoredMessage::of(m)?;
    let flags = i32::from(m.read) | if m.draft { 8 } else { 0 } | if m.attachments.is_empty() { 0 } else { 0x10 };
    let importance = match m.importance {
        mailcraft_model::Importance::Low => 0,
        mailcraft_model::Importance::Normal => 1,
        mailcraft_model::Importance::High => 2,
    };
    let mut values = vec![
        V::text(0x001A, "IPM.Note"),
        V::text(0x0037, &m.subject),
        V::text(0x1000, &m.body.text),
        V::int(0x0E07, flags),
        V::int(0x0E08, i32::try_from(m.size()).map_err(|_| "PST message is too large")?),
        V::int(0x0E17, 0),
        V::text(0x0E02, &display(&m.bcc)),
        V::text(0x0E03, &display(&m.cc)),
        V::text(0x0E04, &display(&m.to)),
        V::time(0x3007, ft(m.received)),
        V::time(0x3008, ft(m.received)),
        V::binary(0x300B, eid(mid)),
        V::int(0x0017, importance),
        V::time(0x0039, ft(m.date)),
        V::time(0x0E06, ft(m.received)),
        V::text(0x0C1A, &m.from.name),
        V::text(0x0C1E, "SMTP"),
        V::text(0x0C1F, &m.from.email),
        V::text(0x5D01, &m.from.email),
        V::text(0x0042, &m.from.name),
        V::text(0x0064, "SMTP"),
        V::text(0x0065, &m.from.email),
        V::binary(0x0C19, one_off(&m.from.name, &m.from.email)),
        V::text(0x1035, &format!("<{}>", m.message_id)),
        V::int(0x3FDE, 65001),
        V::int(0x3FFD, 65001),
        V::int(
            0x1090,
            match m.flag {
                FlagStatus::None => 0,
                FlagStatus::Complete => 1,
                FlagStatus::Flagged => 2,
            },
        ),
        V::int(
            0x1081,
            if m.forwarded {
                104
            } else if m.answered {
                102
            } else {
                0
            },
        ),
        V::binary(MESSAGE, serde_json::to_vec(&lean).map_err(|e| e.to_string())?),
    ];
    if let Some(html) = &m.body.html {
        values.push(V::binary(0x1013, html.as_bytes().to_vec()));
    }
    if let Some(original) = &m.original {
        values.push(V::binary(ORIGINAL, original.data.as_ref().clone()));
    }
    if !m.hidden_text.is_empty() {
        values.push(V::binary(HIDDEN, m.hidden_text.as_bytes().to_vec()));
    }
    if !m.header_block.data.is_empty() {
        values.push(V::binary(HEADERS, m.header_block.data.as_ref().clone()));
    }
    if values.iter().any(|v| v.bytes.len() as u64 > MAX_PART) || m.attachments.iter().any(|a| a.data.len() as u64 > MAX_PART) {
        return Err("PST preview supports at most 64 MB per message part".into());
    }
    let mut recipients = Vec::new();
    for (kind, addresses) in [(1, &m.to), (2, &m.cc), (3, &m.bcc)] {
        for a in addresses {
            let rowid = u32::try_from(recipients.len()).map_err(|_| "too many recipients")?.saturating_add(1);
            recipients.push((
                rowid,
                vec![
                    V::int(0x0C15, kind),
                    V::text(0x3001, &a.name),
                    V::text(0x3002, "SMTP"),
                    V::text(0x3003, &a.email),
                    V::text(0x39FE, &a.email),
                    V::binary(0x0FFF, one_off(&a.name, &a.email)),
                    V::int(0x0FFE, 6),
                    V::int(0x3900, 0),
                ],
            ));
        }
    }
    let mut subnodes = vec![writer::table(0x692, writer::RECIPIENT_COLUMNS, &recipients)?];
    let mut attachments = Vec::new();
    if m.attachments.len() > 1024 {
        return Err("too many PST attachments".into());
    }
    for (i, a) in m.attachments.iter().enumerate() {
        let aid = nid(i, 0x8000, 5)?;
        let mut props = vec![
            V::int(0x3705, 1),
            V::text(0x3704, &a.name),
            V::text(0x3707, &a.name),
            V::text(0x3001, &a.name),
            V::text(0x370E, &a.mime),
            V::int(0x0E20, count(a.data.len())?),
            V::int(0x0E21, count(i)?),
            V::int(0x370B, -1),
            V::binary(0x3701, a.data.as_ref().clone()),
        ];
        if !a.content_id.is_empty() {
            props.push(V::text(0x3712, &a.content_id));
        }
        if a.inline {
            props.push(V::int(0x3714, 4));
        }
        // PidTagAttachSize is the sum of all property values, not just the payload.
        let size = props.iter().try_fold(0usize, |sum, p| sum.checked_add(p.bytes.len()).ok_or("PST attachment size overflow"))?;
        *props.iter_mut().find(|p| p.tag == 0x0E20_0003).ok_or("PST attachment size missing")? = V::int(0x0E20, count(size)?);
        subnodes.push(writer::properties(aid, 0, &props)?);
        attachments.push((
            aid,
            vec![
                V::int(0x0E20, count(size)?),
                V::int(0x0E21, count(i)?),
                V::text(0x3001, &a.name),
                V::text(0x3704, &a.name),
                V::int(0x3705, 1),
                V::int(0x370B, -1),
            ],
        ));
    }
    if !attachments.is_empty() {
        subnodes.push(writer::table(0x671, writer::ATTACHMENT_COLUMNS, &attachments)?);
    }
    writer::message(mid, parent, &values, subnodes)
}

struct Folder {
    nid: u32,
    parent: u32,
    name: String,
    children: Vec<u32>,
    rows: Vec<Row>,
}
fn folder(f: &Folder, all: &BTreeMap<u32, Folder>) -> Result<Vec<Node>> {
    let mut nodes = Vec::new();
    let unread =
        f.rows.iter().filter(|(_, v)| v.iter().find(|p| p.tag == 0x0E07_0003).is_some_and(|p| p.bytes.first().is_some_and(|b| b & 1 == 0))).count();
    let props = vec![
        V::text(0x3001, &f.name),
        V::int(0x3601, 1),
        V::int(0x3602, count(f.rows.len())?),
        V::int(0x3603, count(unread)?),
        V::boolean(0x360A, !f.children.is_empty()),
        V::text(0x3613, "IPF.Note"),
        V::int(0x6635, 0),
        V::int(0x6636, 0),
    ];
    nodes.push(writer::properties(f.nid, f.parent, &props)?);
    let mut children = Vec::new();
    for nid in &f.children {
        let c = all.get(nid).ok_or("PST child folder missing")?;
        children.push((
            *nid,
            vec![
                V::text(0x3001, &c.name),
                V::int(0x3602, count(c.rows.len())?),
                V::int(
                    0x3603,
                    count(
                        c.rows.iter().filter(|(_, v)| v.iter().any(|p| p.tag == 0x0E07_0003 && p.bytes.first().is_some_and(|b| b & 1 == 0))).count(),
                    )?,
                ),
                V::boolean(0x360A, !c.children.is_empty()),
                V::text(0x3613, "IPF.Note"),
                V::int(0x6635, 0),
                V::int(0x6636, 0),
            ],
        ));
    }
    nodes.push(writer::table((f.nid & !31) | 13, writer::HIERARCHY_COLUMNS, &children)?);
    nodes.push(writer::table((f.nid & !31) | 14, writer::CONTENTS_COLUMNS, &f.rows)?);
    nodes.push(writer::table((f.nid & !31) | 15, writer::ASSOC_COLUMNS, &[])?);
    if f.nid & 31 == 3 {
        nodes.push(writer::table((f.nid & !31) | 16, writer::SEARCH_COLUMNS, &[])?);
        nodes.push(Node { nid: (f.nid & !31) | 6, ..Node::default() });
        nodes.push(writer::properties((f.nid & !31) | 7, 0, &[V::int(0x660B, 0)])?);
    }
    Ok(nodes)
}

pub fn write<W: Write + Seek>(out: W, mb: &Mailbox, load: impl Fn(Id) -> Result<Arc<Message>>) -> Result<u64> {
    let (manifest, mut folders) = projection(mb, None)?;
    let mapping = &manifest.folder_ids;
    let mut writer = Writer::new(out)?;
    let mut sizes = BTreeMap::new();
    for &(id, mid) in &manifest.messages {
        let m = load(id)?;
        let parent = *mapping.get(&m.folder).ok_or("PST message folder missing")?;
        let node = message_node(mid, parent, &m)?;
        sizes.insert(mid, i32::try_from(writer::node_size(&node)?).map_err(|_| "PST message size exceeds 2 GiB")?);
        writer.add(node)?;
    }
    message_sizes(&mut folders, &sizes)?;
    for f in folders.values() {
        for node in folder(f, &folders)? {
            writer.add(node)?;
        }
    }
    for node in support_nodes(mb, &manifest)? {
        writer.add(node)?;
    }
    writer.add(named()?)?;
    writer.add(store_node(mb, &manifest)?)?;
    writer.finish()
}
fn support_nodes(mb: &Mailbox, manifest: &Manifest) -> Result<Vec<Node>> {
    let mut nodes = Vec::new();
    for (nid, cols) in [
        (0x60D, writer::HIERARCHY_COLUMNS),
        (0x60E, writer::CONTENTS_COLUMNS),
        (0x60F, writer::ASSOC_COLUMNS),
        (0x610, writer::SEARCH_COLUMNS),
        (0x671, writer::ATTACHMENT_COLUMNS),
        (0x692, writer::RECIPIENT_COLUMNS),
        // Empty replication templates required by the installed Outlook 2016 provider.
        (0x6B6, &[0x0E33_0014, 0x0E37_0102, 0x0E38_0003]),
        (0x6D7, &[0x001A_001F, 0x0E30_0102, 0x0E31_0102, 0x0E33_0014, 0x0E34_0102, 0x0E38_0003, 0x0E3E_0102]),
        (0x6F8, &[0x0E33_0014, 0x3007_0040]),
    ] {
        nodes.push(writer::table(nid, cols, &[])?);
    }
    let inbox = mb.inbox().and_then(|id| manifest.folder_ids.get(&id).copied()).unwrap_or(IPM);
    let rows: Vec<_> = [("", 0x122), ("IPM", inbox), ("REPORT.IPM", inbox), ("IPC", 0x122)]
        .into_iter()
        .enumerate()
        .map(|(i, (class, folder))| (i as u32 + 1, vec![V::text(0x001A, class), V::int(0x6605, folder as i32)]))
        .collect();
    nodes.push(writer::table(0x62B, &[0x001A_001F, 0x6605_0003], &rows)?);
    nodes.push(writer::table(0x64C, &[0x0039_0040, 0x0E10_0003, 0x0E14_0003], &[])?);
    nodes.push(writer::empty_hmp()?);
    for nid in [0x1E1, 0xEC1] {
        nodes.push(Node { nid, ..Node::default() });
    }
    nodes.push(Node { nid: 0x201, blocks: vec![0x2223u32.to_le_bytes().to_vec()], ..Node::default() });
    Ok(nodes)
}
fn message_sizes(folders: &mut BTreeMap<u32, Folder>, sizes: &BTreeMap<u32, i32>) -> Result<()> {
    for folder in folders.values_mut() {
        for (mid, row) in &mut folder.rows {
            let size = *sizes.get(mid).ok_or("PST native message size missing")?;
            *row.iter_mut().find(|v| v.tag == 0x0E08_0003).ok_or("PST contents size column missing")? = V::int(0x0E08, size);
        }
    }
    Ok(())
}

fn projection(mb: &Mailbox, previous: Option<&Manifest>) -> Result<(Manifest, BTreeMap<u32, Folder>)> {
    if mb.folders.len() > 40_000 || mb.messages.len() > 100_000 {
        return Err("PST preview supports at most 40,000 folders and 100,000 messages".into());
    }
    let mut state = mb.clone();
    state.messages = Default::default();
    let mut manifest = Manifest {
        kind: "MailCraft working PST".into(),
        version: 2,
        native_schema: NATIVE_SCHEMA,
        mailbox: state,
        messages: Vec::new(),
        folders: BTreeMap::new(),
        folder_ids: previous.map(|p| p.folder_ids.clone()).unwrap_or_default(),
        account_ids: previous.map(|p| p.account_ids.clone()).unwrap_or_default(),
        next_message: previous.map_or(0, |p| p.next_message),
    };
    let mut folders = BTreeMap::new();
    for (nid, parent, name) in [
        (0x122, 0x122, ""),
        (IPM, 0x122, "Top of Personal Folders"),
        (SEARCH, 0x122, "Search Root"),
        (DELETED, IPM, "Deleted Items"),
        (0x2223, 0x122, "SPAM Search Folder 2"),
    ] {
        folders.insert(nid, Folder { nid, parent, name: name.into(), children: Vec::new(), rows: Vec::new() });
    }
    for f in &mb.folders {
        if !manifest.folder_ids.contains_key(&f.id) {
            let next = nid(manifest.folder_ids.len(), 0x500, 2)?;
            if next >= (0x40000 << 5) {
                return Err("PST folder NID range exhausted".into());
            }
            manifest.folder_ids.insert(f.id, next);
        }
    }
    let mapping = &manifest.folder_ids;
    let mut accounts = BTreeMap::new();
    for a in &mb.accounts {
        let anid = if let Some(nid) = manifest.account_ids.get(&a.id) {
            *nid
        } else {
            let next = nid(manifest.account_ids.len(), 0x40000, 2)?;
            manifest.account_ids.insert(a.id, next);
            next
        };
        accounts.insert(a.id, anid);
        let name = if !a.name.is_empty() {
            a.name.as_str()
        } else if !a.email.is_empty() {
            a.email.as_str()
        } else {
            "Local mailbox"
        };
        folders.insert(anid, Folder { nid: anid, parent: IPM, name: name.into(), children: Vec::new(), rows: Vec::new() });
    }
    for f in &mb.folders {
        let nid = *mapping.get(&f.id).ok_or("PST folder mapping missing")?;
        let parent = f.parent.and_then(|p| mapping.get(&p).copied()).or_else(|| accounts.get(&f.account).copied()).unwrap_or(IPM);
        folders.insert(nid, Folder { nid, parent, name: f.name.clone(), children: Vec::new(), rows: Vec::new() });
    }
    let links: Vec<_> = folders.values().filter(|f| f.nid != 0x122).map(|f| (f.nid, f.parent)).collect();
    for (nid, parent) in links {
        folders.get_mut(&parent).ok_or("PST folder parent missing")?.children.push(nid);
    }
    let previous_messages: BTreeMap<_, _> = previous.map(|p| p.messages.iter().copied().collect()).unwrap_or_default();
    for (&id, m) in &mb.messages {
        let mid = if let Some(mid) = previous_messages.get(&id) {
            *mid
        } else {
            let mid = nid(manifest.next_message, 0x10001, 4)?;
            manifest.next_message = manifest.next_message.checked_add(1).ok_or("PST message ID overflow")?;
            mid
        };
        let parent = *mapping.get(&m.folder).ok_or("message is in an unknown folder; repair the mailbox before saving PST")?;
        manifest.messages.push((id, mid));
        let flags = i32::from(m.read) | if m.draft { 8 } else { 0 } | if m.attachments.is_empty() { 0 } else { 0x10 };
        folders.get_mut(&parent).ok_or("PST message folder missing")?.rows.push((
            mid,
            vec![
                V::int(
                    0x0017,
                    match m.importance {
                        mailcraft_model::Importance::Low => 0,
                        mailcraft_model::Importance::Normal => 1,
                        mailcraft_model::Importance::High => 2,
                    },
                ),
                V::text(0x001A, "IPM.Note"),
                V::text(0x0037, &m.subject),
                V::time(0x0039, ft(m.date)),
                V::time(0x0E06, ft(m.received)),
                V::int(0x0E07, flags),
                V::int(0x0E08, i32::try_from(m.size()).map_err(|_| "PST message is too large")?),
                V::int(0x0E17, 0),
                V::text(0x0E03, &display(&m.cc)),
                V::text(0x0E04, &display(&m.to)),
                V::time(0x3008, ft(m.received)),
                V::text(0x0042, &m.from.name),
            ],
        ));
    }
    for f in folders.values() {
        manifest.folders.insert(f.nid, (f.parent, f.name.clone()));
    }
    Ok((manifest, folders))
}
fn store_node(mb: &Mailbox, manifest: &Manifest) -> Result<Node> {
    let deleted = mb.folders.iter().find(|f| f.kind == FolderKind::Deleted).and_then(|f| manifest.folder_ids.get(&f.id)).copied().unwrap_or(DELETED);
    let state = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    if state.len() as u64 > MAX_PART {
        return Err("PST application metadata exceeds 64 MB".into());
    }
    writer::properties(
        0x21,
        0,
        &[
            V::binary(0x0FF9, KEY.to_vec()),
            V::text(0x3001, "MailCraft"),
            V::binary(0x35E0, eid(IPM)),
            V::binary(0x35E3, eid(deleted)),
            V::binary(0x35E7, eid(SEARCH)),
            // Outlook 2016 requires an explicit zero value for an unprotected PST.
            V::int(0x67FF, 0),
            V::binary(STATE, state),
        ],
    )
}

fn binary<R: Read + Seek>(pst: &mut Pst<R>, id: &MessageRef, prop: u16, max: u64) -> Result<Vec<u8>> {
    match pst.read_property(id, prop, max).map_err(|e| e.to_string())? {
        Some(PropValue::Binary(v)) => Ok(v),
        _ => Err(format!("PST property {prop:#x} is missing or damaged")),
    }
}
fn text<R: Read + Seek>(pst: &mut Pst<R>, id: &MessageRef, prop: u16) -> Result<String> {
    match pst.read_property(id, prop, MAX_PART).map_err(|e| e.to_string())? {
        Some(PropValue::String(v)) => Ok(v),
        _ => Err(format!("PST text property {prop:#x} is missing or damaged")),
    }
}
pub(super) fn check_file_size(len: u64) -> Result<()> {
    if len > writer::MAX_FILE_BYTES {
        return Err("PST preview opens working files up to 32 GiB; import larger PST files instead".into());
    }
    Ok(())
}
struct Counted<'a> {
    file: std::fs::File,
    progress: &'a crate::io::OpenProgress,
}
impl Read for Counted<'_> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        if self.progress.cancelled() {
            return Err(std::io::Error::other("opening the mailbox was cancelled"));
        }
        let n = self.file.read(b)?;
        self.progress.add_read(n as u64);
        Ok(n)
    }
}
impl Seek for Counted<'_> {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.file.seek(pos)
    }
}
pub(crate) fn open(path: &Path, progress: &crate::io::OpenProgress) -> Result<(Mailbox, Option<Disk>)> {
    let file = crate::io::regular_file(path).map_err(|e| e.to_string())?;
    file.try_lock_shared().map_err(|e| format!("PST is being saved by another process: {e}"))?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    check_file_size(len)?;
    let mut pst = Pst::open(Counted { file, progress }).map_err(|e| e.to_string())?;
    if pst.password_required() {
        return Err("password-protected PST files must be imported".into());
    }
    let bytes = binary(&mut pst, &MessageRef::item(Nid(0x21)), STATE, MAX_PART)
        .map_err(|_| "this PST is not a MailCraft working store; use Import PST to copy it into a new mailbox")?;
    let budget = crate::store::open_budget();
    let manifest: Manifest = mailcraft_model::load_limit::read_json(&bytes, &budget).map_err(|e| e.to_string())?;
    if manifest.kind != "MailCraft working PST" || !(1..=2).contains(&manifest.version) || manifest.native_schema > NATIVE_SCHEMA {
        return Err("unsupported MailCraft PST metadata version".into());
    }
    let mut mb = manifest.mailbox.clone();
    if manifest.messages.len() > 100_000 {
        return Err("PST preview message limit exceeded".into());
    }
    if !mb.messages.is_empty() {
        return Err("PST metadata has an unexpected embedded message list".into());
    }
    let tree = pst.walk_folders().map_err(|e| e.to_string())?;
    if !tree.left_out.is_empty() {
        return Err("PST folder tree is damaged".into());
    }
    let actual: BTreeMap<_, _> =
        tree.folders.iter().map(|f| (f.folder.id.0, (f.folder.parent.unwrap_or(f.folder.id).0, f.folder.name.clone()))).collect();
    if actual != manifest.folders {
        return Err("PST folders were changed outside MailCraft; import a copy before editing".into());
    }
    let mut placement = BTreeMap::new();
    for f in &tree.folders {
        if f.folder.id.kind() == 3 {
            continue;
        }
        let items = pst.items(f.folder.id).map_err(|e| e.to_string())?;
        if !items.left_out.is_empty() || items.past_cap > 0 {
            return Err("PST contents table is damaged or exceeds its limit".into());
        }
        for item in items.items {
            if placement.insert(item.id.0, f.folder.id.0).is_some() {
                return Err("duplicate message in PST folder tables".into());
            }
        }
    }
    let expected: BTreeSet<_> = manifest.messages.iter().map(|(_, nid)| *nid).collect();
    if placement.keys().copied().collect::<BTreeSet<_>>() != expected {
        return Err("PST messages were added or removed outside MailCraft; import a copy before editing".into());
    }
    let folder_ids: BTreeMap<_, _> = if manifest.version == 2 {
        manifest.folder_ids.clone()
    } else {
        mb.folders.iter().enumerate().map(|(i, f)| Ok((f.id, nid(i, 0x500, 2)?))).collect::<Result<_>>()?
    };
    let mut seen = BTreeSet::new();
    let mut stored_messages = BTreeMap::new();
    let mut refs = std::collections::HashMap::new();
    for (id, nid) in manifest.messages.iter().copied() {
        if progress.cancelled() {
            return Err("opening the mailbox was cancelled".into());
        }
        if !seen.insert(nid) || mb.messages.contains_key(&id) || Nid(nid).kind() != 4 {
            return Err("duplicate or invalid PST message ID".into());
        }
        let r = MessageRef::item(Nid(nid));
        let data = binary(&mut pst, &r, MESSAGE, MAX_PART)?;
        if manifest.version == 2 {
            let mut stored: StoredMessage = mailcraft_model::load_limit::read_json(&data, &budget).map_err(|e| e.to_string())?;
            if stored.message.id != id || placement.get(&nid) != folder_ids.get(&stored.message.folder) {
                return Err("PST message identity or placement does not match its metadata".into());
            }
            stored.message.subject = text(&mut pst, &r, 0x0037)?;
            if let Some(PropValue::Int32(flags)) = pst.read_property(&r, 0x0E07, 1024).map_err(|e| e.to_string())? {
                stored.message.read = flags & 1 != 0;
                stored.message.draft = flags & 8 != 0;
            }
            let m = stored.deferred()?;
            refs.extend(content::capture(&mut pst, nid, &stored)?);
            stored_messages.insert(id, stored);
            mb.messages.insert(id, Arc::new(m));
            continue;
        }
        let mut m: Message = mailcraft_model::load_limit::read_json(&data, &budget).map_err(|e| e.to_string())?;
        if m.id != id {
            return Err("PST message ID does not match its metadata".into());
        }
        if placement.get(&nid) != folder_ids.get(&m.folder) {
            return Err("PST messages were moved outside MailCraft; import a copy before editing".into());
        }
        m.subject = text(&mut pst, &r, 0x0037)?;
        m.body.text = text(&mut pst, &r, 0x1000)?;
        m.body.html = match pst.read_property(&r, 0x1013, MAX_PART).map_err(|e| e.to_string())? {
            Some(PropValue::Binary(v)) => Some(String::from_utf8(v).map_err(|_| "PST HTML is not UTF-8")?),
            None => None,
            _ => return Err("PST HTML is damaged".into()),
        };
        let native = pst.message(&r).map_err(|e| e.to_string())?;
        if !native.left_out.is_empty() || native.attachments.len() != m.attachments.len() {
            return Err("PST message or attachment table is damaged or was changed externally; import a copy".into());
        }
        if let Some(flags) = native.properties.int(0x0E07) {
            m.read = flags & 1 != 0;
            m.draft = flags & 8 != 0;
        }
        let body_bytes = m.body.text.len().saturating_add(m.body.html.as_ref().map_or(0, String::len)) as u64;
        if !budget.take(body_bytes) {
            return Err("PST exceeds this computer's memory budget".into());
        }
        for (a, native) in m.attachments.iter_mut().zip(&native.attachments) {
            let value = pst.read_attachment_property(&native.id, 0x3701, MAX_PART.min(budget.bytes_left())).map_err(|e| e.to_string())?;
            let Some(PropValue::Binary(bytes)) = value else {
                return Err("PST attachment content is missing or damaged".into());
            };
            if !budget.take(bytes.len() as u64) {
                return Err("PST attachment exceeds the memory budget".into());
            }
            a.data = Arc::new(bytes);
            a.kept = None;
        }
        if let Some(o) = &mut m.original {
            let bytes = binary(&mut pst, &r, ORIGINAL, MAX_PART.min(budget.bytes_left()))?;
            if !budget.take(bytes.len() as u64) {
                return Err("PST original exceeds the memory budget".into());
            }
            o.data = Arc::new(bytes);
            o.kept = None;
        }
        m.kept = None;
        mb.messages.insert(id, Arc::new(m));
    }
    let fixes = mb.repair();
    if !fixes.is_empty() {
        return Err("PST application state is inconsistent; import a copy instead of editing it".into());
    }
    let disk = if manifest.version == 2 {
        content::register(path, refs, true);
        Some(Disk::opened(path, manifest, &mb, stored_messages)?)
    } else {
        None
    };
    Ok((mb, disk))
}
