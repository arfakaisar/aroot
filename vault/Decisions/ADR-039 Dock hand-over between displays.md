---
tags: [adr]
status: accepted
date: 2026-12-21
---
# ADR-039 Dock hand-over between displays

## Context
There is one Dock, one glass host and one layered window ([[ADR-036 Dock on its own display]]). Called to another display
it slid out first (120 ms) and only then came up (200 ms): the display one looks at stayed empty for the first third.
On macOS the old Dock goes down while the new one comes up. Two real Docks would mean two sets of icons, two AppBars and
two of every state (hover, drag, badges), for a fifth of a second.

## Decision
The Dock leaves its picture behind, a *ghost* (`ui/dock_ghost.rs`), and is on the other display at once.
- **What it is**: the last frame of the Dock (a copy of its pixels) in a layered window, on glass of its own (`GlassHost`
  with the Dock's look, turned light or dark as the Dock is at that moment). Its first frame lies exactly over the Dock,
  so the change itself is not seen. Both windows are click-through.
- **How it moves**: out in 200 ms, accelerating, as long as the Dock takes to come up. Picture and glass end at the
  display's edge, so nothing shows on a display below. It runs in the Dock's own frames; there is no timer.
- **Reduce Motion**: no slide on either side. The ghost fades where it is, the Dock fades in where it stays.
- **When there is none**: the Dock is hidden or more than 40 % out already, or Windows refuses the copy. Then it moves as
  before.
- **When it ends early**: game mode, a display change, a new call. It is gone in the same frame.
- **Made when needed**: the two windows are created while the pointer first rests on another display's edge, then stay
  hidden with their pixels given back.
- **Files count as a pointer**: the trigger strips are drop targets. Files held at another display's edge for the same
  250 ms bring the Dock there; the strip itself takes nothing, and nothing happens during a game.

### Also decided here
- **Hidden, the Dock keeps 18 DIP of surface**, enough for the pill and the edge strip, instead of its whole overlay
  (several MB on a 4K display). The pointer at the edge brings the whole one back before the Dock comes up.
- **Icons and the Recycle Bin follow events**: `SHChangeNotifyRegister` (Recycle Bin, icon changes, installed apps),
  drives that arrive, waking up. One look 600 ms after a burst, and every 3 s while icon
  events go on; during a game it is only noted. When Explorer restarts, Aroot registers again.
- **An updated app is told by its files**: size and time of the program, the shortcut's target and icon file, or the
  package's folder. They are read on the icon thread, at most every 5 s with a window event and at once when an app
  starts, never on a network path. The new icon is taken from the file, because the shell's icon cache goes by the path.

## Consequences
- For 200 ms two displays have Dock glass, so Liquid Glass captures both. It already did while the pointer rested at the
  edge.
- The ghost is a still: a badge or a bounce that changes during those 200 ms is only seen on the new display.
- No hook, no polling, no access to other processes.

Related: [[Smart Dock]], [[ADR-016 Pace to the primary display]], [[ADR-012 Live refraction via screen capture]]
