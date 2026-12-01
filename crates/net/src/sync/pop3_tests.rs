// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Only loopback, synthetic mail and per-test certificate authorities are used here.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::thread;

use mailcraft_model::pop::{Pop3Source, Pop3State};
use mailcraft_model::{AccountKind, Server};

use super::*;

const MAIL: &str = "From: sender@example.org\r\nTo: ada@example.org\r\nSubject: POP3 test\r\nMessage-ID: <pop3@example.org>\r\n\r\n..leading dot\r\n";

fn talk<S: Read + Write>(stream: S, greeting: bool, broken: bool) -> Vec<String> {
    let mut io = BufReader::new(stream);
    if greeting {
        io.get_mut().write_all(b"+OK test\r\n").unwrap();
        io.get_mut().flush().unwrap();
    }
    let mut commands = Vec::new();
    loop {
        let mut line = String::new();
        if io.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let line = line.trim_end().to_string();
        let response = match line.as_str() {
            "USER ada@example.org" | "PASS synthetic-pass" => "+OK\r\n".to_string(),
            "UIDL" => "+OK\r\n1 uid-one\r\n2 uid-two\r\n.\r\n".into(),
            "LIST" => format!("+OK\r\n1 {}\r\n2 {}\r\n.\r\n", MAIL.len(), MAIL.len()),
            "RETR 1" if broken => "+OK\r\nSubject: incomplete\r\n".into(),
            "RETR 1" | "RETR 2" => format!("+OK\r\n{MAIL}.\r\n"),
            "QUIT" => "+OK goodbye\r\n".into(),
            _ => "-ERR unsupported\r\n".into(),
        };
        let done = line == "QUIT" || (line == "RETR 1" && broken);
        commands.push(line);
        if io.get_mut().write_all(response.as_bytes()).is_err() || io.get_mut().flush().is_err() || done {
            break;
        }
    }
    commands
}

fn request(port: u16, security: Security) -> SyncRequest {
    SyncRequest {
        account: Account {
            id: 7,
            email: "ada@example.org".into(),
            kind: AccountKind::Pop3,
            incoming: Some(Server { host: "127.0.0.1".into(), port, security }),
            ..Default::default()
        },
        password: "synthetic-pass".into(),
        ..Default::default()
    }
}

fn serving(broken: bool) -> (SyncRequest, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        talk(stream, true, broken)
    });
    (request(port, Security::None), server)
}

#[test]
fn pop3_downloads_only_unseen_uidls_and_keeps_server_mail() {
    let (mut req, server) = serving(false);
    req.account.pop3 = Some(Pop3State { source: Pop3Source::of(&req.account).unwrap(), seen: BTreeSet::from(["uid-two".into()]) });
    let result = sync(&req);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let pop = result.pop3.unwrap();
    assert_eq!(pop.new.len(), 1);
    assert_eq!(pop.new[0].uidl, "uid-one");
    assert!(pop.new[0].message.body.text.contains(".leading dot"));
    assert_eq!(pop.new[0].message.uid, 0);
    let commands = server.join().unwrap();
    assert!(commands.contains(&"RETR 1".into()));
    assert!(!commands.contains(&"RETR 2".into()));
    assert!(commands.iter().all(|s| !s.starts_with("DELE")));
}

#[test]
fn pop3_interruption_keeps_completed_messages_but_not_truncated_one() {
    let (req, server) = serving(true);
    let result = sync(&req);
    assert_eq!(result.new_count(), 1);
    assert_eq!(result.pop3.as_ref().unwrap().new[0].uidl, "uid-two");
    assert!(!result.errors.is_empty());
    assert!(server.join().unwrap().iter().all(|s| !s.starts_with("DELE")));
}

#[test]
fn pop3_streamed_pieces_can_be_applied_independently_and_cancelled() {
    let (req, server) = serving(false);
    let cancel = AtomicBool::new(false);
    let mut pieces = Vec::new();
    let limits = Limits { batch_messages: 1, ..Limits::in_pieces() };
    sync_as(&req, limits, Host::default(), &cancel, &mut |piece| {
        if piece.new_count() > 0 {
            cancel.store(true, Ordering::Relaxed);
        }
        pieces.push(piece);
    });
    assert_eq!(pieces.iter().map(SyncResult::new_count).sum::<usize>(), 1);
    assert!(pieces.last().unwrap().stopped);
    assert!(!pieces.last().unwrap().partial);
    let commands = server.join().unwrap();
    assert!(!commands.contains(&"RETR 1".into()));
}

#[test]
fn pop3_tls_and_stls_encrypt_before_password_and_validate_certificates() {
    crate::tls_test_support::with_tls(|config| {
        for security in [Security::Tls, Security::StartTls] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let config = config.clone();
            let server = thread::spawn(move || {
                let (mut tcp, _) = listener.accept().unwrap();
                tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                if security == Security::StartTls {
                    tcp.write_all(b"+OK ready\r\n").unwrap();
                    let mut plain = BufReader::new(tcp);
                    let mut command = String::new();
                    plain.read_line(&mut command).unwrap();
                    assert_eq!(command, "STLS\r\n");
                    assert!(plain.buffer().is_empty());
                    tcp = plain.into_inner();
                    tcp.write_all(b"+OK begin TLS\r\n").unwrap();
                }
                let tls = rustls::StreamOwned::new(rustls::ServerConnection::new(config).unwrap(), tcp);
                talk(tls, security == Security::Tls, false)
            });
            let result = sync(&request(port, security));
            assert!(result.errors.is_empty(), "{:?}", result.errors);
            assert_eq!(result.new_count(), 2);
            let commands = server.join().unwrap();
            assert_eq!(commands.first().unwrap(), "USER ada@example.org");
        }
    });
}

