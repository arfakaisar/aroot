---
tags: [adr]
status: accepted
date: 2026-12-21
---
# ADR-046 Live capsule and timer

## Context
macOS shows what runs right now in the menu bar: a timer, a player, headphones that just connected. Aroot knew the
last two already (Now Playing for the Control Center, Bluetooth batteries for the widget) but only showed them after a
click. There was no timer at all.

## Decision
**One capsule** left of the menu bar's right group (`src/ui/live.rs`), there only while something runs:
- Headphones or a speaker that just connected (name, battery ring, percent) for 7 s, before a running timer (a ring that
  empties, "18 min"; the last minute counts seconds), before music (artwork and title). A timer keeps the artwork of
  the music beside it.
- Everything stands still between two events: no equaliser, no moving title. The width follows a spring, a new content
  fades in; Reduce Motion: at once. Figures are laid out with the widest one, so counting never moves the bar.
- The app's menus come first. With little room the title is cut, then goes, then the capsule.
- A click opens a menu with the controls of all that runs. Settings: `live_capsule`, and `live_music` for the music.

**The timer** (`src/features/timer.rs`) is an end time, no loop. Started from the capsule's menu, the clock's (right
click), Spotlight ("timer 10 min") or `aroot --timer 10m`. `timer.txt` keeps it, so a restart loses nothing. It ends
with a banner and a chime of our own.

**Sources** (`src/app/live_glue.rs`), all of them events we already had:
- Now Playing is shared with the Control Center and the widget (`controls::media_watch`), and the Bluetooth batteries
  with their widget (`btbattery::watch`). Both only while the bar shows and no game runs.
- What the Bluetooth watcher finds in its first 8 s was connected before and is not announced.
- Paused music leaves after a minute; a player that is gone after 1.5 s (some drop out between two tracks).

## Safety ([[Game and Anti-cheat Safety]])
- No polling. The countdown's text has a one-shot for its next change (a whole minute, then a second), only while it can
  be seen.
- In game mode the capsule and its sources are off. One one-shot stays: the end of a timer the user started. It plays the
  chime and nothing else; the banner comes when the game is over.
- Beside a game on another display ([[ADR-026 Menu bar and Dock beside a game]]) the capsule only names the timer's end
  ("until 14:05"): nothing wakes up for it.

## Consequences
- Listening to Now Playing keeps one small session object while the bar shows. `live_music=0` ends that.
- One timer at a time: a new one replaces it.
- The PC's clock decides. Setting it by hand while a timer runs moves the end by as much.

## Rejected
- **An equaliser or a scrolling title**: the bar would draw all day.
- **A panel of its own**: the menu engine has the keyboard, contrast themes and sliding between items already.
- **A Windows timer (Clock app)**: no interface to start or read one.

Related: [[ADR-036 Dock on its own display]], [[HIG Menu Bar and Menus]], [[HIG Motion, Input and Accessibility]]
