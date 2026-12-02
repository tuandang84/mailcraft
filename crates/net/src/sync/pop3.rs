// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! POP3 downloads use UIDL history, not IMAP sequence numbers or remote folder operations.

use mailcraft_model::pop::{MAX_SEEN, Pop3Message, Pop3Result, Pop3Source};
use mailcraft_proto::pop3::Pop3;

use super::*;

pub(crate) fn open<'a>(account: &Account, secret: &str, patience: &Patience, cancel: Option<&'a AtomicBool>) -> Result<Pop3<Stream<'a>>, NetError> {
    // OAuth is deliberately not offered for POP3; never send a token to a manually typed host.
    if account.oauth.is_some() {
        return Err(NetError::Config(said!("POP3 currently requires a password or app password, not OAuth")));
    }
    if secret.is_empty() {
        return Err(NetError::Config(said!("enter a password to sign in")));
    }
    let server = account.incoming.as_ref().ok_or_else(|| NetError::Config(said!("the account has no incoming server")))?;
    let (mut stream, host) = transport::open(server, Service::Pop3, patience)?;
    stream.watch(cancel);
    let mut pop = Pop3::connect(stream)?;
    if server.security == Security::StartTls {
        let plain = pop.stls()?;
        pop = Pop3::resume(transport::upgrade(plain, &host)?);
    }
    pop.login(account.login(), secret)?;
    Ok(pop)
}

pub(super) fn receive(run: &mut Run<'_>) {
    if run.request.push_only || run.cancelled() {
        return;
    }
    let request = run.request;
    let account = &request.account;
    let Some(source) = Pop3Source::of(account) else {
        run.out.problem(said!("the POP3 account has no incoming server"));
        return;
    };
    let seen = account.pop3.as_ref().filter(|state| state.source == source).map(|state| &state.seen);
    let known = seen.map_or(0, |seen| seen.len());
    if known >= MAX_SEEN {
        run.out.problem(said!("the POP3 download history is full; no old ids were forgotten and no mail was removed"));
        return;
    }
    run.hand_over(SyncStep::new(SyncStage::Connecting, "Inbox", 0, 1));
    let mut pop = match open(account, run.request.secret(), &run.limits.patience, Some(run.cancel)) {
        Ok(pop) => pop,
        Err(error) => {
            run.failed(said!("Couldn't receive POP3 mail"), &error);
            return;
        }
    };
    let result = download(run, &mut pop, &source, seen, known);
    if let Err(error) = &result {
        run.failed(said!("Couldn't receive POP3 mail"), error);
    }
    // Never try another command on a partially read response. Complete pieces remain usable.
    if result.is_ok() && !run.cancelled() {
        pop.get_mut().leave();
        if let Err(error) = pop.quit() {
            run.failed(said!("Couldn't finish POP3 receive; server deletions will be checked on the next run"), &NetError::from(error));
        }
    }
}

fn download(
    run: &mut Run<'_>,
    pop: &mut Pop3<Stream<'_>>,
    source: &Pop3Source,
    seen: Option<&BTreeSet<String>>,
    known: usize,
) -> Result<(), NetError> {
    let ids = pop.uidl()?;
    let sizes = pop.list()?;
    if ids.len() != sizes.len() || !ids.keys().eq(sizes.keys()) {
        return Err(NetError::Config(said!("the POP3 server's UIDL and LIST responses disagree; no messages were downloaded")));
    }
    let mut unique = HashSet::new();
    let wanted: Vec<_> = ids.iter().rev().filter(|(_, uidl)| seen.is_none_or(|seen| !seen.contains(*uidl)) && unique.insert(uidl.as_str())).collect();
    run.out.pop3 = Some(Pop3Result { source: source.clone(), new: Vec::new() });
    let mut count = 0usize;
    let mut bytes = 0usize;
    let mut batch_bytes = 0usize;
    let mut too_large = 0usize;
    let limit = if run.request.max_per_folder == 0 { usize::MAX } else { run.request.max_per_folder as usize };
    let limit = limit.min(run.limits.messages).min(MAX_SEEN.saturating_sub(known));
    for (number, uidl) in &wanted {
        if run.cancelled() || count >= limit || bytes >= run.limits.bytes {
            break;
        }
        let size = sizes.get(number).copied().unwrap_or(u64::MAX);
        if size > run.limits.largest {
            too_large = too_large.saturating_add(1);
            continue;
        }
        let remaining = run.limits.bytes.saturating_sub(bytes);
        if size > remaining as u64 {
            break;
        }
        let max = usize::try_from(run.limits.largest).unwrap_or(usize::MAX).min(remaining);
        let raw = pop.retr(**number, max)?;
        let raw_len = raw.len();
        let mut message = mailcraft_mime_model::parse_fetched(&raw);
        if message.unfetched || message.incomplete || message.not_downloaded > 0 {
            return Err(NetError::Config(said!("POP3 could not keep a complete message; no server deletions were committed")));
        }
        // MIME display parsing has deliberate part/header caps. Keep the entire completed
        // retrieval too, so expiry never leaves only a lossy parsed projection on disk.
        message.original = Some(mailcraft_model::Original { data: std::sync::Arc::new(raw), kept: None });
        message.received = message.date;
        let received = run.out.pop3.get_or_insert_with(|| Pop3Result { source: source.clone(), new: Vec::new() });
        received.new.push(Pop3Message { uidl: (*uidl).clone(), message });
        count = count.saturating_add(1);
        bytes = bytes.saturating_add(raw_len);
        batch_bytes = batch_bytes.saturating_add(raw_len);
        if received.new.len() >= run.limits.batch_messages
            || batch_bytes >= run.limits.batch_bytes
            || run.handed_over.elapsed() >= run.limits.batch_wait
        {
            run.hand_over(SyncStep::new(SyncStage::Reading, "Inbox", count, wanted.len()));
            batch_bytes = 0;
        }
    }
    if too_large != 0 {
        run.out.problem(said!("POP3 left {n} oversized messages on the server; they were not marked as downloaded", n = too_large));
    }
    // Only previously saved receipts may expire; this run's new mail cannot be deleted.
    // Resolve numbers from this session's UIDLs, never from saved sequence numbers. If any
    // command fails, receive drops the connection without QUIT, rolling back all marks.
    if !run.cancelled() {
        let mut marked = 0usize;
        for (number, uidl) in &ids {
            if run.cancelled() || marked >= mailcraft_model::pop::MAX_DELETIONS {
                break;
            }
            if run.request.pop3_delete.contains(uidl) && seen.is_some_and(|known| known.contains(uidl)) {
                pop.delete(*number)?;
                marked = marked.saturating_add(1);
            }
        }
    }
    Ok(())
}
