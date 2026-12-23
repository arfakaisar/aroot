---
tags: [adr]
status: accepted
date: 2026-12-21
---
# ADR-036 Dock on its own display

## Context
The Dock lived where the menu bar does, on the main display, and only visited others: it went home as soon as it slid
away, so each visit paid for the move twice. On macOS the Dock moves to the display it is called to and stays. Arfa first
asked for a Dock on the laptop only, then (same day) for one that moves between the displays again.

## Decision
`dock_display = follow | main | <device name>` (Settings > Desktop & Dock > *Show the Dock on*), default `follow`.
- **The Dock's display** is `App::dock_own` (None = with the menu bar): its scale, AppBar, smart hide, genie target,
  menus and previews. `follow` sets it from the display it was last called to (`dock_spot`, saved as `dock_last`), the
  others from the setting. Not connected: the main display until it is back.
- **Calling it** (`follow`): a trigger strip per display, the last pixel row of the middle 40 % of the bottom edge, shown
  where the Dock isn't. 250 ms of rest, because the move stays; no click, so nothing at the edge of an app is taken from
  it. No strip where another display continues below or a Windows taskbar shows.
- **The move** (`call_dock`, `dock_arrive`): out in 120 ms if one can see it, then up on the new display. No layout of the
  rest. During the rest at the edge the icons for that scale are loaded and baked into a second set per icon, and that
  display's capture starts. The set stays, so moving back loads nothing (the Trash does: full or empty may have changed).
- **Games** ([[ADR-026 Menu bar and Dock beside a game]]): a game on the Dock's display sends the Dock to the free
  display with the menu bar while it runs. Nothing of ours is on the game's display. In full game mode the Dock only
  visits a free display (`dock_away`, ADR-025).
- **Full screen** ([[ADR-017 Dock over fullscreen apps]]): `dock_full` is for the Dock's display what `full_app` is for
  the menu bar's. Arriving, it is looked up once: an app may be in full screen there while another display is worked on.
- **Display off while unused** (`screen_off_min`): the Dock hides under the black cover and comes back with the display.
- **Room** (`dock_mode=always`): the reserved space follows 300 ms after the arrival, so windows don't resize during it.
- **Widgets** keep the main display's Dock inset with `follow`; they don't jump when it moves.
- **Pacing** ([[ADR-016 Pace to the primary display]]): while everything that moves (Dock, its menu, preview, a genie
  that stays on that display) is on the Dock's display and that is the fastest one, frames follow the compositor clock.
  Anything elsewhere goes back to the main display's vblank.

## Consequences
- No new hook, timer or process access; the strips are windows.
- Up to one more set of icon tiles in memory.
- A Dock on a display *slower* than the main one still runs at the faster clock.
- Device names stay with the output, not with the panel: another port or GPU mode may need the setting picked again.

Related: [[Smart Dock]], [[Configuration]]
