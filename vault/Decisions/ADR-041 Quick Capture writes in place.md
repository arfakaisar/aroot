---
tags: [adr]
status: accepted
date: 2026-12-21
---
# ADR-041 Quick Capture writes in place

## Context
Quick Capture read the whole note, added a line and wrote the whole note back, on the UI thread. An editor or a sync
program that saved in between lost its change, a note that was not UTF-8 came back in another encoding, a crash in the
middle left half a note, and a slow drive held up the Dock. A failed save showed nothing, with the text gone. Its window was
plain GDI and looked like no other surface.

## Decision
- **Only the new lines are written** (`features/capture/note.rs`). The note is opened so that others may read it but not
  write, move or delete it; the item goes to its end (under the last list item, before an empty `- [ ]` kept as a place to
  write). Bytes before that point are never touched. It is read back; if anything is wrong the old tail is put back.
  No temporary file and no rename: they would drop links, permissions and attributes, and a synced folder would see them.
- **Encoding and line ends are the note's own** (UTF-8 with or without a mark, UTF-16, the old code page). Characters that
  the old code page lacks are refused, never replaced by `?`.
- **On a worker, one after the other.** A note in use is tried again for just under a second. A failure brings the text back
  into the field, before whatever was typed since, with the reason under it.
- **More lines** stay one task: the first is `- [ ] ...`, the others follow indented by two spaces. One line gives the
  same bytes as before.
- **The window is Spotlight's sibling** (`ui/capture`): the same dark field, glass and hidden EDIT, with the check mark as
  the confirmation. It closes by itself only while nothing new has been typed.
- **The shortcut is given back while a game is in front**, also beside a game that leaves the menu bar up
  ([[ADR-026 Menu bar and Dock beside a game]]).

## Consequences
- No new hook, idle timer or process access.
- An editor that keeps the note locked for longer than a second makes the save fail, visibly.
- A power cut in the middle of the write can leave a cut-off last item; everything before it is safe.

Related: [[Configuration]], [[HIG Panels and Controls]]