#[test]
fn pop3_stls_refusal_sends_no_password_and_oauth_is_not_sent() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        tcp.write_all(b"+OK\r\n").unwrap();
        let mut io = BufReader::new(tcp);
        let mut line = String::new();
        io.read_line(&mut line).unwrap();
        assert_eq!(line, "STLS\r\n");
        io.get_mut().write_all(b"-ERR TLS unavailable\r\n").unwrap();
        let mut rest = String::new();
        let _ = io.read_to_string(&mut rest);
        assert!(!rest.contains("USER") && !rest.contains("PASS"));
    });
    let result = sync(&request(port, Security::StartTls));
    assert!(!result.errors.is_empty());
    server.join().unwrap();
    let mut req = request(1, Security::Tls);
    req.account.oauth = Some(Default::default());
    let error = pop3::open(&req.account, "synthetic-token", &Patience::default(), None).unwrap_err();
    assert!(matches!(error, NetError::Config(_)));
}

fn listing_server(uidl: &'static str, sizes: &'static str) -> (SyncRequest, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut io = BufReader::new(stream);
        io.get_mut().write_all(b"+OK\r\n").unwrap();
        let mut commands = Vec::new();
        loop {
            let mut command = String::new();
            if io.read_line(&mut command).unwrap_or(0) == 0 {
                break;
            }
            let command = command.trim_end().to_string();
            let response = match command.as_str() {
                "UIDL" => uidl.to_string(),
                "LIST" => sizes.to_string(),
                "RETR 1" | "RETR 2" => format!("+OK\r\n{MAIL}.\r\n"),
                _ => "+OK\r\n".into(),
            };
            let done = command == "QUIT";
            commands.push(command);
            if io.get_mut().write_all(response.as_bytes()).is_err() || io.get_mut().flush().is_err() || done {
                break;
            }
        }
        commands
    });
    (request(port, Security::None), server)
}

#[test]
fn pop3_empty_maildrop_initializes_history_and_duplicate_uidls_download_once() {
    let (req, server) = listing_server("+OK\r\n.\r\n", "+OK\r\n.\r\n");
    let result = sync(&req);
    assert!(result.errors.is_empty());
    assert!(result.has_news() && result.pop3.is_some());
    assert_eq!(result.new_count(), 0);
    server.join().unwrap();
    let (req, server) = listing_server("+OK\r\n1 identical\r\n2 identical\r\n.\r\n", "+OK\r\n1 140\r\n2 140\r\n.\r\n");
    let result = sync(&req);
    assert!(result.errors.is_empty());
    assert_eq!(result.new_count(), 1);
    assert_eq!(server.join().unwrap().iter().filter(|c| c.starts_with("RETR ")).count(), 1);
}

#[test]
fn pop3_refuses_missing_uidl_and_inconsistent_listings_without_retrieving() {
    for (uidl, sizes) in [("-ERR UIDL unavailable\r\n", "+OK\r\n.\r\n"), ("+OK\r\n1 one\r\n.\r\n", "+OK\r\n2 10\r\n.\r\n")] {
        let (req, server) = listing_server(uidl, sizes);
        let result = sync(&req);
        assert!(!result.errors.is_empty());
        assert_eq!(result.new_count(), 0);
        assert!(result.pop3.is_none());
        assert!(server.join().unwrap().iter().all(|c| !c.starts_with("RETR ")));
    }
}

#[test]
fn pop3_bounds_actual_retrieval_even_when_list_understates_size() {
    let (req, server) = listing_server("+OK\r\n1 one\r\n.\r\n", "+OK\r\n1 1\r\n.\r\n");
    let result = sync_within(&req, Limits { largest: 32, ..Limits::in_pieces() });
    assert!(!result.errors.is_empty());
    assert_eq!(result.new_count(), 0);
    assert!(server.join().unwrap().contains(&"RETR 1".into()));
}

#[test]
fn pop3_refuses_unencrypted_remote_servers_without_connecting() {
    let mut req = request(110, Security::None);
    req.account.incoming.as_mut().unwrap().host = "pop.example.org".into();
    let error = pop3::open(&req.account, req.secret(), &Patience::default(), None).unwrap_err();
    assert!(matches!(error, NetError::Config(_)));
    assert!(error.to_string().contains("no encryption"));
}

#[test]
fn pop3_sends_through_smtp_without_imap_or_remote_sent_copies() {
    use crate::fake::{Fake, SmtpWorld};
    use mailcraft_model::Address;

    let smtp = Fake::smtp(SmtpWorld { user: "ada@example.org".into(), password: "synthetic-pass".into(), auth: true, ..Default::default() });
    let (mut req, pop) = serving(false);
    req.account.outgoing = Some(Server { host: "127.0.0.1".into(), port: smtp.port, security: Security::None });
    req.outbox.push(Message {
        id: 42,
        account: req.account.id,
        from: Address::new("Ada", "ada@example.org"),
        to: vec![Address::new("Recipient", "recipient@example.org")],
        subject: "POP3 uses SMTP".into(),
        ..Default::default()
    });
    let result = sync(&req);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.sent, vec![42]);
    assert!(result.filed.is_empty());
    assert_eq!(result.new_count(), 2);
    let sent = smtp.world();
    assert_eq!(sent.delivered.len(), 1);
    assert!(sent.delivered[0].data.contains("Subject: POP3 uses SMTP"));
    assert!(pop.join().unwrap().iter().all(|c| !c.starts_with("DELE") && !c.contains("APPEND")));
}
