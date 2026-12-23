---
tags: [architecture, dock]
---
# Smart Dock

How the dock reacts to fullscreen apps, maximized and minimized windows. Built from the
reference recording `references/dockrefpc.mp4` (MyDockFinder on this PC, 46 s, 1080p60).

## Reference behaviour (MyDockFinder, frame analysis)
| Moment | What it does | Timing |
|---|---|---|
| Window maximized | Dock stays ~0.4 s, then slides down out of the screen | slide ≈ 250 ms |
| Dock hidden | White "home indicator" pill at the bottom center (~19 % of the width, 3 px) | pill grows in from the center |
| Pointer at the bottom edge | Dock slides up **over** the maximized window | ≈ 400 ms dwell, ≈ 130 ms slide |
| Pointer leaves | Dock slides away again | — |
| Minimize | Genie: window bends into a funnel and pours into its icon | ≈ 350 ms |
| Minimized while dock hidden | Genie goes to the bottom center, the dock shows ~0.3 s later | — |
| Restore (icon click / preview click) | Reverse genie out of the icon | ≈ 400 ms |
| Hover a running app | Live window thumbnail card with the window title above the icon | ≈ 0.5 s delay |
| Floating window not touching the dock | Dock stays visible | — |
| Menu bar | Always stays (also over maximized windows) | — |

## What Aroot does (and does better)
- **Smart hide** (`dock_mode=smart`): hides when the *active* window overlaps the dock area: a maximized
  window, but also a normal window dragged onto it. It comes back as soon as that window moves away, loses focus
  or is minimized. Maximized windows now use the full screen height (no reserved strip).
- **Faster reveal**: 120 ms dwell (`reveal_delay_ms`) instead of ~400 ms; clicking the pill reveals instantly.
  Show = 340 ms ease-out with a small overshoot (springy), hide = 240 ms ease-in-out.
- **Pill** with a dark halo + white core, so it reads on both white and dark windows; it widens slightly when the
  pointer reaches it (feedback that the reveal is coming).
- **Seamless Terminal (see-through apps)**: clicking the active app's icon starts the genie before the window
  minimizes; the minimize button gets a blurred stand-in. The genie keeps the live acrylic blur behind it (animated
  wallpapers keep moving), drawn in one compositor commit with the window ([[ADR-006 Genie via DWM thumbnail strips]]).
- **Genie lands on the real icon**: the dock is brought back *before* the genie starts, so the window pours into
  its actual icon (MyDockFinder aims at an empty bottom center and shows the dock afterwards). Aroot's timings:
  minimize 480 ms, restore 420 ms (+ 50 ms held over the real window so it never blinks in). Clicking the icon
  while the window still pours in turns the genie around from where it is; clicking again during a restore is
  ignored. Windows on another monitor pour across to the dock's monitor. Win+M / "Hide Others": the first window
  gets the genie, the rest of the burst just goes (no UI freeze); they still pour back out on restore.
- **Previews** (`window_previews`): glass card with live thumbnails of up to 5 windows, hovered thumbnail grows
  slightly, a close button per window, middle-click closes, sliding to another running app switches the card
  instantly. Clicking a minimized window restores it with the reverse genie. Closing one window keeps the card for the
  others; it follows windows that open or close while it shows (with the Dock's own rescan, no polling) and goes with
  the last one. "+N more" opens the list of all the app's windows.
- **Recent documents** in an icon's menu, under its windows: up to 5 from the app's Jump List, through the documented
  `IApplicationDocumentLists` (`src/system/jumplist.rs`). Read on a worker when the right button goes down; the menu
  waits for them for at most 150 ms from then and opens without them otherwise. Never for games or listed exes. A list an
  app builds itself (custom tasks) is not available through that interface.
- **Badges and progress** (`dock_badges`, off by default): what apps show on the Windows taskbar
  ([[ADR-027 Badges and progress on Dock icons]]).
- **Icons** of Store apps are their logos without a plate; on a light tile the variant made for light backgrounds, if
  the app has one.
- Dock menu (right-click the dock background): Genie Effect, Window Previews, Smart Hide / Always Show / Auto-Hide.
- **Other displays** (`dock_display=follow`, the default, as on macOS): the Dock moves to the display whose bottom edge
  the pointer rests on and **stays there** until it is called to another ([[ADR-036 Dock on its own display]],
  `app/dock_visit.rs`). Every display has an invisible trigger strip, the last pixel row of the middle 40 % of its bottom
  edge; the one the Dock is on is hidden. 250 ms of rest (or `reveal_delay_ms` if longer), no button held. The strips
  are windows (alpha 1/255), so no polling. None where another display goes on below or a Windows taskbar shows.
  While the pointer rests, the icons for that display's scale and its glass capture get ready (`Dock::warm`,
  `liquid::warm`); the Dock slides out in 120 ms and up over there in 200 ms.
