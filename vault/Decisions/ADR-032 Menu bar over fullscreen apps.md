---
tags: [adr]
status: accepted
date: 2026-12-20
---
# ADR-032 Menu bar over fullscreen apps

Amends [[ADR-017 Dock over fullscreen apps]]: the Dock could be called over an app in full screen, the menu bar could
not.

## Context
On macOS the menu bar comes down over an app in full screen when the pointer reaches the top edge. The top edge is
busier than the bottom one: browsers, editors and players have tabs, toolbars and close buttons right there, and the app
must keep those clicks. A window that only looks like an app but is a game must never get anything of ours over it.

## Decision
**The way in.** While an app in full screen holds a display whose bar is away, an invisible strip (alpha 1/255, 1 DIP)
lies on that display's top edge. The first mouse move on it makes it click-through and starts one timer
(`reveal_delay_ms`, at least 350 ms). From then on every click at the top is the app's. When the timer is up:
- the pointer is still on the edge and no button is down → the bar comes;
- a button is down (a tab being dragged) → looked at again every 400 ms, at most 5 times;
- anything else → the strip waits for the next visit.

**The bar.** Only the bar of that display comes, also with a bar on every display. It slides down 250 ms inside its own
window (the window itself never moves, a display above would show it), or is simply there with Reduce Motion. Over an app
it has a solid face in the theme's colour with a hairline below: no glass, no capture, no reading of the app's pixels.
Its menus, Control Center, the calendar and tray icons work as usual.

**Going away.** 350 ms after the pointer left it, when nothing of it is open. A menu or panel that closes starts the same
timer. After a click on a tray icon the app's own menu is in front: while that is no real window, the app stays in full
screen and the bar stays. It goes when the app is in front again. A real window in front ends full screen as before.

**Which windows.** Narrower than the Dock's rule. Surely an app: browsers and Electron (`Chrome_WidgetWin_*`), Firefox,
desktop WinUI apps, Windows Terminal, mpv, MPC-HC, PotPlayer, and of the Qt programs VLC, SMPlayer and Telegram. A Store
app's frame, a Java window and any other Qt program may be a game or an emulator: no bar there (the Dock still comes).

## Safety
- No strip in game mode, while a game runs on another display, or with the UI hidden. A listed game, a game's window and
  a program whose name isn't known get none.
- Asked again right before the bar comes: the window still fills the display and is surely an app, it is what lies under
  the pointer, no program holds the pointer (`GetClipCursor`, mouse look in a web game), and no D3D exclusive full screen
  or presentation mode (`SHQueryUserNotificationState`).
- Class, program name from the process snapshot, and rectangles only: no process handle.
- No hook and no polling. The strip is a window that receives the mouse; all timers are one-shot, and while the pointer
  rests on the bar none runs.

## Limits
- A press within a few milliseconds of the pointer first touching the top edge can land on the strip.
- A browser that shows its own toolbar at the top edge in full screen (Edge) has the bar over the first 24 DIP of it
  after the dwell.
- A visible window of ours, even at 1/255, can keep a video from the display's overlay plane; the Dock's strip at the
  bottom already did.

## Code
`app/bar_reveal.rs` (strips, decisions, the bar's coming and going), `Bar::over` in `ui/bar.rs` (the face and the slide),
`shows` in `app/bars.rs`.

Related: [[Game and Anti-cheat Safety]] · [[Menu Bar over Windows]] · [[ADR-028 Menu bar on every display]]
