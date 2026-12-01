// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! POP3 mailbox identity and persistent UIDL history, plus server-name hints for setup.
//!
//! Pure: nothing is looked up or sent. A host name typed by the owner is hostile text, so it
//! is only compared, never sliced at a byte offset.

use crate::{Account, AccountKind, Message, Security};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Stop rather than forgetting old ids and downloading deleted mail again.
pub const MAX_SEEN: usize = 1_000_000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Pop3Source {
    pub host: String,
    pub port: u16,
    pub username: String,
}

impl Pop3Source {
    pub fn of(account: &Account) -> Option<Self> {
        if account.kind != AccountKind::Pop3 {
            return None;
        }
        let server = account.incoming.as_ref()?;
        Some(Self {
            host: server.host.trim().to_ascii_lowercase(),
            port: if server.port != 0 {
                server.port
            } else if server.security == Security::Tls {
                995
            } else {
                110
            },
            username: account.login().to_string(),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Pop3State {
    pub source: Pop3Source,
    pub seen: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Pop3Message {
    pub uidl: String,
    pub message: Message,
}

/// Each piece carries its source, so an old run cannot affect newly edited server settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Pop3Result {
    pub source: Pop3Source,
    pub new: Vec<Pop3Message>,
}

pub fn valid_uidl(value: &str) -> bool {
    !value.is_empty() && value.len() <= 70 && value.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

/// The usual POP3 ports: 110 (STARTTLS or none) and 995 (TLS from the first byte).
const PORTS: [u16; 2] = [110, 995];

/// Longest host name looked at (RFC 1035 allows 253); anything longer is not taken for POP.
const MAX_HOST: usize = 253;

/// Whether an incoming server looks like POP: port 110 or 995, or a host whose first label is
/// `pop`, `pop3` or `pop3s` (any case). `port` 0 means "the usual one" and says nothing.
pub fn looks_like_pop(host: &str, port: u16) -> bool {
    if PORTS.contains(&port) {
        return true;
    }
    let host = host.trim();
    if host.len() > MAX_HOST {
        return false;
    }
    let first = host.split('.').next().unwrap_or("");
    ["pop", "pop3", "pop3s"].iter().any(|label| first.eq_ignore_ascii_case(label))
}
