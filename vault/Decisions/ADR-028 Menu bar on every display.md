---
tags: [adr]
status: accepted
date: 2026-12-19
---
# ADR-028 Menu bar on every display

## Context
The menu bar lived on the main display only. macOS ("Displays have separate Spaces", on by default) has one on every
display: each names the app in front on its own display, all have the same status items, and the bars of displays not
in use are dimmed. Windows keeps one app in front for all displays, and a bar on another display costs windows, an
AppBar and drawing there.

## Decision
`menubar_displays = main | all` (System Settings > Menu Bar > *Show the menu bar on*), **default `main`**: nobody gets
a second bar unasked, and with `main` none of this code runs (the list of other bars is empty).

### One main bar, the others in a list
The main bar stays what it was (`App::bar`, on the Dock's display, with the power notifications and the shell-mode tray
rects). Every other display gets an `ExtraBar` (`app/bars.rs`): its own windows, scale, AppBar, unibody fill, glass and
wallpaper tone (that display's own picture, decoded on a worker).

Clicks, menus, panels and the fill were written for one bar. They still are: `with_bar(k, ..)` swaps bar `k`, its
display, scale and fill into the main bar's place for one synchronous call and back. Status items, tray icons and extras
go along with every swap and every render (`Bar::share_from`), so a bar never shows an older state than another.

### What each bar does
| | |
|---|---|
| App name and menus | The app last in front on that display while it is still there, else the topmost window there, else File Explorer |
| Display in use | The one the window in front is on (for the desktop: the pointer's). The other bars are at 50 % (75 % in a contrast theme), with a 220 ms fade, none with Reduce Motion. A bar with an open menu or panel isn't dimmed |
| Click on a dimmed bar | Status items open there, the app in front stays. An app menu makes that display the one in use: the menus are for its app, which gets the focus when the menu closes |
| Sliding along a bar | Switches the open item only on the same bar; a click on another bar moves the menu or panel there |
| Ctrl+Alt+F2, Win+A, Win+N | The bar of the display in use |
| App in full screen | Only that display's bar goes. Its AppBar stays, as on the main display |
| Game filling a display | No bar (and no AppBar) of ours on it ([[ADR-026 Menu bar and Dock beside a game]]); full game mode hides all of them |
| Display off while unused | Its bar goes under the black cover and comes back with the display |
| Tray icons | Copied once, at the size the largest scale needs |

Banners, the game stats panel and the Dock's home stay on the main display.

### Displays that come, go or change
`sync_bars` runs with every layout (display change, scale change on any display with a bar, game on or off a display).
A bar stays on its display; one whose display is gone or has another rect is reused for a new one; the rest are
destroyed with their AppBar. A bar's old edge is freed before another bar takes it, so two never stack when the primary
changes.

The decisions are pure functions with unit tests: which displays get a bar, which bar serves which display, which shows,
which is dimmed, which one the keyboard opens. `--bar-render <dir>` draws the bars of a 1920x1080 display at 100 % beside
a 2560x1600 one at 200 % as they decide, for each display in use.

## Safety
No new hook, timer, GPU use or process access. The foreground, location and show/hide events that were there decide
everything; the location hook is also kept without Smart Dock, genie and fill. A game's windows are only compared by
rectangle. All AppBars are in one fixed table that the crash path empties without taking anything from the heap.

## Consequences
- With `all`, each status change draws every bar that shows; animations and the fill draw only the bar they belong to.
- A maximized window on another display now stops below its bar.
- Desktop widgets on another display start below its bar.

Related: [[Menu Bar over Windows]], [[ADR-015 Unibody menu bar]], [[ADR-029 Glass that follows its backdrop]],
[[Configuration]]
