# Local Archive · Zstd 6 (Windows)

The Mail folder pane opens this computer's compressed archive when `%APPDATA%\MailCraft\archive-zstd.path` contains the absolute path to its SQLite file (UTF-8 without BOM). It is shared between working mailboxes under that Windows profile. The address, subject and date index is plaintext. Compression does not encrypt mail. Close MailCraft before backing up the archive and keep a separate copy of the sources.

Filter by folder or search the sender and subject. Click a row to open one message, save its attachments, save an EML or file a copy in the working mailbox. **Copy selected mail from mailbox** exports the focused message as EML to the MailCraft group, retaining the original. Identical exported bytes are only copied once. The ordinary Archive action, rolling PST archive and server sync retain their existing behaviour. This is a local snapshot; future changes to Thunderbird do not sync.

## Import and recovery

Close Thunderbird first. Each source must be a nonempty Thunderbird mbox (envelopes followed by `X-Mozilla-Status:`), with a distinct file name. Pass paths explicitly; omit `.msf` files. The importer supports records up to 64 MiB. An interrupted import leaves a `.partial` file. Keep it separate from verified archives. Re-run with a fresh name. Example:

```powershell
mailcraft-archive.exe D:\Backup\Archive.sqlite D:\Source\INBOX D:\Source\Follow
mailcraft-archive.exe --restore D:\Backup\Archive.sqlite INBOX D:\Restore\inbox.mbox
```

The destination directory must already exist and support hard links. No existing destination is replaced. Each record is a complete original mbox slice compressed with Zstandard level 6. Before publishing, the importer reopens the database, checks SQLite, verifies each record's SHA-256 and compares all the reconstructed folder streams to the original streams. `--restore` reassembles an original folder in insertion order, checking each record. The EML viewer strips the mbox envelope and decodes mboxrd quoting; restore preserves those bytes. Save individual MailCraft additions from the viewer as EML.
