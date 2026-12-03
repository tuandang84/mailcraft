# POP3 accounts

POP3 receives mail into a local Inbox. SMTP sends it. Unlike IMAP, this implementation does not
keep server folders, read marks, flags, moves or local deletions in step. Server copies expire
fourteen full days after a complete local download, and only after the mailbox and download
receipts have been saved successfully. The server's own retention policy still applies.

## Set up an account

1. Open Add Account, enter the address, and choose manual setup under Advanced options.
2. Choose **Other (IMAP / POP3)**, then **POP3** in Server settings.
3. Enter the incoming host and user name. Use TLS on port **995**, or STARTTLS on port **110**
   (the POP3 command is `STLS`). Custom ports work too. Encryption is required except for
   loopback test servers; a refused STLS is an error, never a password sent in clear text.
4. Enter the outgoing SMTP server with the provider's TLS/STARTTLS settings and a password or
   app password. The existing SMTP implementation sends mail and keeps the sent copy locally.

This version supports `USER`/`PASS`, with printable ASCII credentials, not POP3 OAuth or SASL.
Do not try a provider's OAuth token as a POP3 password. Microsoft accounts should continue to
use their Microsoft sign-in and Graph setup.

An existing account cannot be converted between POP3 and IMAP in place. Add a separate account
instead; their download history and server identifiers are not interchangeable.

The engine/CLI account commands accept `kind: "pop3"` (also `"pop"`) with incoming and optional
outgoing server settings. Passwords remain host-held secrets, never mailbox fields or command
parameters. The existing `sync.request` / `sync.apply` flow carries the POP3 work.

## Duplicate prevention and persistence

The server must support **UIDL**. A session's message numbers are never treated as stable ids.
MailCraft remembers a UIDL only after a whole message has entered the mailbox. A truncated
download is not recorded; earlier complete messages in the same run remain usable. Identical
copies that share one UIDL are downloaded once.
The complete retrieved source is retained alongside its display projection, including parts
or headers beyond the display parser's limits, before its server copy can become eligible.

When a downloaded message has no usable `Date` header, its displayed date and received time use
the time MailCraft receives it, so it appears with other newly received mail rather than in 1970.
Valid sender dates and the complete original source remain unchanged. Older saved messages with
no date are recovered from an existing received time or the first readable `Received` timestamp;
opening a mailbox never assigns today's date to old mail without reception evidence. This does
not clear UIDL history or download messages again.

History belongs to the account, not the local folder or message. Moving or permanently deleting
a local copy, Undo, saving and reopening do not make its server copy new again. The state is
stored with account metadata in `.mailcraft` and working `.pst` mailboxes. Changing the incoming
host, effective port or user name starts a new history; results still arriving from the former
source are refused. Existing downloaded messages are retained, so changing servers can produce
copies of messages present at both sources.

## Limits and tested scope

The retention clock uses local download time, never the sender's Date header. Existing UIDL
histories without timestamps start their fourteen-day clock on the first successful receive
after this upgrade. Expired copies are deleted during a later successful Send/Receive, not by
a timer while the app is closed. Each run resolves current server message numbers from UIDL,
marks at most 1,000 expired copies with `DELE`, and commits them with `QUIT`. Cancelling or a
failed receive/delete closes without QUIT; a failed QUIT is reported and checked next time.
An unsaved mailbox, failed save or changed incoming identity prevents expiry deletion. Deleting
a local message does not immediately delete the server copy or reset its retention clock.

- UIDL and LIST must agree on message numbers. Unsupported UIDL or a malformed/inconsistent
  listing stops retrieval instead of risking repeats or downloading the wrong message.
- A listing has at most 250,000 messages; history has at most 1,000,000 ids. A full history stops
  downloading rather than forgetting old ids. The working PST's own lower message/file limits
  still apply ([PST preview](local-pst-storage.md)).
- Existing send/receive byte, message and batching limits apply. The default per-message
  download ceiling is 50 MiB (52,428,800 bytes); actual retrieved bytes are bounded independently of LIST's size.
  Oversized mail stays on the server and is not marked downloaded.
- Messages to download per folder limits the number of unseen POP3 messages per run. Further
  runs can download more. Newest session message numbers are attempted first.
- The fourteen-day policy is fixed in this customized build. No configurable per-account
  retention period, remote folder management, OAuth, APOP, SASL or `TOP` preview mode yet.
- Protocol/property tests and synthetic loopback tests cover TLS/STLS, interrupted retrieval,
  cancellation, UIDL deduplication, hostile responses and persistence. No real mailbox or provider
  account was used. These tests are not a claim of Outlook or provider acceptance.

## References

Written from RFC 1939 (POP3) and RFC 2595 (STLS), using MailCraft's existing TLS and MIME layers.

## Revision history

| Date | Change | Summary |
|---|---|---|
