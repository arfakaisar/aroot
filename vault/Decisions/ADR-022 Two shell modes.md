---
tags: [adr]
status: superseded
date: 2026-12-13
---
# ADR-022 Two shell modes

> Superseded by [[ADR-023 One Aroot over a hidden Explorer]] (2026-12-13): one mode over a hidden Explorer;
> shell mode stays only as the developer flag `--shell`.

## Context
Arfa wants Windows itself to become a leaner, macOS-like system, and asked for the route that keeps
future changes open. Injection, explorer patching and visual-style patching stay out
([[Game and Anti-cheat Safety]]). Making Aroot the Windows shell (HKCU `Winlogon\Shell`) is documented
and needs no injection, but on Windows Home the Settings app, Store/UWP apps and toast notifications stop
working without Explorer ([[Shell Mode]]).

## Decision
Aroot runs in one of two modes, chosen once at start:
- **Companion** (default): beside Explorer, as today.
- **Shell** (experimental, opt-in in Settings): Aroot is the user's shell; Explorer only opens folder windows.

Services that help both modes are built mode-agnostic first: own fullscreen detection next to the
shell's signals, a tray host that answers icon-rect and AppBar calls itself, banners for tray balloons,
and a desktop window component. Shell-only services sit behind one mode flag: shell/taskman window,
hidden minimized windows, work area, desktop and wallpaper, startup runner, Win+ hotkeys, ready event,
and hiding UI that needs Explorer.

Switching writes or deletes HKCU `Winlogon\Shell` and asks to sign out. Explorer is never killed live.
A crash counter restores Explorer after repeated failed starts. Other ways back: a menu item,
`aroot --restore-shell`, and Task Manager → Run `explorer.exe`.

## Consequences
- Adding a shell feature means writing it once; it runs in companion mode where Windows allows.
- Shell mode loses the Settings app, Store/UWP apps and toasts on Home editions. The Settings
  entry says so before switching.
- Game mode must not depend on `ABN_FULLSCREENAPP` alone; own detection comes first (safety rule 4).
- More code to test in two modes; the Testing Checklist gets a shell-mode section.
- Status stays **proposed** until Arfa has tried shell mode on his PC.

## Implementation notes (2026-12-13, built, not yet run as the shell)
Code: `src/shell/` (mode, Winlogon value, crash counter, services, startup runner, Win+ keys, tray answers,
`--shell-dry`) and `src/app/shell_glue.rs`; the rest of the app only asks `crate::shell::is_shell()`.
- **Detection** (`shell::decide`): Shell only when `GetShellWindow()` is null, no other process owns a
  `Shell_TrayWnd` / `Progman`, *and* Winlogon does not name Explorer for this user. The last check keeps a
  companion-mode Aroot that starts while Explorer restarts after a crash from taking over the session.
  `--shell` / `--noshell` override it; detection runs after the single-instance handover.
- **Shell services**: `SetShellWindow` / `SetTaskmanWindow` (user32, by name) on a hidden window of ours until
  the desktop window component calls `crate::shell::set_desktop_hwnd`; `SC_TASKLIST` sent to the taskman window
  opens Spotlight. Minimized windows get `ARW_HIDE` (the old arrangement is put back on quit).
  `ShellDesktopSwitchEvent` is set once the windows are up (same idea as ManagedShell, own code).
- **Work area**: `SPI_SETWORKAREA` on the primary monitor only (the bar and Dock live there; other displays with a bar of
  their own lose its height, [[ADR-028 Menu bar on every display]]): menu bar height
  on top; the Dock's height only in `dock_mode=always`, same as the AppBar reservation in companion mode
  (Smart and Autohide reserve nothing). Recomputed with every AppBar placement (layout, display change, Dock
  mode). Each reserve is capped at a third of the monitor. Reset to the full monitor on quit.
- **Tray host**: runs in shell mode whatever `hide_taskbar` says. `Shell_TrayWnd` takes the menu bar's rect.
  `Shell_NotifyIconGetRect` (copy-data 3) gets the icon's rect in the bar (the tray area when the icon is in
  the overflow). AppBar copy-data 0 gets minimal answers: NEW/REMOVE/QUERYPOS/SETPOS/ACTIVATE/SETSTATE → TRUE,
  GETSTATE → always-on-top, GETAUTOHIDEBAR → none. **GETTASKBARPOS returns FALSE**: answering means writing
  into the caller's shared memory (`SHLockShared` opens the caller's process), which rule 3 forbids. The
  QUERYPOS/SETPOS rect is left as the app proposed (no AppBars of other apps are stacked yet).
- **SysTray SSO skipped**: the volume / network / battery icons come from Aroot's own Control Center; loading
  `stobject.dll` handlers in our process is the kind of foreign code the safety note keeps out.
- **Startup runner**: once per logon (volatile `HKCU\Software\aroot\Volatile\StartupLogon` = logon LUID), 3 s
  after ready, on a background-mode thread, 400 ms apart, `ShellExecuteExW` without keeping process handles.
  HKLM Run, HKLM Run (WOW6432Node), HKCU Run, HKCU RunOnce (deleted before running), both Startup folders.
  HKLM RunOnce is skipped (needs admin; Explorer runs it elevated). StartupApproved `Run`, `Run32`,
  `StartupFolder` in HKCU and HKLM: an odd first byte = turned off in Task Manager. Listed games and Aroot
  itself never start. Not when Aroot restarts itself (`--restarted`), not while a game is in front, not when
  another shell runs (`--shell` tests).
- **Win+ keys**: `RegisterHotKey` with `MOD_WIN | MOD_NOREPEAT` (no hook), shell mode only, released in game
  mode. The lone Win key is registered like Cairo (`MOD_WIN` + `VK_LWIN`/`VK_RWIN`); the release is caught with
  a 50 ms one-shot check that runs only while Win is held (5 s cap), so idle stays at 0 %.
- **Explorer-only UI**: `ms-settings:` opens Aroot Settings, `ms-windows-store:` is refused and the Store item
  greyed out, a bare `explorer.exe` always gets the user folder (without a path it would try to become the
  shell), Quick Settings / Notification flyout placement is off.
- **Switch**: Settings › General › Windows shell. The value is the installed exe
  (`%LOCALAPPDATA%\Programs\aroot\aroot.exe`, quoted), so the switch is greyed out without an install. The
  sign-out question is an Aroot alert without countdown (*Later* / *Sign Out Now*, the Restart / Shut Down alert of [[ADR-010 Force Quit]]).
- **Ways back**: Apple menu *Restart with Explorer…* (removes the value, quits, Explorer starts after our shell
  window is gone, a new Aroot starts beside it with `--noshell`); *Quit Aroot* in shell mode also leaves Explorer
  running; `aroot --restore-shell` (uninstall runs it); Task Manager → Run `explorer.exe`; crash counter
  (`shell_starts.txt`: 3 starts that did not reach ready + 60 s → value removed and Explorer started). A panic
  or crash in shell mode starts `aroot --explorer-after <pid>`, which starts Explorer once the crashed process
  is gone; `--quit` from scripts and Aroot's own restart do not start Explorer.
- `aroot --shell-dry` (dev builds) prints every decision above for the current PC without changing anything.
