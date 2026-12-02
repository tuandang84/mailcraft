# Local mail productivity tools

These tools are part of this customized build. Search Folders, Action Shortcuts, Mail Templates
and Contact Groups are saved inside the mailbox, including a working PST. They stay on this
computer; opening the PST in another mail program does not expose MailCraft's private metadata
as Outlook Search Folders, Quick Steps, OFT templates or distribution lists.

MCP agents may read and use existing tools, but changing their saved configuration and
compacting a PST remain owner-only commands until an owner-visible approval binding exists.

## Search Folders

Use **Folder → Search Folders**, or **Manage Search Folders…** in the folder pane. Give the
search a name and query (`is:unread`, `is:flagged`, `has:attachment`, or the usual search syntax),
choose the source folder and scope, then Save and Open Search. Saved searches appear in the
folder pane and show matching local mail as it changes. Removing one removes only the query.
There are at most 100 saved searches. A deleted source folder must be replaced in its scope.

## Action Shortcuts

**Home → Action Shortcuts** combines read/unread, flag/clear flag, an existing category and
Move or Archive. Save a named shortcut, select mail and run it from this window. The whole
operation is one Undo step. Move stays within one account and cannot target Outbox. Invalid
destinations or missing categories reject the whole action. There are at most 100 shortcuts;
custom keyboard assignments and automatic sending/forwarding are not implemented.

## Mail Templates

Compose a message, then **Message → Save as Template**; name it and save. Later, open
**Home → Mail Templates**, select it and choose **New from Template**. The result is an editable
new message with its recipients, subject, formatting and files. Existing composers stay open;
no message is sent automatically and old delivery schedules/thread identifiers are excluded.
There are at most 100 templates, 20 MiB of files and 4 MiB of body text per template, and 64 MiB
combined. Templates are whole messages, not an OFT importer or a Quick Parts text-block library.

## Contact Groups

Use **People → Contact Groups**, or **Message → Contact Groups** while composing. Enter a name
and member addresses separated by semicolons, then Save. **New Email to Group** opens a message;
**Insert in Current Message** appends missing members to the chosen To/Cc/Bcc line. Members are
explicit addresses before sending. Choose Bcc when members should not see each other's address.
There are at most 100 groups and 200 distinct valid addresses in a group. Server groups and
organisation distribution lists are not synchronized.

## Printing and PDF

Select mail and choose **File → Print**, the message's context menu, or **Ctrl+P**.
Choose A4 or Letter, then **Save Mail as PDF** or **Print / PDF Preview**. Desktop preview opens
the system PDF viewer; choose Print there to select the printer. The browser downloads the PDF.
The PDF includes visible body text, sender, date, To/Cc and file names. It omits Bcc, hidden text,
pictures and attachment contents; it never downloads Internet images. The embedded OFL Inter
font supports Vietnamese and selectable text. Other scripts can need fonts/shaping not supplied
here; the command reports missing glyphs. This is a text printout, not an HTML layout replica.
At most 100 messages, 8 MiB of total text and 1,000 pages can be printed in one job; each message
starts on a new page. Calendar/contact printing is not implemented.

## Compact PST Database

Open a working PST, then choose **File → Info → Compact PST Database**. A worker rewrites the
current live messages, verifies the rewritten projection and atomically replaces the old PST.
Deferred content needed by this session's Undo is preserved. Deleted Items remain live until
explicitly emptied. A save/import in progress or an externally changed PST prevents compaction.
Saving, opening another mailbox and closing the app wait while compaction is active; other mail
edits can continue and are saved afterwards. Keep normal backups: compaction is not backup or
AutoArchive.

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-02 | minor | Local saved searches, shortcuts, reusable messages, recipient groups, text PDF and PST maintenance |
