---
tags: [adr]
status: accepted
date: 2026-12-21
---
# ADR-042 Options shown before they are saved

## Context
Two things show an option on the real Dock before the user is sure of it: resting the pointer on a
visual option in System Settings, and the welcome window of a first start. Both must never leave a
value behind that nobody chose, also not after a crash. System Settings also destroyed and rebuilt
its window when it was dragged to a display of another scale, which ended the drag.

## Decision
- **Hover preview** (`app/settings_preview.rs`): size, magnification, glass tint and icon style only.
  After 150 ms the option goes into the config in memory and the saved values wait beside it.
  Writing config.ini and building the Settings page swap the saved values back in first, so a
  previewed value is never on disk and never shown as chosen (a thin ring marks it). Leaving the
  control, closing the window or a game ends it. Nothing with an effect outside Aroot's own
  drawing (displays, hiding, taskbar) is previewed.
- **Welcome window** (`ui/welcome`, `app/welcome_glue.rs`): opens by itself only when there was no
  config.ini at start. An empty or unreadable file is not a new user. Its options run through the
  same code as System Settings and are saved at once; Skip puts back what that step changed. It is
  an ordinary window, not topmost, so the prompts of Windows come up in front of it. Game mode
  closes it; it returns at the same step afterwards. When it opens by itself it never takes the
  focus by force: what is in front then may be a game that is still starting.
- **One window across displays**: System Settings takes the new scale, text size or display height
  in place. Focus and a running drag are found again by what the control is, not by its position.

## Consequences
- A new visual option is previewed only once it is added to `Looks`.
- Code that writes the config other than `flush_cfg` has to swap the preview out as well.
- Every switch in System Settings has to be in the table of `ui/settings/tests.rs`; the test fails
  for one that does not move when its setting changes.

Related: [[ADR-036 Dock on its own display]], [[Design Guidelines]], [[Game and Anti-cheat Safety]]
