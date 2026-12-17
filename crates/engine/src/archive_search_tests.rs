// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Synthetic deferred content proves searches avoid HTML, reuse words, and retain exact matches.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, atomic::AtomicBool};

use mailcraft_model::{Attachment, Body, ContentRef, FolderKind, KeptBody, Mailbox, Message};

use super::*;
use crate::archive::Lease;

fn reference(text: &[u8]) -> ContentRef {
    ContentRef { sha256: crate::store::Digest::of(text).bytes(), len: text.len() as u64 }
}

struct Fixture {
    _dir: tempfile::TempDir,
    lease: Arc<Lease>,
    mailbox: Mailbox,
    content: HashMap<ContentRef, Arc<Vec<u8>>>,
    read: RefCell<Vec<ContentRef>>,
}

impl Fixture {
    fn new(count: usize) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let lease = Arc::new(Lease::acquire(&dir.path().join("synthetic.pst")).unwrap());
        let mailbox = Mailbox::with_local_account("Invented owner", "owner@example.org");
        let mut fixture = Self { _dir: dir, lease, mailbox, content: HashMap::new(), read: RefCell::default() };
        let account = fixture.mailbox.accounts.first().unwrap().id;
        let folder = fixture.mailbox.folder_of_kind(account, FolderKind::Inbox).unwrap();
        for i in 0..count {
            let text = format!("Café steel bracket {i}. {}", "Invented quotation with quantities and unit prices. ".repeat(20));
            let hidden = format!("Private synthetic preheader {i}");
            let text_ref = reference(text.as_bytes());
            let hidden_ref = reference(hidden.as_bytes());
            fixture.content.insert(text_ref, Arc::new(text.into_bytes()));
            fixture.content.insert(hidden_ref, Arc::new(hidden.into_bytes()));
            fixture
                .mailbox
                .add_message(Message {
                    account,
                    folder,
                    subject: format!("Synthetic supplier {i}"),
                    date: 1_700_000_000 + i as i64,
                    from: mailcraft_model::Address::new("Avery", "avery@example.org"),
                    body: Body::default(),
                    kept: Some(Box::new(KeptBody {
                        text: Some(text_ref),
                        hidden: Some(hidden_ref),
                        html: Some(reference(b"HTML must never be read by search")),
                        ..Default::default()
                    })),
                    attachments: vec![Attachment {
                        kept: Some(reference(b"attachment must stay deferred")),
                        ..Attachment::new("estimate.csv", "text/csv", Vec::new())
                    }],
                    ..Default::default()
                })
                .unwrap();
        }
        fixture
    }

    fn search(&self, query: &str) -> Searched {
        self.read.borrow_mut().clear();
        run(self.job(query), |_, r| {
            self.read.borrow_mut().push(*r);
            self.content.get(r).cloned().ok_or_else(|| "this part must stay deferred".into())
        })
        .unwrap()
    }

    fn job(&self, query: &str) -> SearchJob {
        SearchJob {
            progress: None,
            lease: self.lease.clone(),
            path: self.lease.path.clone(),
            mailbox: self.mailbox.clone(),
            query: query.into(),
            prefs: Default::default(),
            now: 1_800_000_000,
            zone: mailcraft_time::Zone::fixed(0).unwrap(),
            cancel: Arc::default(),
        }
    }
}

#[test]
fn persisted_index_survives_reopen_and_rejects_stale_or_damaged_records() {
    let mut f = Fixture::new(20);
    let path = f.lease.path.clone();
    let reopen = |f: &Fixture| {
        *f.lease.search.lock().unwrap() = Cache::open(&path, &f.mailbox);
    };
    reopen(&f);
    assert_eq!(f.search("body:steel").ids.len(), 20);
    reopen(&f);
    assert_eq!(f.search("body:brack").ids.len(), 20);
    assert!(f.read.borrow().is_empty());
    let m = Arc::make_mut(f.mailbox.messages.values_mut().next().unwrap());
    m.kept = None;
    m.body.text = "changedword".into();
    reopen(&f);
    assert_eq!(f.search("body:steel").ids.len(), 19);
    assert_eq!(f.search("body:changedword").ids.len(), 1);
    std::fs::write(crate::store::words_file(&path), b"corrupt").unwrap();
    reopen(&f);
    assert_eq!(f.search("body:steel").ids.len(), 19);
    assert_eq!(f.read.borrow().len(), 38);
}

