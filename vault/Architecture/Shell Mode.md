---
tags: [architecture, shell]
---
# Shell Mode (analysis, 2026-12-13)

Arfa wants Windows changed "from the inside" into a leaner, macOS-like system, without injection
([[Game and Anti-cheat Safety]] rule 1 stays). This note maps every way to get there and picks the
architecture that keeps later work open. Decision: [[ADR-022 Two shell modes]].

## The routes
| Route | Injection? | What it changes | Cost | Verdict |
|---|---|---|---|---|
| Own surfaces (Dock, bar, Spotlight, Control Center, Mission Control, widgets) | no | Everything Aroot draws | built | keep growing |
| DWM attributes on other apps' windows | no (HWND only) | Dark/neutral title bars, round corners, border colour, Mica/Acrylic | S | building ([[ADR-021 Window style via DWM attributes]]) |
| Documented per-user settings | no | Theme, accent, pointers, wallpaper | built | [[ADR-020 Windows-wide macOS look]] |
| **Aroot as the Windows shell** (HKCU `Winlogon\Shell`) | no | Explorer no longer runs as desktop/taskbar/Start; Aroot owns the desktop, Win+ keys, startup | L | **optional second mode** |
| Optimisation pack (services, telemetry, startup apps, visual effects, power plan) | no | Leaner system, documented settings with backup/Restore | M | later |
| Custom install image (NTLite-style) | no | A trimmed Windows; needs a reinstall | – | outside Aroot |
| Windhawk-style mods, uxtheme patching, `.msstyles` themes | **yes** | Caption buttons, Explorer internals, context menus, fonts, Alt+Tab | – | never in Aroot |

Tested on this PC (build 26300): `DwmSetWindowAttribute` from another process returns S_OK for
attributes 20, 33, 34, 35, 36, 38, and 38 reads back the value set. Only the HWND is needed.

## What can never be reached without injection
Other apps' caption buttons (no traffic lights there), Explorer's own UI (ribbon, sidebar, context
menus), visual styles, the system font in every app, the sign-in/lock screen, UAC.

## Shell mode: what Windows 11 keeps and loses
Sources: Cairo Desktop / ManagedShell (Apache-2.0) code and issues, Microsoft docs; **(T)** = to test here.

| Feature | Without Explorer | Aroot needs |
|---|---|---|
| Start, lone Win key | gone; `RegisterHotKey(MOD_WIN, VK_LWIN)` works once Explorer is gone | Spotlight/Launchpad on Win |
| Win+D/E/R/S/Q/T/Tab/A/N, number keys | free to register | Show Desktop, Finder, Run box, Spotlight, Dock focus (T), Mission Control, Control Center. Next to Explorer the same actions answer the letters "Take over Windows" frees ([[One Aroot]]) |
| Win+L, Ctrl+Alt+Del, Task Manager | Winlogon, unchanged | – |
| Settings app, Store/UWP (non-full-trust) apps | **do not launch** (no fix on Windows Home; Shell Launcher v2 is Enterprise-only) | hide those entries; own panes where possible |
| Toast notifications, Notification Center | **not shown** | own banners for tray balloons; toasts lost |
| Quick Settings (Win+A) | reported to still open (ShellHost) **(T)** | – |
| Volume/brightness OSD, Win+V, emoji panel, IME | unknown **(T)** | own OSD if missing |
| Alt+Tab | modern switcher is Explorer's; classic one removed in 24H2. While Explorer runs, `RegisterHotKey(MOD_ALT, VK_TAB)` is refused here (tested 2026-12-13, `--switcher-probe`) | own switcher (`ui/switcher`): `switcher_hotkey=auto` takes Alt+Tab once it is free, Alt+\` before |
| Task View, virtual desktops | gone | Mission Control |
| Snap Layouts / Snap Assist | probably gone **(T)** | own snapping later |
| Desktop, icons, wallpaper | gone | own desktop window per monitor (wallpaper, optional icons), `SetShellWindow` |
| Tray icons | arrive at whichever `Shell_TrayWnd` exists | tray host already there; answer icon-rect + AppBar calls, real rect |
| AppBars, work area, `ABN_FULLSCREENAPP` | nobody answers | set the work area; own fullscreen detection |
| Run / RunOnce / Startup folder | nobody runs them | startup runner (honours `StartupApproved`) |
| File Explorer windows | open fine when started **with a path** | always pass a path |
| Crash | Winlogon restarts *Explorer* only on exit code 0 | crash counter → remove `Winlogon\Shell`, start Explorer |
| RAM | Explorer + its hosts ≈ 100–400 MB (anecdotal) | measure here |

Aroot's own dependencies on Explorer (code audit, 2026-12-13): taskbar hiding (`system/shell.rs`), AppBars
and fullscreen reports (`app/view.rs`, `app/dispatch.rs`), the tray host forwarding to Explorer
(`system/tray.rs`), desktop-in-front checks (`ui/desk`, `app/menus.rs`, `ui/barfill.rs`), flyouts and
`ms-settings:` (`app/flyouts.rs`, `ui/panel/input.rs`), Store app activation (`system/shell.rs`), game mode's
shell signals (`app/game_mode.rs`), wallpaper (`ui/lens.rs`), logon autostart (`scripts/install.ps1`).

