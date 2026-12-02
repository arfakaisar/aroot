---
tags: [architecture]
---
# Architecture Overview

Single process, single UI thread, no async runtime. Everything is owned by one `App` struct
(`src/app.rs`) stored in a thread-local and driven by the Win32 message loop.

## Modules
| Path | Role |
|---|---|
| `src/main.rs` | CLI flags (`--quit`, `--panel`, `--restore-taskbar`), single-instance mutex, DPI awareness, COM init, panic hook that restores the taskbar |
| `src/app.rs` | `App` state, window procedure, message loop + animation pacing, menus and commands |
| `src/config.rs` | `config.ini` load/save, one-time migration from `%APPDATA%\DockBar` |
| `src/util.rs` | logging, UTF-16 helpers |
| `src/ui/` | everything visible — see [[Rendering and Glass]] and [[Status Panels]] |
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

Related: [[Event Model]], [[Game and Anti-cheat Safety]]