#[test]
#[ignore = "synthetic PST timing check; run explicitly with --ignored --nocapture"]
fn persisted_pst_search_timing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("timing.pst");
    let mut mailbox = Mailbox::with_local_account("Invented owner", "owner@example.org");
    let account = mailbox.accounts.first().unwrap().id;
    let folder = mailbox.folder_of_kind(account, FolderKind::Inbox).unwrap();
    for i in 0..15_000 {
        mailbox
            .add_message(Message {
                account,
                folder,
                subject: format!("Synthetic supplier {i}"),
                body: Body { text: format!("Café steel bracket {i}. {}", "Invented quantities and unit prices. ".repeat(20)), ..Default::default() },
                ..Default::default()
            })
            .unwrap();
    }
    crate::store::save(&path, &mailbox).unwrap();
    drop(mailbox);
    let mut mailbox = crate::store::open(&path).unwrap().mailbox;
    let mut lease = Lease::acquire(&path).unwrap();
    lease.search = Arc::new(std::sync::Mutex::new(Cache::open(&path, &mailbox)));
    let mut lease = Arc::new(lease);
    for (label, query, expected) in [
        ("cold", "body:steel", 15_000),
        ("warm", "body:brack", 15_000),
        ("reopened", "body:cafe", 15_000),
        ("phrase", "body:\"steel bracket\"", 15_000),
    ] {
        if label == "reopened" {
            drop(lease);
            let mut reopened = Lease::acquire(&path).unwrap();
            mailbox = crate::store::open(&path).unwrap().mailbox;
            reopened.search = Arc::new(std::sync::Mutex::new(Cache::open(&path, &mailbox)));
            lease = Arc::new(reopened);
        }
        let job = SearchJob {
            progress: None,
            lease: lease.clone(),
            path: path.clone(),
            mailbox: mailbox.clone(),
            query: query.into(),
            prefs: Default::default(),
            now: 1_700_000_000,
            zone: mailcraft_time::Zone::fixed(0).unwrap(),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let fetch = reader(&path);
        let reads = Cell::new(0usize);
        let start = std::time::Instant::now();
        let result = run(job, |p, r| {
            reads.set(reads.get() + 1);
            fetch(p, r)
        })
        .unwrap();
        println!("synthetic PST {label}: {:.2} ms, {} content reads", start.elapsed().as_secs_f64() * 1000.0, reads.get());
        assert_eq!(result.ids.len(), expected);
        assert_eq!(result.unreadable, 0);
        if matches!(label, "warm" | "reopened") {
            assert_eq!(reads.get(), 0);
        }
    }
}

#[test]
fn refinements_reuse_the_index_without_html_or_attachment_reads() {
    let f = Fixture::new(12);
    let first = f.search("body:cafe");
    assert_eq!(first.ids.len(), 12);
    assert_eq!(first.unreadable, 0);
    assert_eq!(f.read.borrow().len(), 24);
    for query in ["body:ste", "body:café -body:missing", "prehead", "body:missing", "from:avery@example.org body:steel"] {
        let found = f.search(query);
        assert_eq!(found.unreadable, 0, "{query}");
        assert_eq!(found.ids.len(), if query == "body:missing" { 0 } else { 12 }, "{query}");
        assert!(f.read.borrow().is_empty(), "{query}: warm single-word searches need no content reads");
    }
    assert!(f.mailbox.messages.values().all(|m| m.body.text.is_empty() && m.attachments.iter().all(|a| a.data.is_empty())));
    assert!(!f.lease.path.with_extension("pst.words").exists());
}

