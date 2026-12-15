// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Send as New Mail copies one visible message into a fresh, editable compose without recipients.

use mailcraft_model::{Address, Attachment, Body, FolderKind, Message};
use serde_json::json;

use super::quote_tests::session;
use crate::{BodyFormat, Session};

fn run(s: &mut Session, id: &str, params: serde_json::Value) -> serde_json::Value {
    s.run(id, &params).unwrap_or_else(|e| panic!("{id} {params}: {e}"))
}

fn message(s: &mut Session) -> u64 {
    let account = s.mailbox.default_account().unwrap().id;
    let inbox = s.mailbox.folder_of_kind(account, FolderKind::Inbox).unwrap();
    s.mailbox
        .add_message(Message {
            account,
            folder: inbox,
            from: Address::new("Avery Quinn", "avery@example.org"),
            to: vec![Address::new("Original recipient", "first@example.org")],
            cc: vec![Address::new("Copy recipient", "copy@example.org")],
            bcc: vec![Address::new("Blind recipient", "blind@example.org")],
            subject: "Supplier offer & prices".into(),
            message_id: "original-message@example.org".into(),
            in_reply_to: "earlier-message@example.org".into(),
            references: vec!["thread-root@example.org".into()],
            reply_to: vec![Address::new("Original reply address", "replies@example.org")],
            body: Body {
                text: "Items\tPrice\nPart A\t12.30\nPart B\t14.50".into(),
                html: Some(
                    "<html><body><table><tr><th>Items</th><th>Price</th></tr>\
                     <tr><td>Part A<img src=\"cid:logo@example.org\"></td><td align=\"right\">12.30</td></tr>\
                     <tr><td>Part B</td><td align=\"right\">14.50</td></tr></table>\
                     <p><img src=\"cid:logo@example.org\" alt=\"logo\"></p>\
                     <div style=\"display:none\">private preheader</div>\
                     <script>not visible content</script></body></html>"
                        .into(),
                ),
            },
            attachments: vec![
                Attachment {
                    content_id: "logo@example.org".into(),
                    inline: true,
                    ..Attachment::new("logo.png", "image/png", b"\x89PNG\r\n\x1a\nsmall logo".to_vec())
                },
                Attachment::new("price-list.pdf", "application/pdf", b"synthetic PDF".to_vec()),
            ],
            ..Default::default()
        })
        .unwrap()
}

#[test]
fn visible_content_is_copied_into_a_fresh_message_with_no_recipients() {
    let mut s = session();
    let id = message(&mut s);
    let original = s.mailbox.message(id).unwrap().clone();
    let result = run(&mut s, "mail.sendAsNew", json!({"id": id}));
    assert_eq!(result["from"], json!(id));

    let c = s.compose.as_ref().unwrap();
    assert_eq!(c.subject, "Supplier offer & prices");
    assert!(c.to.is_empty() && c.cc.is_empty() && c.bcc.is_empty());
    assert!(c.reply_to.is_empty() && c.in_reply_to.is_empty() && c.references.is_empty());
    assert!(c.source.is_none() && c.draft.is_none() && c.quote.is_none());
    assert!(c.dirty, "the copied message is ready to edit and save");
    assert_eq!(c.format, BodyFormat::Html);
    assert!(c.signature.is_none(), "do not append a second signature to copied content");
    assert!(c.body.text().to_plain().contains("Items\tPrice"));
    assert!(c.body.text().to_plain().contains("Part A\t12.30"));
    assert!(c.body.text().to_plain().contains("Part B\t14.50"));
    assert!(c.body.text().paragraphs().iter().flat_map(|p| &p.runs).any(|r| r.table.is_some()), "the table remains an editable grid");
    let at = (0..c.body.text().len()).find(|&at| c.body.text().table_at(at).is_some()).unwrap();
    assert!(
        c.body.text().table_at(at).unwrap().rows()[1][0].lines.iter().flatten().any(|run| run.picture.is_some()),
        "the picture stays inside its table cell"
    );
    assert!(!c.body.text().to_plain().contains("private preheader"));
    assert!(!c.body.text().to_plain().contains("not visible content"));
    assert_eq!(c.pictures.len(), 1);
    assert_eq!(c.pictures.first().map(|p| p.data.as_slice()), Some(&b"\x89PNG\r\n\x1a\nsmall logo"[..]));
    assert_eq!(c.attachments.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["price-list.pdf"]);
    assert_eq!(c.account, original.account);
    assert_eq!(s.mailbox.message(id), Some(&original));
}

