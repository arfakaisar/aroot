---
tags: [adr]
status: accepted
date: 2026-12-08
---
# ADR-017 Dock over fullscreen apps

> Amended by [[ADR-032 Menu bar over fullscreen apps]]: the menu bar comes down from the top edge too.

## Context
Every window covering its monitor put Aroot in game mode: everything hidden, nothing reachable. That is right for
games, but a browser in full screen (F11, a YouTube video) or a fullscreen video player is no game, and Arfa wants
the Dock there the macOS way: hidden, and up from the bottom edge when the pointer rests there.
Telling a borderless game from a fullscreen app can't use the process (rule 3: no handles to games), so it goes by
what is already known without touching anything: the window class and the game list.

## Decision
- A foreground window covering its monitor is a **fullscreen app** (not a game) when its class is a desktop app's
  (`game_mode.rs::is_app_window`): `Chrome_WidgetWin_*` (Chrome, Edge, Electron apps), `MozillaWindowClass`,
  `ApplicationFrameWindow` / `WinUIDesktopWin32WindowClass` (Store apps, Media Player), `Qt*QWindowIcon` (VLC, OBS),
  `mpv`, MPC-HC, PotPlayer, Windows Terminal, JetBrains (`SunAwtFrame`).
- Still a game, as before: a listed game (always wins), any other window covering its monitor (Unity, Unreal, SDL,
  …), `QUNS_RUNNING_D3D_FULL_SCREEN` or presentation mode.
- Fullscreen app on the Dock's monitor (`App::full_app`): the menu bar hides; the Dock is hidden in every mode,
  without its pill, and only the 3 px bottom-edge strip remains (alpha 1/255). Resting there for
  `reveal_delay_ms` brings the Dock up over the app (raised to the top of the topmost band, some players are
  topmost too); it slides away once the pointer leaves. Spotlight and the Dock's menus work over it.
- Our own windows coming to the front (the Dock's menu, Spotlight) keep the state while the app still covers its
  monitor. Leaving full screen (shell report, focus change, or the app's coalesced location change) brings the bar
  back.
- Fullscreen app on another monitor: nothing hides on the primary; the Dock can visit that monitor as usual.

## Safety
- Games are unchanged: they never match these classes, and a listed game or D3D exclusive mode is a game whatever
  its class. A game in a browser (cloud gaming) is treated as an app: the Dock may come up from the bottom edge.
- Nothing polls: the trigger is the existing strip window; the state is decided where game mode already was.
- [[Game and Anti-cheat Safety]] rule 4 names the exception.
