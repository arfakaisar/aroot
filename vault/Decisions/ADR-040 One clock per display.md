---
tags: [adr]
status: accepted
date: 2026-12-21
---
# ADR-040 One clock per display

## Context
Animation frames followed the main display's vblank ([[ADR-016 Pace to the primary display]]) or, for a Dock on the
fastest display, the compositor clock ([[ADR-036 Dock on its own display]]). Everything else on a second display ran at
a rate that was not its own. Each step was the time since the last frame, so a wake-up 2 ms late was a step 2 ms too
long, although the picture appeared on the refresh as always. Light and dark glass faded on an 8 ms timer beside the
frames. And a window coming to the front on one display restarted the capture of all of them.

## Decision
- **One clock at a time, the right one** (`motion/displays.rs`, `vblank::follow`): each frame lists where something moves.
  The fastest of those displays sets the pace: the compositor clock if it is the fastest of all, its own vblank
  otherwise. The Dock and the menu bars on a slower display meanwhile are drawn at that display's rate (`motion::due`);
  short fades there (a menu, a panel, a banner) take every frame. Displays within 2 Hz of each other count as alike, so
  the clock doesn't change back and forth.
- **Even steps** (`motion/steady.rs`): a frame's time advances by whole refreshes, pulled gently towards the real clock. A
  dropped refresh is a step of two. The period is learned, so a panel under Dynamic Refresh Rate (60 or 120 Hz while
  Windows says 165) is right too. The Dock, the bars, springs, glass and the fades of menus, panels and previews use it.
  Without a display clock, in the genie's own swap chain and in Mission Control it is the real time.
- **The compositor clock is boosted** only while frames follow it, not for motion on a slower display.
- **Glass fades with the frames**: light/dark and the pointer's light take their step in the animation frame, one render per
  glass and frame. The timer is left for developer tools, which have no frame loop.
- **Only the display concerned wakes** (`liquid::hurry`, `moved`): a window that comes to the front or moves brings back the
  full capture rate on the displays it is on. One dragged across wakes the next display as it gets there.
- **A change on its own stays slow**: a clock or a badge under resting glass draws the glass at 4 frames a second. A second
  change within 600 ms brings the full rate back. Before, each one started a new capture session.
- **Ambient motion** (live wallpaper) is followed at half the rate on battery and at half after 60 s without input (10 s since
  2026-12-23, and not at all after 5 minutes: [[ADR-012 Live refraction via screen capture]]); both:
  a quarter. The time since the last input is read when a frame or a pending look is there anyway: no new timer. With
  the energy saver on, glass is solid and nothing is captured, as before.
- **Capture interval**: a quarter of a refresh shorter than the whole fraction it is meant for, so a frame composed a little
  early isn't left for the next refresh.

## Measured
`--liquid-cost-render <dir>` (developer build) runs the real renderer over a still picture with six widgets, without a
window or a capture. Unoptimized build, several runs, per glass on the UI thread:

| Part | Thousand cycles | Microseconds |
|---|---|---|
| Whole render | 47-142 | 24-62 |
| Glass pass only | 47-98 | 21-43 |
| Copy and blur only | 42-97 | 34-68 |
| Opening and closing its surface | 20-38 | 9-17 |
| Whole render, all glass in one shared surface | 36-107 | 16-47 |

One look down the window list for desktop glass costs 180-280 us, more than two renders. It therefore becomes rarer
together with the ambient rate.

## Left out
- **One shared surface for all widgets.** Its renders were often cheaper, but handing the frame over cost more: together
  less in only a few of the runs.
  All glass drawn for one captured frame already goes out in one commit. Fewer commits per second save more.
- **A new capture rate without a new session.** Not proven to work on a running capture, and it can't be tested without
  capturing a live screen. The way with a new session and the old pool closed after its first frame stays.
- **Letting DWM cross-fade between 10 glass pictures a second.** It adds DWM work at the full refresh rate and shows two pictures
  of a moving wallpaper at once. Worth a trial by eye only.
- **Another GPU.** The renderer stays on the GPU it picks ([[ADR-012 Live refraction via screen capture]]).

## How to measure
- **CPU at rest**: `scripts/measure-cpu.ps1`, five windows of 10 s. Compare cycles, not seconds, with the same scene each time.
- **Capture**: `AROOT_DEBUG=1`, one "liquid stats DISPLAYn" line per display every 5 s or so.
- **Which GPU drives which display**: the "gpu n: ... drives ..." lines at the start with `AROOT_DEBUG=1`.
- **What a display on the other GPU costs**: same wallpaper and Dock, once with the main display on each GPU, and compare
  `Get-Counter '\GPU Engine(*)\Utilization Percentage'` for Aroot's and DWM's process ids. A copy engine that is busy only in
  one of the two is the picture crossing between the GPUs. Change the adapter only if that shows a clear cost.

## Consequences
- No new hook, process access or work at rest. At most one vblank helper is in use, and it exits 2 s after the last frame. One
  still waiting on a display left behind goes when that wait returns.
- Replaces the pacing part of ADR-036 and the "follow the primary's rate" consequence of ADR-016.
- A slower display beside a faster one that also moves gets the nearest of the faster one's frames: right rate, up to
  half a fast refresh uneven.

Related: [[ADR-013 Smooth motion]], [[ADR-029 Glass that follows its backdrop]], [[Game and Anti-cheat Safety]]
