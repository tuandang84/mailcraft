// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use super::print_pdf::{self, Paper};
use crate::Session;
use mailcraft_model::{Address, Attachment, Body, Message};
use serde_json::json;

#[test]
fn decomposed_vietnamese_accents_print_like_precomposed_text() {
    use unicode_normalization::UnicodeNormalization;
    let text = "Báo giá – Nguyễn Đặng\nTiếng Việt: ă â ê ô ơ ư đ ắ ễ ộ ợ ự";
    let composed = print_pdf::render(&[text.into()], Paper::A4).unwrap();
    let decomposed = print_pdf::render(&[text.nfd().collect()], Paper::A4).unwrap();
    assert_eq!(decomposed.missing_glyphs, 0);
    assert_eq!(decomposed.bytes, composed.bytes);
}

#[test]
fn unicode_pdf_embeds_the_font_and_maps_vietnamese_back_to_unicode() {
    let result = print_pdf::render(&["Báo giá – Nguyễn Đặng\nTiếng Việt: ă â ê ô ơ ư đ ắ ễ ộ ợ ự".into()], Paper::A4).unwrap();
    assert_eq!(result.pages, 1);
    assert_eq!(result.missing_glyphs, 0);
    assert!(result.bytes.starts_with(b"%PDF-"));
    assert!(result.bytes.ends_with(b"%%EOF"));
    let pdf = String::from_utf8_lossy(&result.bytes);
    assert!(pdf.contains("/FontFile2"));
    assert!(pdf.contains("/ToUnicode"));
    assert!(pdf.contains("1EAF"));
    assert!(pdf.contains("1EF1"));
}
#[test]
fn pdf_wraps_long_lines_and_paginates_each_message_separately() {
    let text = "Nội dung dài ".repeat(5000);
    let result = print_pdf::render(&[text, "Second message".into()], Paper::Letter).unwrap();
    assert!(result.pages > 3);
    assert!(print_pdf::render(&[], Paper::A4).is_err());
    assert!(print_pdf::render(&vec!["x".into(); 101], Paper::A4).is_err());
    assert!(print_pdf::render(&["x\n".repeat(100_000)], Paper::A4).is_err());
}
#[test]
fn mail_pdf_excludes_hidden_text_tracking_urls_and_bcc_without_mutating_mail() {
    let mut s = Session::empty();
    let folder = s.view.folder;
    let account = s.mailbox.folder(folder).unwrap().account;
    let id = s
        .mailbox
        .add_message(Message {
            account,
            folder,
            subject: "Báo giá".into(),
            from: Address::new("An", "an@example.org"),
            to: vec![Address::new("Bình", "binh@example.org")],
            bcc: vec![Address::new("Secret", "hidden@example.org")],
            body: Body {
                text: "False alternative".into(),
                html: Some(
                    "<p>Visible body</p><p style='display:none'>HIDDEN-PREHEADER</p><img src='https://tracker.example/pixel'><script>RUN-ME</script>"
                        .into(),
                ),
            },
            hidden_text: "HIDDEN-SEARCH-TEXT".into(),
            attachments: vec![Attachment::new("báo giá.txt", "text/plain", b"private bytes".to_vec())],
            ..Default::default()
        })
        .unwrap();
    let before = s.mailbox.clone();
    let result = s.run("file.exportPdf", &json!({"id": id})).unwrap();
    assert_eq!(result["pages"], 1);
    assert_eq!(result["missingGlyphs"], 0);
    assert_eq!(s.mailbox, before);
    assert!(s.run("file.exportPdf", &json!({"id": id, "paper": "junk"})).is_err());
    let bytes = crate::cmd::base64_decode(result["data"].as_str().unwrap()).unwrap();
    assert!(bytes.starts_with(b"%PDF-"));
    let text = crate::cmd::print_mail::text(&s, s.mailbox.message(id).unwrap()).unwrap();
    assert!(text.contains("Visible body"));
    assert!(text.contains("báo giá.txt"));
    for hidden in ["HIDDEN-PREHEADER", "HIDDEN-SEARCH-TEXT", "hidden@example.org", "tracker.example", "RUN-ME", "False alternative", "private bytes"]
    {
        assert!(!text.contains(hidden), "{hidden}");
    }
}
