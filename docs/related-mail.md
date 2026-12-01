# Group related mail in the Inbox

The **Group related mail** checkbox above the message list turns conversation grouping on or off.
It is available directly in the Inbox, including a combined Inbox, and in the other mail folders.
The choice is remembered in this computer's application settings. The same setting remains
available as **View > Show as Conversations** and in the arrangement menu beside **By Date**.

With grouping on, a conversation occupies one row with a message count. Click its arrow, or select
the row and press Right, to show the messages below it. Click the arrow again or press Left to
close it. Replies in Sent Items and other ordinary folders can appear under an open conversation,
labelled with their folder. A search or filter limits which messages it lists.

Messages are related when they belong to the same account and normalized subject and their
reply headers or the server's conversation id link them. Two unrelated messages with a matching
subject and distinct message ids stay separate. Older messages with no usable identity may fall
back to their subject until more information is available. There is no manual merge of unrelated
conversations.

Grouping changes only the view: it does not merge message files, move mail, change attachments,
or send anything to a server. Opening an individual message still marks it read as usual.
Turning grouping off shows separate rows again. Acting on a conversation row can affect several
messages in the current folder; Delete asks first unless that account's confirmation was disabled.
An individual message selected below an open conversation is acted on individually.

POP3 messages use the same reply headers. Their UIDL download history is independent of the view,
and a PST save and reopen preserves the message links. Mail without reply headers cannot always
be recognized as related.

## Revision history

| Date | Change | What changed |
|---|---|---|
| 2026-12-01 | minor | INBOX-GROUPS: document the visible grouping switch and existing conversation behavior |
