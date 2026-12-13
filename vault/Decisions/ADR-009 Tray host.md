---
tags: [adr]
status: accepted
date: 2026-12-01
---
# ADR-009 Tray host

## Context
`hide_taskbar=true` (the default) auto-hides the taskbar and `SW_HIDE`s every `Shell_TrayWnd`
(`shell.rs:100-121`). Tray icons (Discord, Steam, OneDrive, VPN, antivirus, Safely Remove Hardware), the hidden-icons
overflow, Win+B, the input-language indicator and the camera/mic privacy indicators are therefore unreachable while
Aroot runs. On macOS the same role is played by menu bar extras ([[HIG Menu Bar and Menus]] A7, D7).

## Options
1. **Own tray host** (the approach of Cairo Shell / RetroBar / ManagedShell). Aroot creates a window of class
   `Shell_TrayWnd` above Explorer's, broadcasts `TaskbarCreated` so apps re-add their icons to it, handles
   `Shell_NotifyIcon` traffic (`WM_COPYDATA`), and forwards clicks to each app's callback message
   (`NOTIFYICON_VERSION_4`, `AllowSetForegroundWindow` first). **Every other message, especially `ABM_*`, is
   forwarded unchanged and synchronously to Explorer's real `Shell_TrayWnd`.**
2. **UI Automation on Explorer's tray.** Intercepts nothing, but Windows 11's tray is XAML, may expose nothing while
   hidden, gives names but no icon images, and breaks between builds.
3. **Stopgap:** a bar item that shows the taskbar briefly and sends Win+B.

## Safety review ([[Game and Anti-cheat Safety]])
- Option 1 is plain user-mode messaging: no injection, no hooks, no process handles. Apps push data to us.
- Risks: anti-cheat and launcher tray apps send their icons through Aroot (we only message them when the user
  clicks); games that query `Shell_TrayWnd` for taskbar state must get Explorer's exact answers (forwarding must be
  complete); Aroot's own `FindWindowW("Shell_TrayWnd")` (`shell.rs:97`) must skip our window by PID.
- Staying first in z-order must be event-driven, not a timer (rule 6).
- If Aroot crashes, Explorer must still be correct: forwarding means Explorer always has the full state, and the
  crash handler destroys our window and re-broadcasts `TaskbarCreated`.
- Needs a real Valorant/Vanguard session before it ships.

## Decision (accepted 2026-12-01, Arfa: "kerjakan semua fitur yang belum ada")
Option 1, built in `src/system/tray.rs`, behind `tray_host` (default **on**; it only runs while `hide_taskbar` is
on and the menu bar exists).
- Own thread, hidden `Shell_TrayWnd` window kept first in z-order (re-asserted on foreground changes, never a timer).
  Raising our window is not enough: Explorer's taskbar lives in a higher z-order band, so (like ManagedShell)
  Explorer's tray window is sent to `HWND_BOTTOM` while Aroot runs and made topmost again by `restore_taskbar`.
  Found 2026-12-01: before this, `FindWindow("Shell_TrayWnd")` still returned Explorer's window and most apps
  (Discord, Wallpaper Engine…) registered with Explorer instead of us. When the place is taken back, apps are asked
  to re-add their icons (`TaskbarCreated`, at most every 10 s).
- Every message is forwarded unchanged and synchronously to Explorer's tray (`SendMessageTimeout`, 4 s,
  `SMTO_ABORTIFHUNG`); `WM_COPYDATA` type 1 (icons) is also parsed, everything else only forwarded.
- Icons are copied to pixels on arrival; exe names come from a Toolhelp snapshot (no process handle).
- Shown in the menu bar: icons the user pinned, or that Windows shows on its taskbar (`IsPromoted` in
  `HKCU\Control Panel\NotifyIconSettings`), unless the user took them out. The rest (and shown icons that don't
  fit) wait behind a « / » **chevron in the bar** (macOS 27, `src/ui/bar.rs`, replaces the old ⌄ strip under the
  bar): « lays them out in the bar left of it, » folds them back into it (≈250 ms ease-out, they converge on the
  chevron and fade in the second half; app menus give way while they are out). Click = the app's click, a second
  click within the double-click time = its double click (most tray apps open on that), right click = its own
  menu, Ctrl+click = pin; right click on the chevron opens the *Show in Menu Bar* checklist. They fold away when
  another app comes to the front (not for the menu a right click opened) or after a double click. Icons with no
  callback message (only ever seen modified) are left out: a click could never reach them.
- Explorer restart: our window takes the first place back and re-broadcasts `TaskbarCreated` 2 s later (loop guard:
  our own broadcast is ignored for 4 s, by the app too).
- Aroot's own `FindWindow("Shell_TrayWnd")` calls skip our window by PID (`shell.rs`).

**Still open:** a real Valorant/Vanguard session with the tray host on (vgtray's icon passes through us; we only
forward it and message it after a click).

## Update 2026-12-02: Aroot's own AppBars
With our window first, Aroot's own `SHAppBarMessage` calls stay in-process and shell32 passes the answer block as
an in-process value, which Explorer can't open: the menu bar silently stopped reserving its space. `forward_own_appbar`
re-shares that block into Explorer (`SHAllocShared`), forwards, and copies the answer back. Other apps' AppBar
traffic is forwarded unchanged as before. See [[Menu Bar over Windows]].
