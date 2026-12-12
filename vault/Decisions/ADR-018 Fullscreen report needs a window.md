---
tags: [adr]
status: accepted
date: 2026-12-12
---
# ADR-018 Fullscreen report needs a window

## Context
`ABN_FULLSCREENAPP(1)` from the shell put Aroot in game mode until `ABN_FULLSCREENAPP(0)` arrived. The second half
is sometimes late or lost. The log of 2026-12-03 shows twelve stretches (0.03 to 7 s) where an ordinary window that
covers nothing was in front (`ApplicationFrameWindow`, the shell's XAML host) and everything was hidden; a lost
report hides the Dock and the bar until the next one (open item of the 2026-12-01 audit).

## Decision
The shell's report alone counts only while some window still fills a whole monitor
(`game_mode.rs::any_window_covers_a_monitor`): one `EnumWindows` pass, made only when the report is on and nothing
else decided (the window in front neither covers its monitor nor is a listed game). Not counted: our own windows,
the shell's (desktop, taskbar, desktop switcher), hidden, cloaked and minimized windows, and click-through overlays
(`WS_EX_TRANSPARENT`: performance counters, screen dimmers), which are never a game.
The flag itself is kept: the next evaluation (every focus change, and twice after) sees a game that comes back.

## Safety
- A game that fills a monitor is found by the same pass whatever is in front (a chat window on the second screen),
  so [[Game and Anti-cheat Safety]] rule 4 holds wherever it held for a real fullscreen window. Only a report with
  no window behind it is dropped.
- A listed game, a window covering its monitor in front, `QUNS_RUNNING_D3D_FULL_SCREEN` and presentation mode decide
  as before, without the pass.
- No handle is opened and nothing is polled: window rectangles and styles only, on the events that already
  evaluated game mode.

## Not covered
With one of our own windows in front (Spotlight, a menu) and a fullscreen *app* on another monitor, the report still
means game mode for the few seconds of `TIMER_GAME1/2`. Judging the last foreground window instead would fix it, but
it weakens the margin for a game that goes fullscreen without taking the focus: left for a look with real games.
