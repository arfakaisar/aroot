---
tags: [adr]
status: accepted
date: 2026-12-21
---
# ADR-038 Displays by identity, Explorer off the UI thread

## Context
Plugging a display in or out is the moment most goes wrong at once. Windows sends several messages, Explorer is at its
busiest, and Aroot asks it for reserved space for every bar. Three weak spots came together there:
- `SHAppBarMessage` waited for Explorer on the UI thread (up to 4 s per call through the [[ADR-009 Tray host|tray host]]).
- A message that Windows sent during such a call found the App at work and was dropped: a second display change, a
  theme, the end of the session.
- The settings kept a display as `DISPLAY1`. That name belongs to an output of the graphics driver, not to a panel.

## Decision
**Displays by identity** (`system/topology.rs`). `dock_display`, `dock_last` and `widgets_display` keep
`<maker+product>#<place> (<name>)`, from the display's device path. Found by the whole id; else (another port) by maker
and product, if exactly one connected display has them; else by an old `DISPLAYn`. An old name becomes an id at the next
layout in which it still belongs to a display. A display that is away keeps its id in the file. Settings shows the
display's own name; a laptop's panel is "Built-in Display". Rectangles are read fresh, names once per display change.

**Reserved space on a thread of its own** (`system/appbar.rs`). The UI thread says what it wants. Calls run in order
(register, place, remove); a newer place replaces an older one that is still waiting; a place that Explorer confirmed is
not asked for again until a display change, `ABN_POSCHANGED` or an Explorer restart. An Explorer that hangs is asked
three times. The thread ends with the last call. Quitting waits 2 s at most, answering sent messages meanwhile (Explorer
tells every window about the new work area in the middle of the call). The crash path still calls Explorer directly.

**Nothing Windows says gets lost** (`app/missed.rs`). While the App is at work, display, scale, theme, power, drive and
end-of-session messages leave one bit each and are handled together right after. No pointer of a message is kept. The one
exception is our own: Settings builds a new window when it changes to a display of another scale, and what that window's
move reports is dropped (it would build the next one, without end). At the
end of the session the taskbar comes back at once, with the crash path's steps, since Windows may end the process as
soon as it has its answer.

**The same displays need no new layout** (`app/displays.rs`). After a display message or sleep, the monitors, places,
scales and rates are compared with those of the last layout. Unchanged: only the glass starts over and the reserved
space is asked for once more; menus stay open and nothing moves. HDR switched on or off counts as unchanged.
A DWM restart or a lost GPU device always does everything.

**Explorer's restart is told by its message.** Our own `TaskbarCreated` (the tray host asks the apps for their icons)
carries a mark in wParam, which apps don't read. Before, every such message within 4 s of ours was ignored, Explorer's
own included.

## Consequences
- Two displays of the same model are told apart by where they are plugged in. If both moved, neither is taken for the
  saved one and the main display is used.
- A display without an EDID (some adapters, remote sessions) keeps its `DISPLAYn` name.
- `widget=` lines with `widgets_display=all` still count displays (0 = main), so with three or more a new order moves them.
- Right after start and after a bar moved to another display its space may come a moment later than the bar.
- No timer, hook or process access was added.

Related: [[ADR-036 Dock on its own display]], [[ADR-028 Menu bar on every display]], [[Event Model]], [[Configuration]]
