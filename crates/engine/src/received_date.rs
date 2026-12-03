// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! A received message without a usable sender date uses its reception time, not the epoch.

use mailcraft_model::Message;

/// Keep valid sender dates. A missing/unreadable Date uses an already known reception time,
/// or the time the host actually took the downloaded message in. The original bytes stay as-is.
pub(crate) fn fill(message: &mut Message, received: i64) -> bool {
    if message.date != 0 {
        return false;
    }
    let received = if message.received != 0 { message.received } else { received };
    if received == 0 {
        return false;
    }
    message.date = received;
    message.received = received;
    true
}

/// Recover older saved messages only from recorded reception evidence. Opening a mailbox is
/// not receiving mail: never give old messages today's date just because they were reopened.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn recover(path: &std::path::Path, mailbox: &mut mailcraft_model::Mailbox) -> usize {
    let mut recovered = 0usize;
    for message in mailbox.messages.values_mut() {
        if message.date != 0 || message.draft {
            continue;
        }
        let received = if message.received != 0 { Some(message.received) } else { trace_date(path, message) };
        if let Some(received) = received
            && fill(std::sync::Arc::make_mut(message), received)
        {
            recovered = recovered.saturating_add(1);
        }
    }
    recovered
}

#[cfg(not(target_arch = "wasm32"))]
fn trace_date(path: &std::path::Path, message: &Message) -> Option<i64> {
    let headers = if let Some(reference) = message.header_block.kept.filter(|_| message.header_block.data.is_empty()) {
        if reference.len > mailcraft_model::headers::MAX_HEADER_BLOCK as u64 {
            return None;
        }
        let bytes = crate::store::fetch(path, &reference).ok()?;
        let block = mailcraft_model::HeaderBlock::read(&bytes)?;
        mailcraft_model::headers::merge(&message.headers, &block.lines())
    } else {
        message.all_headers()
    };
    // Received hops are newest first; an unreadable hop does not hide the next usable one.
    headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("Received")).find_map(|(_, value)| {
        let (_, date) = value.rsplit_once(';')?;
        mailcraft_time::parse_rfc5322(date.trim()).map(|(stamp, _)| stamp).filter(|stamp| *stamp != 0)
    })
}
