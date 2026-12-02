// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use egui::{Event, Id};
use serde_json::json;

use super::super::tests::{Window, app, plain, window};
use crate::RichClipboard;

struct Board {
    paths: Result<Vec<String>, String>,
    reads: Arc<AtomicUsize>,
}

impl RichClipboard for Board {
    fn put(&self, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn html(&self) -> Option<String> {
        None
    }
    fn has_files(&self) -> bool {
        true
    }
    fn files(&self) -> Result<Vec<String>, String> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.paths.clone()
    }
    fn image(&self) -> Option<Vec<u8>> {
        panic!("copied files must not become inline pictures")
    }
}

struct Files(std::path::PathBuf);

impl Files {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("mailcraft-paste-files-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn file(&self, name: &str) -> String {
        let path = self.0.join(name);
        std::fs::write(&path, format!("synthetic {name}")).unwrap();
        path.to_string_lossy().into_owned()
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn writing(paths: Result<Vec<String>, String>) -> (Window, Arc<AtomicUsize>) {
    let mut app = app();
    app.execute("mail.new", json!({"to": "ada@example.org", "subject": "Clipboard", "body": "Keep this text"})).unwrap();
    app.execute("compose.set", json!({"body": "Keep this text"})).unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    app.services.clipboard = Some(Box::new(Board { paths, reads: reads.clone() }));
    app.want_body_focus();
    (window(app), reads)
}

fn paste(h: &mut Window) {
    h.event(Event::Paste(String::new()));
    h.run_steps(3);
}

fn names(h: &Window) -> Vec<String> {
    h.state().session.compose.as_ref().unwrap().attachments.iter().map(|a| a.name.clone()).collect()
}

#[test]
fn copied_files_attach_once_in_order_and_leave_selected_body_untouched() {
    let files = Files::new("body");
    let (mut h, reads) = writing(Ok(vec![files.file("Báo cáo.txt"), files.file("budget.csv")]));
    h.state_mut().execute("compose.select", json!({"from": 0, "to": 4})).unwrap();
    let before = plain(&h);
    paste(&mut h);
    assert_eq!(names(&h), ["Báo cáo.txt", "budget.csv"]);
    assert_eq!(plain(&h), before);
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    h.run_steps(5);
    assert_eq!(names(&h).len(), 2);
    let attachments = &h.state().session.compose.as_ref().unwrap().attachments;
    assert_eq!(attachments[0].data.as_ref(), b"synthetic B\xc3\xa1o c\xc3\xa1o.txt");
}

#[test]
fn busy_clipboard_changes_no_text_and_does_not_retry_on_later_frames() {
    let (mut h, reads) = writing(Err("busy".into()));
    let before = plain(&h);
    paste(&mut h);
    assert!(names(&h).is_empty());
    assert_eq!(plain(&h), before);
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    assert!(h.state().status_msg.as_ref().unwrap().0.contains("Copy them again"));
}

#[test]
fn nonempty_pasted_text_stays_text_even_if_a_file_format_is_also_offered() {
    let files = Files::new("text");
    let (mut h, reads) = writing(Ok(vec![files.file("notes.txt")]));
    h.event(Event::Paste("plain text".into()));
    h.run_steps(3);
    assert!(names(&h).is_empty());
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    assert!(plain(&h).contains("plain text"));
}

#[test]
fn a_dialog_or_an_unrelated_text_field_never_attaches_files() {
    let files = Files::new("focus");
    let (mut h, reads) = writing(Ok(vec![files.file("notes.txt")]));
    let unrelated = Id::unique("unrelated-field");
    h.ctx.memory_mut(|m| m.request_focus(unrelated));
    paste(&mut h);
    assert!(names(&h).is_empty());
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    h.state_mut().run("ui.dialog", json!({"name": "wordCount"})).unwrap();
    assert!(h.state().dialog.is_some());
    paste(&mut h);
    assert!(names(&h).is_empty());
    assert_eq!(reads.load(Ordering::Relaxed), 0);
}

#[test]
fn missing_files_and_folders_do_not_keep_valid_files_out() {
    let files = Files::new("invalid");
    let missing = files.0.join("missing.txt").to_string_lossy().into_owned();
    let (mut h, reads) = writing(Ok(vec![missing, files.0.to_string_lossy().into_owned(), files.file("valid.txt")]));
    paste(&mut h);
    assert_eq!(names(&h), ["valid.txt"]);
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    assert!(h.state().status_msg.as_ref().unwrap().0.contains("missing.txt"));
}

#[test]
fn pasted_files_work_in_each_recipient_field_and_the_subject_without_editing_them() {
    for label in ["To", "Cc", "Bcc", "Subject"] {
        let files = Files::new(label);
        let mut app = app();
        let compose = app
            .execute("mail.new", json!({"to": "ada@example.org", "cc": "kit@example.org", "bcc": "sam@example.org", "subject": "Keep subject"}))
            .unwrap()["compose"]
            .as_u64()
            .unwrap();
        app.compose_bcc.insert(compose);
        let reads = Arc::new(AtomicUsize::new(0));
        app.services.clipboard = Some(Box::new(Board { paths: Ok(vec![files.file("notes.txt")]), reads: reads.clone() }));
        let mut h = egui_kittest::Harness::builder()
            .with_accessibility_check(false)
            .allow_missing_glyphs()
            .with_size(egui::vec2(1000.0, 700.0))
            .build_ui_state(
                move |ui, app: &mut crate::MailApp| {
                    let id = ui.scope_id().with(("compose", label));
                    ui.memory_mut(|m| m.request_focus(id));
                    crate::compose::show_in(app, ui, None, true);
                },
                app,
            );
        h.run_steps(2);
        let before = h.state().session.compose.as_ref().unwrap().clone();
        paste(&mut h);
        assert_eq!(names(&h), ["notes.txt"], "{label}");
        assert_eq!(reads.load(Ordering::Relaxed), 1, "{label}");
        let after = h.state().session.compose.as_ref().unwrap();
        assert_eq!((&after.to, &after.cc, &after.bcc, &after.subject), (&before.to, &before.cc, &before.bcc, &before.subject), "{label}");
    }
}