## Architecture (see ADR-022)
1. **One mode flag**, picked at start: shell mode when `GetShellWindow()` is null (or `--shell`), companion
   otherwise (`--noshell`). Every shell-only service sits behind it; nothing else branches on Explorer.
2. **Mode-agnostic services first** (useful in both modes, so shell mode later costs little): own fullscreen
   detection next to the shell's signals, tray host answering icon-rect/AppBar calls, notification banners
   for tray balloons, the desktop window as a component (on only in shell mode).
3. **Shell-only services**: `SetShellWindow`/`SetTaskmanWindow`, minimized windows hidden (`ARW_HIDE`),
   work area, desktop + wallpaper, startup runner, Win+ hotkeys, ready event, hide Explorer-only UI.
4. **Switching**: Settings writes or deletes HKCU `Winlogon\Shell`, then asks to sign out; never kills
   Explorer live. Way back: crash counter, "Restart with Explorer" in the Apple menu, Task Manager → Run
   `explorer.exe`, `aroot --restore-shell`.
5. **Default stays companion**: Settings, Store apps and toasts keep working. Shell mode is an
   experimental "Lite" mode for when Arfa wants the leanest system.

## Desktop (implementation, `src/ui/desktop/`, glue `src/app/desktop_glue.rs`)
Runs only in shell mode (`desktop_glue::shell_mode()`, wired to the core's flag); in companion mode nothing is made
and Explorer's desktop stays.
- **Windows**: per monitor a plain (non-layered) top-level window `arootDesktop` over the monitor minus its last row,
  and a one-row window `arootDesktopEdge` for that row, so no single window of ours covers a monitor (as the
  second-screen covers in `app/blank.rs`). Both classes count as the desktop everywhere
  (`sysinfo::is_desktop_class`: Finder menus, widgets in full colour, the menu bar's fill, the Dock's overlap check);
  a fullscreen detector should leave them out. They stay at the bottom of the window order
  (`WM_WINDOWPOSCHANGING` drops every raise, a click included); the widgets go right above them
  (`desk` calls `desktop::sink()` after moving to the bottom). A click activates the desktop and posts `DT_FRONT`
  (the foreground hook skips our own process).
- **Wallpaper**: `IDesktopWallpaper` per monitor (file, position, background colour), else the registry
  (`WallpaperStyle`, `TileWallpaper`, `SPI_GETDESKWALLPAPER`, then `TranscodedWallpaper`). Laid out like Windows
  (fill / fit / stretch / centre / tile / span over all monitors; `wall::dest` is unit-tested), decoded with WIC
  once per change at the monitor's size (only the visible part) on a short-lived thread; `WM_SETTINGCHANGE`
  (`SPI_SETDESKWALLPAPER`), `WM_SYSCOLORCHANGE` and display changes ask again, and nothing is decoded when the key
  (files, dates, fit, colour, monitors) is unchanged.
- **Icons** (Settings `desktop_icons`, primary monitor only): the user's and the Public Desktop folders, hidden and
  system files left out, names as Explorer shows them, by name. Grid from the top right (column 0 = right edge),
  cells of 104 × 106 DIP, 64 DIP icons from the Dock's icon workers, a 12 DIP white label with a soft shadow, two
  lines with an ellipsis. Cells under a widget are skipped. Selection: a dark rounded backdrop behind the icon and
  the label on an accent plate (grey while an app is in front); rubber band; Ctrl/Shift add. Double-click or Return
  opens (`ShellExecuteExW` on a worker; folders open in File Explorer with their path), Delete → Recycle Bin
  (`shell::file_op`), F2 renames in a native edit field (the hidden extension stays), Ctrl+A, arrows,
  Ctrl+Shift+N new folder. Dragging moves the selection to the cells under it (a taken cell: the nearest free one),
  saved in `%APPDATA%\aroot\desktop.txt` as cells, so places survive scale and resolution changes (a cell that does
  not fit is kept for when it fits again).
- **Folder watching**: a thread blocks in `WaitForMultipleObjects` on `FindFirstChangeNotificationW` for both folders
  (names, folders, attributes), lets a burst settle for 250 ms and posts one message; the folders are then read on a
  short-lived thread. No polling, no timers.
- **Right-click**: Aroot's own menu, never shell extensions. On items: Open, Move to Trash, Get Info
  (`SHObjectProperties`, in a helper process: [[ADR-030 Taskbar guard and helper processes]]), Rename, Show in File Explorer (`explorer.exe /select,<path>`). On the desktop: New Folder,
  Get Info (the Desktop folder), Change Wallpaper… (Settings > Appearance, the macOS look), Edit Widgets…, Clean Up.
- **Show Desktop**: Win+D is the app's (`App::show_desktop`, `app/shell_glue.rs`): it minimizes the Dock's shown
  windows, listed games left alone, and Win+D again restores the ones still minimized, the old front window last.
  The desktop component has no Show Desktop of its own.
- **Game mode / `--ui-hide`**: hidden, nothing drawn; a wallpaper or folder change meanwhile is looked at when it
  shows again.
- Check by eye: `aroot --desktop-render <dir>` ([[Configuration]]).

### Wiring for the shell-mode core
- `src/app/desktop_glue.rs`: `shell_mode()` returns `crate::shell::is_shell()`; `announce_desktop(h)` calls
  `set_desktop_hwnd(h)` (`desktop::primary_hwnd()`, for `SetShellWindow`; `None` when the desktop closes).
- Win+D: `App::show_desktop` (see Show Desktop above).
- Fullscreen detection: skip windows of class `arootDesktop` / `arootDesktopEdge` (`sysinfo::is_desktop_class`), or
  `desktop::owns(h)`.

## Own fullscreen detection (both modes, `system/fullscreen.rs`)
Game mode no longer needs the shell to say a window is fullscreen. The rule: the front window (not ours, not the
desktop or shell, not cloaked, not minimized) **fills its monitor**: its window rect, or its DWM frame bounds when
the rect falls short (DPI-virtualised windows), covers the monitor to within 1 px. A maximized window counts only
without a caption and only exactly on the Dock's monitor (frameless Electron apps are not games). What it is then
(game or fullscreen app) is still [[ADR-017 Fullscreen apps vs games]]'s call.
- **Events only**, never polled: foreground change, the front app's own `LOCATIONCHANGE` (the per-process hook
  that was already there, on by default; in shell mode always), cloak/hide of the game window, shell hook
  `HSHELL_FULLSCREENENTER/EXIT` (0x35/0x36) and display changes (one check 500 ms later). No process handle is
  opened (names come from the Toolhelp snapshot as before).