#[test]
fn metadata_eliminates_body_reads_and_cached_phrases_are_verified() {
    let f = Fixture::new(3);
    assert!(f.search("body:steel subject:absent").ids.is_empty());
    assert!(f.read.borrow().is_empty());
    assert_eq!(f.search("subject:supplier").ids.len(), 3);
    assert!(f.read.borrow().is_empty());
    f.search("steel");
    assert_eq!(f.search("body:\"cafe steel\"").ids.len(), 3);
    assert!(!f.read.borrow().is_empty(), "index word sets do not prove phrase order");
    assert!(f.search("body:\"steel cafe\"").ids.is_empty());
    assert_eq!(f.search("-body:\"steel cafe\"").ids.len(), 3);
    assert!(f.search("-body:\"cafe steel\"").ids.is_empty());
    assert_eq!(f.search("body:\"synthetic preheader\"").ids.len(), 3);
    assert!(f.search("body:\"prices private\"").ids.is_empty(), "phrases cannot cross body/hidden-text boundaries");
}

#[test]
fn cache_limits_changed_content_and_cancelled_searches_keep_complete_results() {
    let mut f = Fixture::new(1);
    f.search("steel");
    let original = f.mailbox.messages.values_mut().next().unwrap();
    let copy = Arc::make_mut(original);
    copy.body.text = (0..=words::MAX_DOC_WORDS).map(|i| format!("word{i} ")).collect::<String>() + "finalneedle";
    copy.kept = None;
    for _ in 0..2 {
        assert_eq!(f.search("body:finalneedle").ids.len(), 1, "truncated documents fall back to full text");
        assert!(f.search("body:steel").ids.is_empty(), "changed text cannot reuse old words");
    }
    let mut job = f.job("body:finalneedle");
    job.cancel = Arc::new(AtomicBool::new(true));
    assert!(run(job, |_, _| Err("nothing should be read".into())).is_err());
    let mut cache = f.lease.search.lock().unwrap();
    cache.terms = MAX_CACHED_TERMS;
    drop(cache);
    assert_eq!(f.search("body:finalneedle").ids.len(), 1);
}

#[test]
fn cancelling_a_scan_reuses_completed_entries_and_never_publishes_partial_results() {
    let f = Fixture::new(4);
    let job = f.job("body:steel");
    let cancel = job.cancel.clone();
    let result = run(job, |_, reference| {
        cancel.store(true, Ordering::Relaxed);
        f.content.get(reference).cloned().ok_or_else(|| "missing synthetic text".into())
    });
    assert!(result.is_err());
    assert_eq!(f.search("body:steel").ids.len(), 4);
    assert_eq!(f.read.borrow().len(), 6, "the next search retains the first completed entry");

    let mut g = Fixture::new(2);
    g.lease.search.lock().unwrap().terms = MAX_CACHED_TERMS;
    assert_eq!(g.search("body:steel").ids.len(), 2, "full cache still scans uncached text");
    assert_eq!(g.read.borrow().len(), 4);
    assert_eq!(g.search("body:steel").ids.len(), 2);
    assert_eq!(g.read.borrow().len(), 4);
    let missing = g.mailbox.messages.values().next().unwrap().kept.as_deref().unwrap().text.unwrap();
    g.content.remove(&missing);
    let result = g.search("body:steel");
    assert_eq!(result.ids.len(), 1);
    assert_eq!(result.unreadable, 1);

    let last = Fixture::new(1);
    let job = last.job("steel");
    let cancel = job.cancel.clone();
    assert!(
        run(job, |_, reference| {
            cancel.store(true, Ordering::Relaxed);
            last.content.get(reference).cloned().ok_or_else(|| "missing synthetic text".into())
        })
        .is_err(),
        "cancellation during the last read must not publish a result"
    );
}

#[test]
fn replaced_entries_count_toward_the_cache_budget() {
    let mut f = Fixture::new(1);
    f.lease.search.lock().unwrap().entries = MAX_CACHED_MESSAGES - 1;
    assert_eq!(f.search("steel").ids.len(), 1);
    let original = f.mailbox.messages.values_mut().next().unwrap();
    let m = Arc::make_mut(original);
    m.body.text = "Changed synthetic text".into();
    m.kept = None;
    assert_eq!(f.search("body:changed").ids.len(), 1);
    assert!(f.search("body:steel").ids.is_empty());
    let cache = f.lease.search.lock().unwrap();
    assert_eq!(cache.entries, MAX_CACHED_MESSAGES, "replacements cannot grow the slot allocation beyond its limit");
    assert_eq!(cache.index.len(), 1);
}

