---
tags: [adr]
status: accepted
date: 2026-12-02
---
# ADR-015 Unibody menu bar

## Context
With a window maximized, the clear menu bar left a strip of wallpaper above it, and the bar text sat on whatever the
wallpaper was there. MyDockFinder's "immersive mode" fills the bar with the window's top colour (measured in
[[Menu Bar over Windows]]), but only for the focused window, without snapped windows, with a clear-frame flash on
restore and (in 2021) polling once per second. Arfa asked for a bar that is at least as good (2026-12-02: "paling
optimal untuk user experience dan paling keren").

macOS itself keeps the menu bar transparent (Tahoe) and never lets a window sit under it. This is an adaptation:
on Windows, maximized windows are the normal way of working, and their title areas are coloured.

## Decision
- The bar takes the colour of every window that **really meets it** (maximized, snapped via `IsWindowArranged`, or
  as wide as the monitor), per column: two snapped windows give a two-coloured bar. The menus still follow the
  focused app; the colour follows what is on screen.
- Colour = the window's top edge from one BitBlt of the screen row just under the bar. Mostly one colour → that
  exact colour (most used exact value inside the dominant 4-bit bucket); otherwise "edge extension": the row,
  blurred sideways (radius 24 DIP), covered columns filled with the dominant colour.
- Text colour per segment (logo, app, each menu title, each status item) from the colour under it (WCAG luminance,
  0.18); no text shadow over a fill.
- 200 ms cross-fade (instant with Reduce Motion). Colours are cached per window and frame, so a window coming back
  from the Dock gets its colour at once (no clear flash). Off in contrast themes.
- **Same appearance only** (2026-12-02, after Roblox Studio): the bar joins a window only when its top colour belongs
  to the system appearance (Dark Mode: WCAG luminance ≤ 0.18, i.e. white text stays white; Light Mode: the rest),
  judged on the span's average colour. A white app under a dark system keeps the clear bar (Tahoe), because a white
  bar is the brightest thing on screen, reads as the app's own menu row (two menu rows stacked) and breaks with the
  dark Dock; macOS never shows a white bar in Dark Mode.
- The clear bar does no sampling at all (the live-wallpaper screen sampling and the minute re-sample were removed
  2026-12-02: their effect was not noticeable).
- **Desktop switch** (4-finger swipe, Win+Ctrl+arrow): Windows covers the screen with a full-screen switcher window
  (`VirtualDesktopGestureSwitcher` / `VirtualDesktopHotkeySwitcher`) while the desktops slide. The bar has a
  **travel copy** that the switcher draws on *both* desktops, so each desktop slides with its own bar (logo and
  status items; the front app's name and menus are left out; it keeps the colour of the desktop being left, Arfa's
  choice 2026-12-03, since one window shows the same pixels on both desktops). On arrival the
  real bar takes over and the app's name and menus fade in. Rules of the switcher, measured frame by frame
  (2026-12-03, see [[Menu Bar over Windows]]): it skips tool windows and windows excluded from peek; it only draws
  windows that already show when it starts (a later constant-alpha or position change is ignored), but new pixels
  of those windows are live. So the copy is an owned, non-tool, not capture-excluded layered window that always sits
  on the bar with an empty face; only its pixels change for a slide.
- A window whose title bar is dropped under the bar (move/size ended, 250 ms later, not maximized/snapped, not a tool
  window) is moved down to the bar's edge.
- Setting: Settings → Menu Bar → *Blend with full-size windows* (`menubar_match`, default on).

## Safety ([[Game and Anti-cheat Safety]])
- Events only: foreground change, the foreground process's LOCATIONCHANGE (existing per-process hook), show/hide of
  big top-level windows that reach the bar (`EVENT_OBJECT_HIDE` added next to the existing SHOW hook, filtered and
  coalesced in the callback), minimize, `EVENT_SYSTEM_MOVESIZEEND` (new, rare), plus three one-shot re-samples
  (90 / 350 / 900 ms) after something new meets the bar and one with the existing minute tick while a window meets it.
  The switcher is seen on the existing SHOW/foreground events; a 100 ms check runs only while it is up (cap 10 s).
  All WinEvent hooks are out-of-context (no `SetWindowsHookEx`, nothing injected). Measured idle: 0.000 s CPU / 10 s.
- The colour comes from the screen DC: no process handles, no capture API, nothing while a genie plays.
- `SetWindowPos` on another app's window only after the user dropped it under the bar, never in game mode.
- Nothing runs in game mode; entering it clears the fill.

## Consequences
- A see-through (acrylic) window over a live wallpaper drifts slightly between samples.
- Under a live wallpaper the clear bar's text tone comes from the wallpaper file, as before.
- An app that changes its title colour without moving, focusing or showing anything keeps the old colour until the
  next event.
- Code: `src/ui/barfill.rs` (layout, sampling, colours), `src/ui/bar.rs` (`set_fill`, fill drawing, `Tone`),
  `src/app.rs` (`bar_fill`, `on_move_end`, timers `TIMER_FILL*`, `TIMER_MOVE_END`).
