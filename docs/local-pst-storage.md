# Working PST storage — local Windows preview

This local build uses `D:\Mailcraft\Data\mailbox.pst` as the default Windows mailbox.
The executable retains the owner's supplied MailCraft icon. This feature is not in the
upstream release or the earlier logo-only executable.

## What is stored

The file is a Unicode PST (version 23), with PST allocation maps, node/block indexes, folder
hierarchies, message properties, recipient tables and binary attachments. Plain and HTML
bodies and attachment payloads are stored in native PST properties. MailCraft account settings,
folder identifiers, categories, pending sync state, contacts, calendars and tasks are preserved
in application metadata inside the same PST. Passwords and access tokens are not added to it.

Native Outlook projections currently cover email folders and messages. Calendar, contact and
task objects are retained for MailCraft in application metadata, rather than projected into
Outlook calendar/contact/task folders in this first preview.

## First launch and conversion

On first normal launch, the program creates the data directory and a PST. If the previous
`%APPDATA%\MailCraft\mailbox.mailcraft` exists, it copies that mailbox's loaded content into the
new PST. The original file and its content directory are retained. If conversion fails, the
opening screen reports the failure and does not save an empty mailbox over the source.
An existing default PST is opened directly. No conversion is attempted over an existing PST.

`--sample` remains an unsaved sample. `--mailbox <path>` still selects a particular mailbox.
`MAILCRAFT_DATA_DIR` can override the default data directory, including for isolated tests.
Settings, logs and credentials keep their existing Windows locations; this change moves the
working mailbox, not every preference file.

## Windows installation, reinstall and upgrades

The Windows MSI uses the same `D:\Mailcraft\Data` default on a new computer and when installing
over an existing version. It records the directory in the machine's `MAILCRAFT_DATA_DIR`
environment setting, independently of `ui.json`. This setting remains after uninstall so a
reinstall still finds the same mailbox. The installer never packages, replaces or removes the
PST or the owner's account configuration. A new Windows process picks up an environment change;
this build also has the same directory built in for its first launch immediately after setup.

If `D:` is missing or the directory cannot be written, opening reports the problem rather than
silently selecting a new database under AppData. An administrator can explicitly select another
directory with the MSI property `MAILCRAFTDATADIR`, or the owner can open a particular file with
`--mailbox`. Account passwords remain in the Windows credential store; using the same path on a
new computer does not copy an existing mailbox or its credentials to that computer.

This MSI disables automatic upstream updates for every user by default, using MailCraft's
existing `DisableAutomaticUpdates` machine policy. Upstream binaries do not yet have this
build's working PST storage or its Windows default, so replacing the application with one can
show an empty mailbox even while the existing PST and its accounts remain intact. Install new
versions with a compatible MSI from this build. A deliberate `DISABLEAUTOMATICUPDATES=0` MSI
option permits upstream updating again; it is not appropriate while relying on this storage.

## Save, backup and recovery

New mailboxes and Save Mailbox As write a temporary PST, flush it and replace the destination
after success. Working-store metadata version 2 uses incremental autosave: changed objects get
new data blocks; only affected NBT/BBT branches are written. Unchanged message bodies, originals
and attachment streams retain their existing blocks when flags or metadata change. Stable NIDs
preserve message and folder identity when other objects are added, moved or deleted.
Manual Save also uses this path without hydrating the whole mailbox. Saving to a different
PST destination streams one message at a time from its source.

Header and allocation-map updates use a temporary `<mailbox>.pst.txn` undo journal. The journal
is flushed before infrastructure changes; data, maps, final header and the commit marker are
flushed in order. The next open rolls an interrupted transaction back, or keeps a transaction
whose durable commit marker is present. A damaged journal is reported and both files are kept.
Do not remove a journal while recovery is pending. It contains infrastructure before-images,
not a second message store, and is normally removed after a successful commit.

An exclusive file lock covers each transaction; content reads take a shared lock. A changed or
removed file is refused rather than overwritten by an older session. A PST from another program
must be imported, not edited as a MailCraft working store. Version 1 preview stores remain
readable and are converted to version 2 by a one-time snapshot save.

New stores explicitly declare an unprotected PST (`PidTagPstPassword`, `0x67FF`, zero), as
required by the tested Outlook 2016 installation. Older previews missing that property add it
on their next incremental save without copying unchanged mail payloads.
The native-schema upgrade also refreshes folder support tables and message-size/display
summaries using metadata and stream lengths, without reading unchanged attachment payloads.
Deleted objects retain Undo data as LTP history nodes, rather than orphaned live messages.

Save Mailbox As with a `.pst` name exports another self-contained PST. A `.mailcraft` name
still exports the existing MailCraft format. Close MailCraft before copying the active PST
for backup, and keep the original `.mailcraft` data until the migration has been checked.
Search indexes beside the PST can be rebuilt. During an import, temporary content/cache
directories can also be present; successfully saved PST snapshots contain their mail payloads.

## Rolling nine-month archive

This customized desktop build keeps the working mailbox at `D:\Mailcraft\Data\mailbox.pst`
and can bind it to a separate archive at `D:\Mailcraft\Archive\archive.pst`.
The archive starts closed. The archive icon below **Notes** in the left toolbar, or
**Open Archive** in File › Info, opens a separate read-only reader with the account/folder
tree, search, selectable text and attachments. When navigation is at the foot of the folder
pane, its archive icon sits beside the modules. The reader starts in a populated folder,
preferring the working account, and shows total message counts for every account and folder.
An empty folder says so; the copied folder tree can include folders with no archived mail.
**Close Archive** releases that session, its message layouts and its content cache.
The working mailbox remains available for regular sending, receiving and composing.

