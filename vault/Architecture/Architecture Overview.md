---
tags: [architecture]
---
# Architecture Overview

One main process, single UI thread, no async runtime (helper processes: below). Everything is owned by one `App` struct
(`src/app/`) stored in a thread-local and driven by the Win32 message loop.

## Modules
| Path | Role |
|---|---|
| `src/main.rs` | CLI flags (`--quit`, `--panel`, `--restore-taskbar`), single-instance mutex, DPI awareness, COM init, panic hook that restores the taskbar |
| `src/app/` | `App` state (`mod.rs`: window procedure, message loop + animation pacing), `dispatch.rs` (WM_APP / system / per-window input), `game_mode.rs` (entering, leaving, the `Pending` replay), `hooks.rs` (WinEvent callbacks), `smart_dock.rs`, `unibody.rs`, `genie_glue.rs`, `menus.rs`, `commands.rs`, `dock_glue.rs`, `bar_glue.rs`, `tray_glue.rs`, `settings_glue.rs`, `drop.rs`, `flyouts.rs`, `view.rs`, `dev.rs` (developer tooling, `cfg(aroot_dev)`) |
| `src/config.rs` | `config.ini` load/save, one-time migration from `%APPDATA%\DockBar` |
| `src/util.rs` | logging, UTF-16 helpers |
| `src/ui/` | everything visible — see [[Rendering and Glass]] and [[Status Panels]]. Big surfaces are folders: `panel/`, `spotlight/`, `dialog/` (all process-ending code in `dialog/force_quit.rs`), `appmenus/`, `genie/`, `desk/` (desktop widgets, [[HIG Widgets]]; app side in `app/desk_glue.rs`) |
| `src/ui/widgets/` | shared controls drawn the same everywhere (HIG consistency): switch, slider, segmented, buttons, focus ring, spinner, text field, fades, outside-click watch, micro-animation springs |
| `src/app/session.rs`, `decide.rs` | locked, asleep or remote ([[ADR-037 The lock screen is no game]]); the game mode decision as one pure function with tests |
| `src/app/missed.rs` | system messages that arrive while `App` is busy are noted and handled right after |
| `src/app/live_glue.rs`, `src/ui/live.rs`, `src/features/timer.rs` | the menu bar's live capsule and timers ([[ADR-046 Live capsule and timer]]) |
| `src/app/pour_glue.rs`, `src/ui/pour.rs` | popups pouring out of the Dock ([[ADR-048 Glass pours out of the Dock]]) |
| `src/ui/dock_ghost.rs`, `src/ui/dock/comp.rs` | the old Dock's picture while the Dock changes displays ([[ADR-039 Dock hand-over between displays]]); the compositor experiment ([[ADR-049 Dock icons in the compositor]]) |
| `src/ui/motion/` | one clock per display, even steps ([[ADR-040 One clock per display]]) |
| `src/system/topology.rs`, `appbar` | displays by identity; Explorer's AppBar calls on their own thread ([[ADR-038 Displays by identity, Explorer off the UI thread]]) |
| `src/system/health.rs` | notes in the log when Aroot's own threads, handles or graphics objects have grown |
| `src/system/json.rs` | the one JSON reader (Windows Terminal settings, workflow events) |
| `src/system/reg.rs`, `backup.rs` | the one registry reader/writer (missing and unreadable are different answers) and the shared part of every registry backup file; `backup_fixtures.rs` keeps the formats on disk readable |
| `src/system/update.rs` | "Check for Updates": the one network request, only on a click ([[ADR-031 Check for updates]]); its window is `ui/dialog/about_aroot.rs` |
| `src/system/` | Windows integration — see [[System Controls]] and [[Flyout Repositioning]] |

## Windows (all class `arootWnd`)
Each visible surface is a **pair** of windows:
- **bg** — a `GlassHost` (`ui/backdrop.rs`): a Composition `SpriteVisual` with a host-backdrop (blur) brush,
  clipped by an antialiased rounded rect.
- **fg** — a layered window (`UpdateLayeredWindow`, per-pixel alpha) drawn with Direct2D: glass tint, rim, icons, text.

| Role | Surface |
|---|---|
| 1 / 2 | dock bg / fg |
| 3 / 4 | menu bar bg / fg |
| 5 / 6 | popup menu bg / fg (activatable) |
| 7 / 8 | status panel bg / fg (activatable) |

The role is stored in `GWLP_USERDATA`, and `wndproc` dispatches on it.

## Re-entrancy
`App` lives in a `RefCell`. Win32 sometimes re-enters the window procedure synchronously (e.g. `SetWindowPos`).
When the cell is already borrowed, our own `WM_APP+` messages are re-posted, and actions that need the app
(closing a menu on deactivate, confirmation dialogs) are queued with `defer()` and run after the handler.

## Helper processes
All are our own exe, started by Aroot ([[ADR-030 Taskbar guard and helper processes]]):
- `--guard <pid>`: while the taskbar is hidden, waits for Aroot to end and gives the taskbar back if Aroot could not.
- `--properties <pid> <page|-> <path>...`: shows "Get Info" (the Windows Properties sheet, which loads other
  programs' code) and ends with the sheet or with Aroot.

A crash restores the taskbar first, from statics, then logs, then does what needs the heap.

## Shutdown order
What a window module keeps per thread (Spotlight, the app switcher, notifications, dialogs and the Direct2D objects they
share) is let go by `ui::release()` before the process ends: at the end of `app::run` and after a developer command.
Left to the thread's own teardown, it would go after Windows has ended all other threads; Direct2D's software device then
releases a thread pool timer that no longer exists, and the process ends with 0xC000000D. A new module that keeps a
`Gfx` in a thread-local belongs in that function.

## Builds
`build.rs` sets two cfgs. `aroot_local`: machine-local extensions are compiled in when present. `aroot_dev`:
developer tooling (off-screen renders `--cc-render`/`--wifi-render`/`--spotlight-render`/`--dialog-render`/`--desk-render`/
`--menus-render`/`--lens-render`, `--menu … --shot`, `--menu-test`, `--tray-*`, benches, glass peeks) in every
build except the published one (`AROOT_PUBLIC_BUILD=1`). CI (`.github/workflows/ci.yml`) builds, tests and runs
clippy with `-D warnings` on the published configuration; a `v*` tag runs `release.yml`.

Related: [[Event Model]], [[Game and Anti-cheat Safety]]