#[test]
fn a_plain_text_message_keeps_its_body_and_does_not_add_a_signature() {
    let mut s = session();
    let id = message(&mut s);
    s.mailbox.message_mut(id).unwrap().body = Body { text: "Plain body\nSecond line".into(), html: None };
    let original = s.mailbox.message(id).unwrap().clone();

    run(&mut s, "mail.sendAsNew", json!({"id": id}));
    let c = s.compose.as_ref().unwrap();
    assert_eq!(c.subject, original.subject);
    assert_eq!(c.body.text().to_plain(), "Plain body\nSecond line");
    assert_eq!(c.format, BodyFormat::Plain);
    assert!(c.signature.is_none());
    assert!(c.to.is_empty() && c.cc.is_empty() && c.bcc.is_empty());
    assert_eq!(s.mailbox.message(id), Some(&original));
}

#[test]
fn copied_html_keeps_only_the_content_visible_in_the_reading_pane_and_safe_links() {
    let mut s = session();
    let id = message(&mut s);
    s.mailbox.message_mut(id).unwrap().body = Body {
        text: "Fallback text that was not shown".into(),
        html: Some(
            "<style>@media(max-width:900px){.wide{display:none}}@media(min-width:901px){.narrow{display:none}}</style>\
             <p class=\"wide\">Wide copy</p><p class=\"narrow\">Narrow copy</p>\
             <p><a href=\"javascript:alert(1)\">Label</a> <a href=\"https://example.org/offer\">Offer</a></p>\
             <div style=\"display:none\">Hidden content</div><script>active_content()</script>"
                .into(),
        ),
    };
    let original = s.mailbox.message(id).unwrap().clone();
    s.read_at(id, crate::ReadIn::Pane, mailcraft_html::Env::for_pane(800.0, false), false);
    run(&mut s, "mail.sendAsNew", json!({"id": id}));
    let c = s.compose.as_ref().unwrap();
    let html = mailcraft_mime_model::rich::to_html(c.body.text());
    assert!(html.contains("Narrow copy") && html.contains("https://example.org/offer"), "{html}");
    for excluded in ["Wide copy", "Hidden content", "Fallback text", "active_content", "javascript:", "<script", "<style"] {
        assert!(!html.contains(excluded), "{excluded}: {html}");
    }
    assert_eq!(s.mailbox.message(id), Some(&original));
}

#[test]
fn copying_from_a_message_window_uses_what_that_window_showed() {
    let mut s = session();
    let id = message(&mut s);
    s.mailbox.message_mut(id).unwrap().body.html = Some(
        "<style>@media(max-width:900px){.wide{display:none}}@media(min-width:901px){.narrow{display:none}}</style>\
         <p class=\"wide\">Wide copy</p><p class=\"narrow\">Narrow copy</p>"
            .into(),
    );
    s.read_at(id, crate::ReadIn::Pane, mailcraft_html::Env::for_pane(800.0, false), false);
    s.read_at(id, crate::ReadIn::Window(7), mailcraft_html::Env::for_pane(1200.0, true), false);
    let original = s.mailbox.message(id).unwrap().clone();
    run(&mut s, "mail.sendAsNew", json!({"id": id, "window": 7}));
    let plain = s.compose.as_ref().unwrap().body.text().to_plain();
    assert!(plain.contains("Wide copy") && !plain.contains("Narrow copy"), "{plain}");
    assert_eq!(s.mailbox.message(id), Some(&original));
}

#[test]
fn opens_beside_an_existing_unsaved_message() {
    let mut s = session();
    run(&mut s, "mail.new", json!({}));
    run(&mut s, "compose.set", json!({"subject": "Keep this draft", "body": "Unsaved work"}));
    let existing = s.compose.as_ref().unwrap().id;
    let id = message(&mut s);

    run(&mut s, "mail.sendAsNew", json!({"id": id}));
    assert_eq!(s.composing_count(), 2);
    assert_eq!(s.compose.as_ref().unwrap().subject, "Supplier offer & prices");
    let saved = s.composing_by_id(existing).unwrap();
    assert_eq!(saved.subject, "Keep this draft");
    assert!(saved.body.text().to_plain().contains("Unsaved work"));
    assert!(!saved.dirty, "the existing message was saved before the new one opened");
}

#[test]
fn messages_not_whole_here_and_malformed_targets_are_refused() {
    let mut s = session();
    let id = message(&mut s);
    for params in [json!({"id": null}), json!({"id": "not an id"}), json!({"ids": [id, id + 1]})] {
        assert!(s.run("mail.sendAsNew", &params).is_err(), "{params}");
    }
    assert!(s.compose.is_none());
    s.mailbox.message_mut(id).unwrap().unfetched = true;
    assert!(s.run("mail.sendAsNew", &json!({"id": id})).is_err());
    assert!(s.compose.is_none());
}