- **Companion mode**: `ABN_FULLSCREENAPP` and `SHQueryUserNotificationState` stay inputs; the detector only adds
  the cases the shell misses: a front window that fills its monitor without a report (F11, a game that goes
  borderless after its splash screen), and a game left fullscreen on another monitor while the front window is on a
  different one or is Aroot's own ([[ADR-018 Fullscreen report needs a window]] did the same with the shell's
  report only).
- **Shell mode**: the same code is the only input; `HSHELL_FULLSCREENENTER/EXIT` count like the shell's report.
- In game mode the location hook is off (0 CPU): a game that leaves fullscreen without a focus change keeps
  Aroot hidden until the next focus change (the safe direction).

## Notifications (both modes, `ui/notify/`, `app/notify_glue.rs`)
- **Banners**: Aroot's own glass windows at the top right under the menu bar (16 pt from the edge, 8 pt below the
  bar, 344 pt wide, 22 pt corners), newest on top, at most three. They slide in from the right (Reduce Motion: a
  fade), leave after 5 s, stay while the pointer rests on them, go with a swipe to the right (kept in the list) or
  with the close button that appears on hover (cleared). Never activated, never in Alt+Tab.
- **What arrives**: tray balloons (`NIF_INFO`, read by the tray host; shell mode always, companion mode only with
  `tray_banners`, and then Explorer gets the icon without the balloon so it does not show twice), the vault's
  dates that are today (once a day, kept in `notified-day.txt`), and `aroot --notify`. Windows toasts are not
  balloons and are not seen (shell mode loses them, see the table above).
- **Tray apps hear only what the user did**: a click posts `NIN_BALLOONUSERCLICK` to the icon's window, the close
  button or Clear posts `NIN_BALLOONTIMEOUT`. A banner that leaves by itself or is swiped away tells the app
  nothing (it stays in the Notification Center), and `NIN_BALLOONSHOW`/`NIN_BALLOONHIDE` are never sent: Aroot
  never messages a tray app without a user action ([[ADR-009 Tray host]]).
- **Notification Center**: the status-panel kind `Notifications` under the clock, sliding in from the screen's
  right edge: Clear All, upcoming dates, today's notifications by app (three newest each, "N more"), a clear
  button per app; next to Explorer a *Windows Notifications…* row opens Windows' own (the toasts). Keyboard: Tab or
  arrows, Space/Return, Esc. Opened from the Calendar panel's *Notifications…* row, `aroot --panel
  notifications`, and `App::open_notification_center()` (for the shell-mode core's Win+N).
- **Quiet**: Focus on (asked once per burst through `FocusSessionManager`, never polled) or game mode → no
  banner, only the list. In game mode every banner window is destroyed with its timer at once; nothing is
  created and no timer runs while nothing shows.
- **Mode seam**: `notify::shell_mode()` guesses shell mode from `GetShellWindow()` at start until the shell-mode
  core calls `notify::set_shell_mode(crate::shell::is_shell())` once (one line in `App::new`).
