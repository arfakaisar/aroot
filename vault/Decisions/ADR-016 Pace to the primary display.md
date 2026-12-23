---
tags: [adr]
status: accepted
date: 2026-12-07
---
# ADR-016 Pace to the primary display

> Since 2026-12-21 frames follow the display something moves on: [[ADR-040 One clock per display]].

## Context
Arfa extends his laptop (OLED, 165 Hz, 200 %) to a monitor (IPS, 75 Hz, 100 %), and wants the monitor to be the
main display while it is connected. Measured with both active: the compositor clock that [[ADR-013 Smooth motion]]
paces on ticks at **165 Hz** (`DCompositionGetStatistics`: 2 targets, frame period 6.06 ms). It follows the fastest
display, not the primary. The dock and the menu bar live on the primary (75 Hz), so they got 2.2 frames per refresh:
uneven steps (judder) and about twice the render work for nothing.

## Decision
- `shell::monitor_rates()` reads the primary's and the fastest monitor's refresh rate on every display change.
- When another monitor is faster, animation frames wait for the **primary display's vblank**
  (`IDXGIOutput::WaitForVBlank`) instead of the compositor clock. Otherwise (one display, or the primary is the
  fastest) nothing changes.
- The wait runs on a helper thread (`aroot-vblank`) that signals an event. The UI thread waits on it with the
  usual 40 ms timeout, so a display that never signals (off, output gone) can't freeze it. On a timeout, or when
  the wait keeps returning at once, pacing falls back to the compositor clock and recovers by itself (amendment below).
- The helper only exists while frames run: frames stop → it parks, and exits 2 s later, dropping the output.
- The genie paces the same way in that case (its swap chain would follow the 165 Hz clock too).

## Safety
- A DXGI factory and output, no device and no GPU work: WaitForVBlank is a kernel wait.
- Nothing at rest and nothing in game mode (no frames run, so the thread and the output are gone).
- [[Game and Anti-cheat Safety]] rule 5 lists it.

## Consequences
- Measured (`AROOT_PROF=1`, 75 Hz primary + 165 Hz laptop): dock run **76 fps, gap max 14.0 ms, late 0**
  (was the 165 Hz clock).
- Surfaces on a secondary monitor (Settings, dialogs, a genie from a window there) follow the primary's rate.
- Related changes the same day:
  - `WM_DPICHANGED` relays out only when the dock's or the bar's windows get it (the primary's scale changed). A
    window of ours that moves to a monitor of another scale no longer restarts Liquid Glass and closes the menus.
  - A display change hides Explorer's taskbars again (it shows them after a plug-in or a new primary). The
    primary taskbar is hidden first: hiding it after the secondary ones made Explorer show those again. Explorer
    also shows them after our AppBars register or move, so the late rescan (1.5 s after the start and after a
    display change) hides them once more.
  - Game mode: a maximized window on a monitor other than the dock's never counts as covering its monitor. There
    Aroot reserves no space, so the work area is the whole monitor and a maximized frameless app fills it exactly.

## Amendment 2026-12-19: the fallback recovers
One late vblank used to end the pacing until the next display change (log: "no vblank from the primary display").
Found in the code, and the first one measured:
- The helper ran under the process's EcoQoS at normal priority while the UI thread was HighQoS. Under load it was
  woken too late: with builds running, 3 of 2400 waits took over 40 ms (max 76 ms) under EcoQoS, 0 of 2400 under
  HighQoS (max 19 ms, p99 18 ms; 60 Hz display).
- The vblank counted as available as soon as the output was found, before it had delivered one, and a helper of the
  displays before a change could mark the new ones as failed.

Now (`src/ui/motion/vblank.rs`):
- The helper is HighQoS with raised priority while the UI thread is (only while frames run, never in game mode).
- It belongs to one display generation and says whether it has ticked. The UI waits only for one that has; until then,
  and after a miss, frames run on the compositor clock, so nothing freezes or stops.
- One miss costs one frame: the next vblank takes over again. Three misses without 240 good vblanks in between, no
  first vblank within 1 s, or a wait that keeps returning at once: it is left alone for 2 s, doubling up to 64 s, and
  a later animation frame tries again. No timer, nothing at rest. A display change starts afresh.
- The decisions (`Pacer`, `Spin`) are plain state machines with unit tests. The log has one line each way.

## Rejected
- **Skipping compositor ticks** (render every 2nd/3rd): 165/75 is not a whole number, the steps stay uneven.
- **Waiting for the vblank on the UI thread**: it has no timeout, and a display that is off may never signal.
