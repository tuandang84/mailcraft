# Local Archive · Zstd 6 (Windows)

The Mail folder pane opens this computer's compressed archive when `%APPDATA%\MailCraft\archive-zstd.path` contains the absolute path to its SQLite file (UTF-8 without BOM). It is shared between working mailboxes under that Windows profile. The address, subject and date index is plaintext. Compression does not encrypt mail. Close MailCraft before backing up the archive and keep a separate copy of the sources.

Filter by folder or search the sender and subject. Click a row to open one message, save its attachments, save an EML or file a copy in the working mailbox. **Copy selected mail from mailbox** exports the focused message as EML to the MailCraft group, retaining the original. Identical exported bytes are only copied once. The ordinary Archive action, rolling PST archive and server sync retain their existing behaviour. This is a local snapshot; future changes to Thunderbird do not sync.

## Rolling archive for working PST mail

Choose **Archive · Zstd 6** in Mail to load the catalogue. When both archives are present, **MailCraft** shows older mail from the current PST and **Thunderbird** shows the separate imported archive. Opening a message decompresses that record. Closing the archive releases its catalogue. Back up the working PST and both SQLite files together with MailCraft closed. Keep the original paths when restoring them.

`archive.configure` accepts a new absolute `.sqlite` path, `keepMonths` (default 12 for SQLite), and `enabled`. MailCraft checks once a day while running and idle. **File › Info › Archive Older Mail Now** starts a check manually. MailCraft groups messages across folders using its conversation index. It keeps a whole conversation if any member has a recent message date, is a draft, is waiting to send, or is incomplete. The received time supplies a missing incoming date. Mail without a usable date stays in the PST. A reply that lacks linking headers can appear as a separate conversation.

The worker processes local and POP3 mail. It leaves POP3 download history and account settings in the PST. Each version 2 SQLite record holds a complete MailCraft message including its attachments, compressed using Zstandard level 6. The worker reopens the archive and checks the decoded record against the original metadata and part hashes before removing a matching working copy. The working PST may reuse released space internally. Use Compact PST to shrink it further. The Thunderbird `--restore` tool applies only to imported mbox folders.

## Windows desktop shortcut

Create a Windows shortcut to `mailcraft.exe` with `--archive-only` followed by one or two quoted absolute paths to SQLite archives. For example, set **Target** to:

```text
"C:\Apps\MailCraft\mailcraft.exe" --archive-only "C:\Mail\MailCraft.sqlite" "C:\Mail\Archive.sqlite"
```

Use your own installation and archive paths. This opens a separate read-only window without loading the working PST. Press Ctrl+F to search subjects and senders across both catalogues, or select a source and folder. Open a result to read it or save attachments.

## Import and recovery

Close Thunderbird first. Each source must be a nonempty Thunderbird mbox (envelopes followed by `X-Mozilla-Status:`), with a distinct file name. Pass paths explicitly; omit `.msf` files. The importer supports records up to 64 MiB. An interrupted import leaves a `.partial` file. Keep it separate from verified archives. Re-run with a fresh name. Example:

```powershell
mailcraft-archive.exe D:\Backup\Archive.sqlite D:\Source\INBOX D:\Source\Follow
mailcraft-archive.exe --restore D:\Backup\Archive.sqlite INBOX D:\Restore\inbox.mbox
```

The destination directory must already exist and support hard links. No existing destination is replaced. Each record is a complete original mbox slice compressed with Zstandard level 6. Before publishing, the importer reopens the database, checks SQLite, verifies each record's SHA-256 and compares all the reconstructed folder streams to the original streams. `--restore` reassembles an original folder in insertion order, checking each record. The EML viewer strips the mbox envelope and decodes mboxrd quoting; restore preserves those bytes. Save individual MailCraft additions from the viewer as EML.
