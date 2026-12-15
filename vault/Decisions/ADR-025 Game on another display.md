---
tags: [adr]
status: accepted
date: 2026-12-14
---
# ADR-025 Game on another display

## Context
[[Game and Anti-cheat Safety]] rule 4 hides everything while a game fills a monitor, also when the window in front is
on another display (`tracked_game_holds`, ADR-018). With a game (Silver Palace) on the primary, Arfa clicked the
laptop screen and pressed Spotlight: it opened, took the focus, the evaluation saw our window in front of a game that
still fills its monitor, game mode came on and `set_game_mode(true)` hid Spotlight at once. The laptop's desktop
had even ended game mode a moment before (a shell window in front counted as "no game"), so the menu bar and the Dock
had come up over the game on the primary. The log shows the toggling: `liquid glass: off/on` (game mode on/off)
every 1 to 5 s on 2026-12-14 09:22-09:23. On macOS a game in full screen on one display leaves the others usable.

## Decision
Game mode stays on (everything hidden and stopped, `GAME` set, no Liquid Glass, no capture, no GPU, the work queued
in `Pending`). Inside it, a **guest state** (`game_mode.rs::set_guest`) lets exactly two surfaces come up on a
display that no game covers:
- **Spotlight** (`spotlight_hotkey` only) on the display in use;
- **the visiting Dock** (the trigger strip on that display's bottom edge, `dock_visit.rs`), which draws and animates
  only while it visits there (`guest_dock`); no previews, no menus, no stacks (a folder just opens), no genie,
  no drag-and-drop; clicks only bring a window forward with a plain `SetForegroundWindow` (`fg_protected`) or
  launch an app.

The guest state is on only while all of this holds (re-checked on every evaluation: focus changes and twice after):
- the window in front is not the game (nor a listed game, nor a window filling its monitor as a game);
- it is on a display no game covers, or is one of ours (the desktop: the pointer's display);
- some display is free of games: the monitors games cover are every window filling a monitor that is no app's or
  whose exe is listed, plus the tracked game window (rectangles, classes and snapshot names, `game_monitors`);
- not `QUNS_RUNNING_D3D_FULL_SCREEN` or presentation mode.

When it ends (the game back in front, a game covering that display, exclusive mode), Spotlight and the visiting Dock
go at once (`hide_now`, Dock home and hidden), the strips hide and the shortcut is released: full game mode again.
Leaving game mode ends it quietly, as everything comes back anyway.

A shell window in front (the desktop or taskbar of the other display) no longer ends game mode while the game still
fills its own monitor: nothing of ours comes up over the game.

**The menu bar stays hidden.** It lives on the primary, where the game usually is; showing it elsewhere would mean
opening menus, panels and the bar's timers during a game, which is not trivially safe.

## Safety
- Nothing of ours on, over or touching a game's monitor: both surfaces open only on a free display, a visiting Dock
  goes home hidden (its home is the primary), and the strips show only on free displays.
- The game gets no input of ours: the shortcut is registered only while the game isn't in front, and released on
  the evaluation that sees it come back (Spotlight opening re-evaluates first).
- No capture and no GPU in our process: Liquid Glass stays shut down (ADR-012); the glass hosts fall back to DWM's
  effect graph by themselves (`GlassHost::check_liquid`). Frames of the visiting Dock run without HighQoS or the
  compositor clock boost (rule 7).
- No handle to the game, no hook, no injection; the window list isn't rescanned during the game (rule 3).
- No idle work: everything is user-driven (a key, the pointer on a strip) and stops with the surface.

## Not covered
- Only the visiting Dock: with a game on a secondary display and the user on the primary, the Dock (whose home is
  the primary) stays hidden; Spotlight works there.
- Spotlight's Win-key shortcuts (companion "Take over Windows") stay off during a game; only `spotlight_hotkey` works.
- Opening Spotlight needs the focus on the free display first (a click there): pressed while the game is in front,
  the key goes to the game.

## Update 2026-12-14
With `game_other_display` on (default) the menu bar and the Dock move to the free display for the whole game
instead ([[ADR-026 Menu bar and Dock beside a game]]). This guest state remains when that setting is off.
