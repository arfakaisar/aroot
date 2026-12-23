---
tags: [adr]
status: accepted
date: 2026-12-21
---
# ADR-045 Mission Control on every display, App Exposé

Amends [[ADR-019 Mission Control overlay]] (one display) and [[ADR-035 Desktops in Mission Control]] (strip on one display).

## Context
Mission Control covered only the display in use: a click on the other display closed it, and windows there were not
shown. On macOS it opens on all displays at once. App Exposé (all windows of one app) was missing; the Dock menu's *Show
All Windows* opened the preview card, which ends at "+N more".

## Decision
- **One overlay per display** (`ui/mission/screen.rs`): the same three windows, thumbnails and backdrop on each, with the
  windows whose centre is there. The display in use comes first. The other displays' windows are made when it opens and
  destroyed when it closes; the first display's stay hidden, as before.
- **Left alone**: a display with a shown window of a listed game, and one that is off while unused (`screen_off_min`).
  With only one display, a listed game in an ordinary window there is just not shown among the windows.
  While a game fills any display nothing opens at all, as before ([[ADR-026 Menu bar and Dock beside a game]]).
- **One keyboard**: the first display's layer has the focus throughout. The others take the mouse without being activated,
  so going from display to display is not a loss of focus (which closes it). There is one selection; arrow keys go on to
  the next display past the last window, Tab goes through all.
- **The strip is on every display**: Windows switches all displays together, so it shows the same desktops everywhere, each
  tile with that display's wallpaper and windows.
- **A window can be dragged to another display** (`drag.rs`): a thumbnail per display follows the pointer. The drop moves
  the window with `SetWindowPos` (`SetWindowPlacement` for a maximized one), both asynchronous, at the same size in
  points and the same place within the work area. Not for full-screen or hung windows, nor where Windows refuses (an
  administrator's app): it goes back, with a message.
- **Not to another desktop**: `IVirtualDesktopManager::MoveWindowToDesktop` works for the caller's own windows only. A
  drop on a desktop's tile goes back and says so.
- **App Exposé** (`expose.rs`) is the same overlay with one Dock item's windows; the minimized ones get a row below a
  hairline on the display in use, the app's icon and name take the strip's place. Opened by *Show All Windows* in a Dock
  icon's menu and by Ctrl+↓ inside Mission Control. There Ctrl+↑ leads (back) to Mission Control, Ctrl+↓ or Esc closes. No global
  shortcut: Ctrl+↓ belongs to editors and spreadsheets. A minimized window picked there comes back through the genie.
- **Esc after a desktop switch** no longer jumps back: the window to return to is the one Windows activated on the new
  desktop, and never one that is hidden there.
- **Drawing**: a new selection draws only the parts around the old and the new one, not the whole display.

## Safety
- Same window list and game filter as before; a game's window is only asked where it is (frame, style, monitor).
- No new hook, timer, process handle or GPU use. Capture (`SetCapture`) is on our own window while a button is down.
- Moving a window is something the user does by dragging it, for non-game windows only (`is_command_target`).

## Consequences
- Easier: everything is in sight on a laptop with a monitor; an app with many windows has an overview.
- Harder: a layer of pixels and a set of thumbnails per display while it is open. Frames follow the fastest
  of the displays it is on ([[ADR-040 One clock per display]]).
- App Exposé closes when the desktop is changed from outside.
- Off-screen renders cover the layouts (`--mission-render`: `mission-displays*.png`, `mission-expose-*.png`); live
  thumbnails, focus and the move between displays need a check on real displays.
- Affected notes: [[Smart Dock]], [[Configuration]], [[Design Guidelines]], [[Testing Checklist]].
