---
tags: [adr]
status: accepted
date: 2026-12-13
---
# ADR-019 Mission Control overlay

## Context
macOS shows every open window side by side with Mission Control (Ctrl+↑, F3, a swipe up): the windows shrink apart
on a dimmed desktop in about 200 ms, a click picks one and it zooms back to the front. Windows has Task View
(Win+Tab), which can't be restyled, and switching virtual desktops from another app needs the undocumented
`IVirtualDesktopManagerInternal` interface inside Explorer, which changes between builds. Arfa wants the macOS one.
A new full-screen surface touches several safety rules (topmost window over everything, live images of other apps'
windows, a global shortcut), so it needs this record first.

## Decision
- **Aroot's own overlay** (`src/ui/mission/`): on the display in use (the Dock's while it visits one, otherwise the
  pointer's), a blurred wallpaper backdrop (DWM's `BlurredWallpaperBackdropBrush` through Windows.UI.Composition;
  the plain host backdrop as fallback) with a dark tint, and the display's windows as **live DWM thumbnails** in a
  non-overlapping layout: each keeps its aspect ratio, rows follow where the windows were (top to bottom, left to
  right), even gaps, never larger than the window. The Dock stays on top of it, like on macOS.
- **No Spaces** (until 2026-12-20: [[ADR-035 Desktops in Mission Control]] adds them). One desktop: a quiet "Desktop" label at the top echoes macOS's Spaces bar; nothing switches
  virtual desktops.
- **Motion** (measured from macOS 27 recordings, [[HIG Motion, Input and Accessibility]]): enter 200 ms ease-out,
  the thumbnails travel from the real window rects to their slots and the backdrop fades in; exit 170 ms, the
  reverse, the picked window comes to the front at the end. No overshoot. Reduce Motion: a crossfade in place.
  Frames run on the app's paced animation loop ([[ADR-013 Smooth motion]], [[ADR-016 Pace to the primary display]])
  and only while something moves.
- **Input**: hover or arrow keys select (blue rim, the title in a capsule below), a click or Return picks, Esc, a
  click on empty space, the shortcut again or the overlay losing the focus close it. The shortcut during the exit
  turns it back. Windows that open or close meanwhile join or leave with the rearrangement of [[ADR-045 Mission Control on every display]]
  (the Dock's window scan, no watcher of its own).
- **Entry points**: `mission_hotkey` (default `ctrl+up`, `off` = none) through `RegisterHotKey`; Window menu ›
  Mission Control; `aroot --mission` (toggle, for scripts); a switch in Settings › Dock.

## Safety
- **No injection, no hooks.** The shortcut is `RegisterHotKey` on the control window and is unregistered in game
  mode with the others. Keys inside the overlay come from its own focused window.
- **No handle to any process, and never a game's window.** The windows are the Dock's list (same filters:
  visible, uncloaked, not owned, not a tool window, ours excluded), then those whose exe is on the game list are
  dropped by name from the Toolhelp snapshot the Dock already keeps, minimized windows too. Thumbnails take a
  window handle only (`DwmRegisterThumbnail`, the path [[Smart Dock]] previews and the genie
  ([[ADR-006 Genie via DWM thumbnail strips]]) already use): DWM composes the pixels, nothing is captured or read
  in Aroot.
- **Never over a game.** It doesn't open in game mode (the shortcut is not even registered), and entering game mode
  closes it at once (`set_game_mode`), as do a display change, a DWM reset and `--ui-hide`.
- **No full-monitor window.** Like the screen-off cover, no window of ours covers a whole monitor: the overlay
  leaves the last pixel row to a second small window, so the shell never reports it as a fullscreen app (which
  would read as game mode, [[ADR-018 Fullscreen report needs a window]]).
- **No work while closed.** Its windows are created on first use and stay hidden; closing drops the thumbnails, the
  composition visual and the pixel buffers. No timer runs, open or closed: frames only while thumbnails move.
- **No GPU in our process.** Blur, tint fade and thumbnails are DWM's; the labels are software Direct2D in a layered
  window. Liquid Glass is not used on the backdrop.

## Consequences
- Easier: a macOS-like overview of the windows on a display in one shortcut, with the same safety envelope as the
  Dock previews.
- Harder: windows on other displays and on other virtual desktops are not shown; there is no way to move a window
  to another desktop (making and closing desktops: [[ADR-035 Desktops in Mission Control]]).
- Risk: `ctrl+up` is taken from every app while Aroot runs (editors use it to scroll a line or move a paragraph);
  the setting can move it or turn it off. Off-screen checks (`--mission-render`) can't show DWM thumbnails, so they
  draw placeholders in the computed slots; the real look needs a live check.
- Affected notes: [[Smart Dock]], [[Configuration]], [[Design Guidelines]] (row "Mission Control").
