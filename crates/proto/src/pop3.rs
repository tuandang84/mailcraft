// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! POP3 receiving (RFC 1939) and STLS (RFC 2595), over any bounded stream.
//! Deletions are marked in TRANSACTION and committed only by a successful QUIT (RFC 1939).

use std::collections::BTreeMap;
use std::io::{Read, Write};

use mailcraft_i18n::said;

use crate::line::Wire;
use crate::{MAX_LITERAL, ProtoError, Secrets, tidy};

/// Most messages one maildrop listing accepts; history is kept separately by the model.
pub const MAX_MESSAGES: usize = 250_000;
const MAX_LIST_BYTES: usize = 32 << 20;
const MAX_CREDENTIAL: usize = 4_096;

/// A POP3 session. Neither the stream nor credentials appear in debug output.
pub struct Pop3<S> {
    wire: Wire<S>,
    secrets: Secrets,
    authenticated: bool,
}

impl<S> std::fmt::Debug for Pop3<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pop3").field("authenticated", &self.authenticated).finish_non_exhaustive()
    }
}

impl<S: Read + Write> Pop3<S> {
    pub fn connect(stream: S) -> Result<Self, ProtoError> {
        let mut client = Self::resume(stream);
        client.status()?;
        Ok(client)
    }

    /// Continue after TLS was negotiated; a second greeting is not expected.
    pub fn resume(stream: S) -> Self {
        Self { wire: Wire::new(stream), secrets: Secrets::default(), authenticated: false }
    }

    pub fn get_mut(&mut self) -> &mut S {
        self.wire.get_mut()
    }

    pub fn into_inner(self) -> S {
        self.wire.into_inner()
    }

    /// A successful STLS must be followed by TLS, never by a clear-text sign-in.
    pub fn stls(mut self) -> Result<S, ProtoError> {
        if self.authenticated {
            return Err(invalid());
        }
        self.command("STLS")?;
        // Bytes read ahead would be an injected response crossing the TLS boundary.
        if self.wire.has_pending() {
            return Err(ProtoError::Protocol(said!("the POP3 server sent data after STLS before encryption")));
        }
        Ok(self.into_inner())
    }

    pub fn login(&mut self, user: &str, password: &str) -> Result<(), ProtoError> {
        let safe = |s: &str| !s.is_empty() && s.len() <= MAX_CREDENTIAL && s.bytes().all(|b| (0x20..=0x7e).contains(&b));
        if !safe(user) || user.contains(' ') || !safe(password) || self.authenticated {
            return Err(ProtoError::Auth(said!("the POP3 user name or password can't be sent")));
        }
        self.secrets.add(password);
        self.secrets.add(user);
        let result = self.command(&format!("USER {user}")).and_then(|()| self.command(&format!("PASS {password}")));
        match result {
            Err(ProtoError::Rejected(why)) => Err(ProtoError::Auth(why)),
            Err(error) => Err(error),
            Ok(()) => {
                self.authenticated = true;
                Ok(())
            }
        }
    }

    /// Stable ids are mandatory: session message numbers must never be used for deduplication.
    pub fn uidl(&mut self) -> Result<BTreeMap<u32, String>, ProtoError> {
        self.transaction("UIDL")?;
        let mut found = BTreeMap::new();
        self.listing(|number, value| {
            if value.is_empty() || value.len() > 70 || !value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
                return Err(invalid());
            }
            // RFC 1939 permits identical copies to share a UIDL; callers deduplicate by it.
            if found.insert(number, value.to_string()).is_some() {
                return Err(invalid());
            }
            Ok(())
        })?;
        Ok(found)
    }

    pub fn list(&mut self) -> Result<BTreeMap<u32, u64>, ProtoError> {
        self.transaction("LIST")?;
        let mut found = BTreeMap::new();
        self.listing(|number, value| {
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            let size = value.parse::<u64>().map_err(|_| invalid())?;
            if found.insert(number, size).is_some() {
                return Err(invalid());
            }
            Ok(())
        })?;
        Ok(found)
    }

    /// Retrieve a complete message, removing dot-stuffing, capped by actual bytes (not LIST).
    /// An error ends the session; a partial message is never returned.
    pub fn retr(&mut self, number: u32, max_bytes: usize) -> Result<Vec<u8>, ProtoError> {
        if number == 0 {
            return Err(invalid());
        }
        self.transaction(&format!("RETR {number}"))?;
        let cap = max_bytes.min(MAX_LITERAL);
        let mut bytes = Vec::new();
        loop {
            let line = self.wire.read_line()?;
            if line == b"." {
                return Ok(bytes);
            }
            let line = match line.strip_prefix(b".") {
                Some(rest) if rest.starts_with(b".") => rest,
                Some(_) => return Err(invalid()),
                None => &line,
            };
            if bytes.len().saturating_add(line.len()).saturating_add(2) > cap {
                return Err(ProtoError::Protocol(said!("the POP3 message is larger than the download limit")));
            }
            bytes.extend_from_slice(line);
            bytes.extend_from_slice(b"\r\n");
        }
    }

    pub fn quit(mut self) -> Result<(), ProtoError> {
        self.command("QUIT")
    }

    pub fn delete(&mut self, number: u32) -> Result<(), ProtoError> {
        if number == 0 {
            return Err(invalid());
        }
        self.transaction(&format!("DELE {number}"))
    }

    fn transaction(&mut self, command: &str) -> Result<(), ProtoError> {
        if !self.authenticated {
            return Err(ProtoError::Auth(said!("sign in to POP3 first")));
        }
        self.command(command)
    }

    fn command(&mut self, command: &str) -> Result<(), ProtoError> {
        self.wire.write(command.as_bytes())?;
        self.wire.write(b"\r\n")?;
        self.wire.flush()?;
        self.status()
    }

    fn status(&mut self) -> Result<(), ProtoError> {
        let bytes = self.wire.read_line()?;
        let line = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
        if line == "+OK" || line.starts_with("+OK ") {
            return Ok(());
        }
        if line == "-ERR" || line.starts_with("-ERR ") {
            return Err(ProtoError::Rejected(tidy(&self.secrets.hide(line)).into()));
        }
        Err(invalid())
    }

    fn listing(&mut self, mut take: impl FnMut(u32, &str) -> Result<(), ProtoError>) -> Result<(), ProtoError> {
        let mut bytes = 0usize;
        for _ in 0..=MAX_MESSAGES {
            let line = self.wire.read_line()?;
            if line == b"." {
                return Ok(());
            }
            bytes = bytes.saturating_add(line.len()).saturating_add(2);
            if bytes > MAX_LIST_BYTES {
                return Err(invalid());
            }
            let text = std::str::from_utf8(&line).map_err(|_| invalid())?;
            let mut fields = text.split_ascii_whitespace();
            let number = fields.next().ok_or_else(invalid)?;
            if !number.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            let number = number.parse::<u32>().ok().filter(|n| *n != 0).ok_or_else(invalid)?;
            let value = fields.next().ok_or_else(invalid)?;
            if fields.next().is_some() {
                return Err(invalid());
            }
            take(number, value)?;
        }
        Err(invalid())
    }
}

fn invalid() -> ProtoError {
    ProtoError::Protocol(said!("the POP3 server sent an invalid or oversized response"))
}