Age uses nine calendar months in the mailbox's time zone, with reception time for incoming
mail and sent time for Sent mail. The same conversation grouping as **Group Related Mail**
applies across folders: if any message or reply is within that period, the entire conversation,
including its older messages, stays in the working mailbox. Drafts, Outbox and incomplete
messages also keep their conversations here. Independent conversations with the same subject
remain independent when their message identities distinguish them.

For imported mail whose local reception timestamp was reset by an earlier transfer, the owner
can confirm original dates with `archive.originalDates`. Only those specific local/POP3
messages use their original sender date for age; the date must still match, reception metadata
stays intact, and recent replies still keep the whole conversation in working data. New mail
continues to use reception time. This confirmation is retained in the working PST.

The daily check runs after the window has been idle for fifteen seconds and catches up after
time away. Copy batches contain at most 64 messages or approximately 128 MiB of message content
(one larger supported message can be copied by itself). A long conversation can take several
copy batches; none of its working copies is removed until the whole conversation has been
reopened and verified, including every saved content part's SHA-256 and length.
A new reply or an edit during the copy is checked against the current mailbox before removal.
Interrupted work resumes without adding a second copy of the same message id.

Only local and POP3 accounts are eligible. Accounts, signatures, preferences, contacts,
calendars, tasks and POP3 UIDL/download receipts remain in the working PST. Saved sign-ins
remain in the operating system's credential store. Opening the archive does not fetch pictures
from the web, connect to mail servers or save read marks. Archives remain subject to the same
PST limits below. Removing messages does not itself shrink an existing PST; **Compact PST**
reclaims retained space after a transfer.
Archive searches run in the background after a brief typing pause; Enter starts them immediately.
The archive viewer builds a private `.words` file beside the PST in background batches. Treat
it as private mail. It can be rebuilt after removal with the viewer closed. Message fingerprints
invalidate changed entries. Phrase candidates and unindexed messages are checked against text.
While a search runs, the displayed count and matches are provisional. The PST stays read-only.

File → Info estimates reclaimable space in the open working PST. Compaction releases obsolete
history, moves high blocks into committed holes, then truncates only after the journal commit
is durable. Fragmentation and space for index pages can reduce the actual saving. The desktop
caps maintenance workspace at 256 MiB, including the journal, temporary extension and retained
Undo parts; a larger Undo history asks for the mailbox to be reopened first. The desktop
checks after two minutes without input and attempts automatic compaction when the estimate
exceeds 20% of the file, at most once a day per run. Keep a `.txn` beside its PST if interrupted.

## Preview limits

- Working PST files are limited to **32 GiB (34,359,738,368 bytes)**, **100,000 messages**, and **40,000 folders**.
  The size limit includes all PST allocation maps and indexes; the final usable size is rounded
  down to a complete allocation region.
- A body, application metadata value, original MIME payload or attachment is at most **64 MiB**.
- Opening version 2 reads application metadata and message summaries, leaving bodies and
  attachments in the PST until requested. Content uses the existing **64 MiB bounded cache**
  and session eviction. Native block CRCs and the stored part's SHA-256/length are checked when
  a deferred part is read. A message being hydrated is limited to **256 MiB**.
- Autosave does not compact the file. Old message roots are retained inside the PST so lazy
  content held by Undo remains readable. Save Mailbox As to a new PST writes live objects only
  and removes this retained history from the new file. Old infrastructure and unreferenced
  non-message blocks are freed for later transactions. Large affected folder tables and the
  application-state manifest may still be rebuilt; this is not constant-time saving for every
  possible edit. Changes to recipients or attachment structure can hydrate and rebuild that
  message, while other messages remain on disk. Keep space for a complete replacement when
  exporting or converting version 1.
- The 32 GiB boundary checks validate allocation/address arithmetic, including incremental
  changes near the ceiling. They do not constitute a full 32 GiB payload or production load test.
- Do not edit the working PST in two programs. Changes made by another program while MailCraft
  has it open are refused at save time. External additions/removals must be imported as a copy.
- Standard PST readers can inspect the native mail projection. Passing MailCraft's own tests
  or an independent reader does not establish acceptance by Microsoft Outlook; a separate
  Outlook open/scan test is still required before this can be called production-ready.
- The earlier executable does not understand working PST metadata. Keep the preview build
  with its data and do not replace it with an upstream binary when continuing to use that data.

See the verification report delivered beside the preview executable for checks actually run.
File-I/O measurements count bytes transferred by file reads/writes, including borrowed NDB
readers and hydration, with journal traffic counted separately. They do not measure physical
disk sectors or bypass the operating system's cache.

Outlook acceptance uses disposable copies of synthetic fixtures only. It compares subjects,
senders, recipients, read marks and attachment SHA-256 values; text-only messages use exact
newline-normalized bodies. For HTML messages it compares the complete normalized HTML text,
because Outlook can regenerate its plain-text `Body` from HTML. The report distinguishes
opening and reading from editing, saving and reopening, and records the executable's hash.
Structural acceptance additionally scans fresh snapshot and incremental fixtures with the
installed ScanPST tool. A pass requires no errors or only minor inconsistencies, without
repairing the acceptance copies. Diagnostic repairs, when needed, use separate disposable
copies and do not count as acceptance evidence.

## Format references

Implemented from Microsoft Open Specifications [MS-PST], especially sections 2.2.2 (NDB),
2.2.2.7.7.3.1 (reference counts), 2.3 (LTP), and 2.6.1 (NDB updates). The temporary application
journal and MailCraft named-property metadata are MailCraft mechanisms; they are not claims
about Outlook's private recovery implementation.

## Revision history

| Date | Change | Summary |
|---|---|---|