#[test]
fn cold_and_cached_results_agree_with_full_text_for_mixed_filters() {
    let mut f = Fixture::new(4);
    for (i, m) in f.mailbox.messages.values_mut().enumerate() {
        let m = Arc::make_mut(m);
        m.read = i % 2 == 0;
        m.from.email = if i % 2 == 0 { "avery@example.org" } else { "avery.plus@example.org" }.into();
    }
    let queries = [
        "steel",
        "body:cafe",
        "café -body:missing",
        "-body:steel",
        "body:brack subject:suppl",
        "\"cafe steel\"",
        "-body:\"steel cafe\"",
        "body:\"synthetic preheader\"",
        "\"prices private\"",
        "from:avery@example.org steel",
        "-from:avery@example.org steel",
        "from:avery steel",
        "subject:\"synthetic supplier\" -body:absent",
        "attachment:estimate steel",
        "has:attachment is:read body:steel",
        "is:unread -body:missing",
        "after:2020-01-01 -before:2020-01-01 body:steel",
        "body:0",
        "-body:0",
    ];
    for query in queries {
        let parsed = mailcraft_model::search::Query::parse(query);
        let mut expected: Vec<_> = f
            .mailbox
            .messages
            .values()
            .filter_map(|m| {
                let loaded =
                    text_only(m, &f.lease.path, &|_, reference| f.content.get(reference).cloned().ok_or_else(|| "missing text".into())).unwrap();
                parsed.matches(&loaded, 0).then_some((m.date, m.id))
            })
            .collect();
        expected.sort_unstable_by(|a, b| b.cmp(a));
        let expected: Vec<_> = expected.into_iter().map(|(_, id)| id).collect();
        for _ in 0..2 {
            assert_eq!(f.search(query).ids, expected, "{query}");
        }
    }
}

#[test]
fn deferring_a_query_keeps_content_off_the_ui_thread() {
    use std::sync::atomic::AtomicUsize;
    struct Noting(Arc<AtomicUsize>);
    impl crate::io::ContentSource for Noting {
        fn fetch(&self, _: &Path, _: &ContentRef) -> Result<Arc<Vec<u8>>, String> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err("synthetic content must stay on the search worker".into())
        }
    }
    let f = Fixture::new(3);
    let reads = Arc::new(AtomicUsize::new(0));
    let mut session = Session::new(f.mailbox.clone());
    session.path = Some(f.lease.path.clone());
    session.content_source = Some(Arc::new(Noting(reads.clone())));
    let result = session.run("view.search", &serde_json::json!({"query": "body:steel", "scope": "everywhere", "defer": true})).unwrap();
    assert_eq!(result["pending"], "search");
    assert!(result.get("found").is_none());
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    assert_eq!(session.view.search, "body:steel");
    session.run("view.search", &serde_json::json!({"query": "body:steel", "scope": "everywhere"})).unwrap();
    assert!(reads.load(Ordering::Relaxed) > 0, "ordinary searches retain their synchronous result count");
}

#[test]
#[ignore = "synthetic 15,000-message archive timing; run explicitly"]
fn archive_search_timing_for_fifteen_thousand_synthetic_messages() {
    let f = Fixture::new(15_000);
    let start = std::time::Instant::now();
    assert_eq!(f.search("body:steel").ids.len(), 15_000);
    let cold = start.elapsed();
    let cold_reads = f.read.borrow().len();
    let start = std::time::Instant::now();
    assert_eq!(f.search("body:brack").ids.len(), 15_000);
    let warm = start.elapsed();
    let warm_reads = f.read.borrow().len();
    println!(
        "synthetic messages=15000 cold_ms={:.2} cold_reads={cold_reads} warm_ms={:.2} warm_reads={warm_reads}",
        cold.as_secs_f64() * 1000.0,
        warm.as_secs_f64() * 1000.0
    );
    assert_eq!(warm_reads, 0);
}