- **One display only** (`main` or a device name): no strips anywhere.
- **During a game** without a stage (ADR-025) the Dock only visits a free display and goes back.
- **Fullscreen apps** (a browser in F11, a video player; [[ADR-017 Dock over fullscreen apps]]): the menu bar hides,
  the Dock is hidden in every mode without the pill, and resting on the bottom edge brings it up over the app, as on
  macOS. Games (listed, D3D exclusive, any other window covering its monitor) still hide everything.
- **Spotlight** opens on the display in use: the one the Dock visits, otherwise the pointer's.
- **Mission Control** (`mission_hotkey`, default Ctrl+↑; Window › Mission Control; `aroot --mission`): the windows
  of the display in use spread out as live DWM thumbnails over a dimmed, blurred wallpaper, with the Dock on top.
  Same window list and game filter as the Dock, same thumbnail path as the previews
  ([[ADR-019 Mission Control overlay]]). At the top: Windows' virtual desktops. Click or Return goes to one, + (hover
  the top edge while there is only one) adds one, × or Delete closes one, Ctrl+←/→ moves between them without
  closing it; arrows and Tab reach the strip ([[ADR-035 Desktops in Mission Control]]).

## Efficiency
- **No polling.** Window moves come from `EVENT_OBJECT_LOCATIONCHANGE`, hooked **only for the foreground
  process** (out-of-context, re-targeted on every focus change, removed in game mode). Top-level windows only, and
  coalesced: a window drag queues at most one message at a time. Windows sends the event for the pointer too, up to a
  thousand a second, and it can't be filtered: the hook has a thread of its own (`app/move_hook.rs`) that naps 16 ms after
  one of those, except during a drag.
- Minimize/restore from `EVENT_SYSTEM_MINIMIZESTART/END` (rare events).
- While the dock is hidden and at rest, its blur window is switched off: DWM does no blur work for it.
  Only the transparent icon layer stays, with an invisible 3 px trigger strip at the bottom edge.
- Previews are DWM thumbnails: composited on the GPU by DWM, no pixels pass through Aroot.
- Genie: one snapshot per minimize (at most ~4K pixels, cached only while minimized), then a mesh warp on the
  GPU (D3D11 + DirectComposition, paced by the swap chain) for ~0.5 s only, with a per-row CPU warp as the
  fallback. The GPU device lives only around animations (released 8 s after the last one or after a prewarm
  that led to none, and at once when a game starts) ([[ADR-006 Genie via DWM thumbnail strips]]).
- Measured idle after the change: 0.000 s CPU / 10 s, ~20 MB private.

## Code
- `src/ui/dock.rs`: `set_hidden`, `hide_value` (tween), `in_hot_zone`, pill drawing, `rest_bounds`, `item_rest_rect`
- `src/ui/genie/`: genie animator (`mod.rs` state machine, `capture.rs`, `pixels.rs` matting, `warp.rs` CPU warp,
  `settle.rs`, `terminal.rs`); `src/ui/genie_gpu.rs`: GPU renderer
- `src/ui/preview.rs`: preview card
- `src/app/jump_glue.rs`, `src/system/jumplist.rs`: recent documents; `src/app/badge_glue.rs`,
  `src/system/taskband.rs`, `src/ui/dockmark.rs`: badges and progress
- `src/app/smart_dock.rs`: `compute_cover`, `update_dock_visibility`, reveal/conceal; `src/app/genie_glue.rs`:
  `on_minimize_event`, `restore_with_genie`; `src/app/hooks.rs`: the location hook

Related: [[Event Model]], [[Rendering and Glass]], [[Game and Anti-cheat Safety]]