#[test]
fn edited_table_and_inline_picture_survive_saving_and_reopening_the_draft() {
    let mut s = session();
    let id = message(&mut s);
    // The reading pane resolves escaped CIDs even when the sender calls the picture a file.
    s.mailbox.message_mut(id).unwrap().attachments[0].inline = false;
    s.mailbox.message_mut(id).unwrap().body.html.as_mut().unwrap().push_str("<p><img src=\"cid:logo%40example.org\"></p>");
    let original = s.mailbox.message(id).unwrap().clone();
    run(&mut s, "mail.sendAsNew", json!({"id": id}));
    let c = s.compose.as_ref().unwrap();
    assert_eq!(c.pictures.len(), 1, "the repeated picture shares one inline part");
    let at = (0..c.body.text().len()).find(|&at| c.body.text().table_at(at).is_some()).unwrap();
    run(&mut s, "compose.tableCell", json!({"at": at, "row": 1, "cell": 1, "expected": "12.30", "text": "18.75"}));
    let c = s.compose.as_ref().unwrap();
    assert!(c.body.text().to_plain().contains("Part A\t18.75"));
    assert_eq!(c.body.text().table_at(at).unwrap().rows()[1][1].alignment, mailcraft_model::rich::CellAlignment::Right);
    let pictures = c.pictures.iter().map(|p| p.data.clone()).collect::<Vec<_>>();
    let draft = run(&mut s, "compose.saveDraft", json!({}))["draft"].as_u64().unwrap();
    let saved = s.loaded_message(draft).unwrap();
    let html = saved.body.html.as_deref().unwrap();
    assert!(html.contains("<table ") && html.contains("18.75") && html.contains("<img src=\"cid:"), "{html}");
    assert!(saved.to.is_empty() && saved.cc.is_empty() && saved.bcc.is_empty());
    assert!(saved.reply_to.is_empty() && saved.in_reply_to.is_empty() && saved.references.is_empty());
    assert_ne!(saved.message_id, original.message_id);
    run(&mut s, "compose.close", json!({}));
    run(&mut s, "mail.editDraft", json!({"id": draft}));
    let c = s.compose.as_ref().unwrap();
    assert_eq!(c.subject, original.subject);
    assert!(c.body.text().to_plain().contains("Part A\t18.75"));
    assert!(c.body.text().paragraphs().iter().flat_map(|p| &p.runs).any(|r| r.table.is_some()));
    let at = (0..c.body.text().len()).find(|&at| c.body.text().table_at(at).is_some()).unwrap();
    let table = c.body.text().table_at(at).unwrap();
    assert!(table.rows()[1][0].lines.iter().flatten().any(|run| run.picture.is_some()));
    assert_eq!(table.rows()[1][1].alignment, mailcraft_model::rich::CellAlignment::Right);
    assert_eq!(c.pictures.iter().map(|p| p.data.clone()).collect::<Vec<_>>(), pictures);
    assert_eq!(c.attachments.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["price-list.pdf"]);
    assert_eq!(s.mailbox.message(id), Some(&original));
}

#[test]
fn table_cell_edits_are_undoable_and_stale_or_hostile_targets_change_nothing() {
    let mut s = session();
    let id = message(&mut s);
    run(&mut s, "mail.sendAsNew", json!({"id": id}));
    let before = s.compose.as_ref().unwrap().body.text().clone();
    let at = (0..before.len()).find(|&at| before.table_at(at).is_some()).unwrap();
    run(&mut s, "compose.tableCell", json!({"at": at, "row": 1, "cell": 0, "expected": "Part A", "text": "Part C\nRevised"}));
    assert!(s.compose.as_ref().unwrap().body.text().to_plain().contains("Part C Revised"));
    assert!(s.compose.as_ref().unwrap().body.text().table_at(at).unwrap().rows()[1][0].lines.iter().flatten().any(|run| run.picture.is_some()));
    run(&mut s, "compose.undo", json!({}));
    assert_eq!(s.compose.as_ref().unwrap().body.text(), &before);
    run(&mut s, "compose.redo", json!({}));
    let after = s.compose.as_ref().unwrap().body.clone();
    for params in [
        json!({"at": at, "row": 1, "cell": 0, "expected": "Part A", "text": "wrong"}),
        json!({"at": u64::MAX, "row": 0, "cell": 0, "expected": "", "text": "wrong"}),
        json!({"at": at, "row": u64::MAX, "cell": 0, "expected": "", "text": "wrong"}),
        json!({"at": at, "row": 0, "cell": u64::MAX, "expected": "", "text": "wrong"}),
        json!({"at": at, "row": 1, "cell": 0, "expected": "Part C\nRevised", "text": "x".repeat(mailcraft_model::rich::MAX_CHARS + 1)}),
    ] {
        assert!(s.run("compose.tableCell", &params).is_err());
        assert_eq!(s.compose.as_ref().unwrap().body, after);
    }
}
