---
tags: [adr]
status: accepted
date: 2026-12-21
---
# ADR-047 App buttons in window previews

## Context
Players and call apps put buttons under their taskbar thumbnail (previous, play, next; mute) with
`ITaskbarList3::ThumbBarAddButtons`. With the taskbar hidden nobody sees them. The calls already pass through
`src/system/taskband.rs` ([[ADR-027 Badges and progress on Dock icons]]); only their content was not read, because its
layout is not documented.

Measured on a private, never shown desktop with the real `ITaskbarList3` of Windows 11:
- Add (`WM_USER + 76`) and update (`+ 77`): a count, then 540 bytes per button: mask, id, image index, icon handle (32
  bit each), the tooltip (260 UTF-16 units), flags. What follows in the memory page is rubbish.
- Images (`+ 78`): a size, then exactly what `ImageList_Write` writes (28 byte header, a bitmap with four images a row).
- The icon handles are copies that live only during the call.

## Decision
The Dock's window previews show these buttons in a row under the window's image, only for windows that have some.
Part of `dock_badges` (default **off**), as it is the same connection.
- `src/system/taskband/thumbbar.rs` turns the blocks into plain data, all of it bounds-checked. **It fails closed**: another
  count, size, mask bit, flag, a cut-off tooltip or an id that doesn't fit the click, and that window has no buttons here.
- Icons are copied into pixels before the call returns. White, grey and black symbols are drawn in the card's text
  colour (most are white, made for the dark taskbar); coloured ones (a red "leave") keep theirs.
- A click posts what the taskbar posts, the documented `WM_COMMAND` with `THBN_CLICKED`. A preview stays open unless the
  app asks otherwise (`THBF_DISMISSONCLICK`). Under the pointer the title line says what the button does.
- A test makes the real calls on a private desktop and reads them back: when Windows changes the layout, the test
  fails and the app shows no buttons.

## Safety ([[Game and Anti-cheat Safety]])
- Nothing is posted to a game, a protected program, or while a game runs on any display: those previews have no buttons,
  and it is checked again on the click.
- No process is opened. The app sends to us, as for badges.

## Limits
- An app that set its buttons before Aroot listened shows them after it makes them again (many do on `TaskbarCreated`).
- An image list without an alpha channel is not read: its buttons don't show.
- An app running as administrator doesn't take the click (Windows drops it).

## Rejected
- **Reading Explorer's own thumbnail toolbar** through UI Automation: polls, and the taskbar is hidden.
- **Media keys instead**: they reach the player Windows picked, not the window under the pointer, and no call app.
