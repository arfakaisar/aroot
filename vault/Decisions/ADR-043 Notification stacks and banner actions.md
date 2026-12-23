---
tags: [adr]
status: accepted
date: 2026-12-21
---
# ADR-043 Notification stacks and banner actions

## Context
The Notification Center kept three notifications per app and said "2 more" as plain text; a long list was cut off at the
display's edge. What was left out could not be read, opened or cleared on its own. Banners could be opened, swiped or
closed and nothing else. macOS stacks an app's notifications, fans the stack out on a click and offers actions on a banner.

## Decision
- **Every notification can be reached.** A group has all its notifications (at most 64 are kept in all). An app with more
  than one is a stack: the newest card, "4 more from Backup", the edges of two cards behind it. A click fans it out under a
  header with *Show Less* and a clear button; the list scrolls (`panel/scroll.rs`, `List::Notes`, measured in pixels) and
  fades at an end it goes on past. Stacks are closed again each time the panel opens.
- **Movement** (`panel/notifications/motion.rs`): a layout only says where each card belongs; every card has springs for its
  place and opacity and goes there from where it is. Fanning out, closing, clearing and a new arrival are the same rule.
  Reduce Motion: everything is in place at once, only the fades stay. Frames run only while something moves.
- **Cards are glass, so they never overlap**: what a card covers of the next one is clipped off, not drawn below it.
- **Element ids are slots**, not row numbers: a notification keeps its id while the list changes, and a freed slot is used
  again last. A click can't land on what moved under the pointer between press and release.
- **Actions on a banner**: *Open*, *Mute 1 Hour*, *Dismiss*, in a row that opens after the pointer has rested on it for
  140 ms (one-shot timer). *Open* only where there is something to open. The same actions are on a card (right-click, the
  menu key), because a banner never takes the focus.
- **No reply and no buttons of the app itself.** Windows' listener gives the texts of a toast and no way to press its
  buttons ([[Notification Takeover]]). A field that can't send would be a fake.
- **Mute** is Aroot's own: no banner for an hour, the notifications are still listed. Windows' settings are not touched.
  Kept in `notify-muted.txt` with its end time, so a restart doesn't end it; compared when a notification comes in, no
  timer. The Notification Center lists muted apps with *Unmute*.
- **The open Notification Center replaces the banners**: those on screen leave, new ones go straight into the list.

## Consequences
- No new hook, process access or repeating timer. The minute tick of the clock refreshes an open list ("5m ago").
- The list is laid out on every frame of a move; texts are laid out once per notification and kept while the panel is open.
- With Explorer's own banners on (companion mode) mute only covers what Aroot shows.

Related: [[Notification Takeover]], [[ADR-023 One Aroot over a hidden Explorer]], [[Design Guidelines]]
