---
tags: [adr]
status: accepted
date: 2026-11-29
---
# ADR-002 PrintWindow flyout measurement

## Context
To move native flyouts we need the visible panel's rectangle, but their host windows are far larger and mostly
transparent. UI Automation returned the host rect (e.g. 384×736 at the window origin), not the panel.

## Decision
Render just that window with `PrintWindow(PW_RENDERFULLCONTENT)` into a DIB and take the bounding box of
non-black pixels (sampled every 3 px). Cache the result per hwnd and re-measure on a backing-off timer while the
flyout stays open.

## Consequences
- No injection or hooks; works for Quick Settings, Notifications, and Search.
- A full-window capture costs a few ms per measurement — acceptable because it only runs while a flyout is open
  and never in game mode.
- Measuring mid-animation is wrong → cache + delayed re-measure. See [[Flyout Repositioning]].
