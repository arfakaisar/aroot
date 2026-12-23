---
tags: [architecture, shell]
---
# One Aroot: the whole visible shell over a hidden Explorer (analysis, 2026-12-13)

Arfa wants one Aroot, not two modes, and no lost features: Store apps, the Settings app and notifications must
keep working, and everything visible should look like macOS. Replacing Explorer ([[Shell Mode]]) loses Store/UWP
apps, the Settings app and toasts on Windows Home, so it can't be the product. Decision: [[ADR-023 One Aroot over a hidden Explorer]].

## The idea
Explorer keeps running as the **engine** (UWP activation, the immersive shell, the Settings app, toasts, Snap,
virtual desktops), but none of its UI is seen. Aroot draws every surface the user looks at, and takes over the
shortcuts and notifications through settings Explorer itself honours. No injection, no hooks, nothing patched.

## Surface by surface (build 26300, Home)
| Surface | How Aroot takes it | Result |
|---|---|---|
| Taskbar | auto-hide + hidden (today) | gone |
| Start menu, lone Win key | `RegisterHotKey(MOD_WIN, VK_LWIN)` registers and `WM_HOTKEY` arrives, **but Start/Search still opens** (live test 2026-12-13) | Win stays Windows' Start; Spotlight on Win+S/Q (takeover) and Ctrl+Space. `win_key_spotlight` stays off |
| Ctrl+Esc | Explorer's private shell hotkey (twinui), only reachable by injection | stays Start |
| Win+letters (D, E, R, S, A, N, X…) | `DisabledHotkeys` (HKCU, read by Explorer at start) frees the taskbar's chords; then `RegisterHotKey` | Win+S/D/Q/T Aroot's after a sign-out (live 2026-12-13). Win+A and Win+N are not in the taskbar's list: they stay Windows' without the two parts below |
| Win+A (Quick Settings) | Takeover part `takeover_quick_settings` (default **off**, config.ini only): per-user policy HKCU `Software\Policies\Microsoft\Windows\Explorer` `DisableControlCenter=1`, backed up; live after a sign-out | Aroot's Control Center (to test live) |
| Win+N (Notification Center, calendar flyout) | Takeover part `takeover_notification_center` (default **off**): same key, `DisableNotificationCenter=1`. Refused while `notify_takeover` is on (Windows may stop keeping the toasts the listener reads) until proven safe | Aroot's Notification Center (to test live) |
| Win+Tab, Win+Ctrl+arrows, Snap | twinui's; probably not freed | Windows' own (Mission Control on Ctrl+↑ shows the same desktops and presses Win+Ctrl+arrow itself) |
| Alt+Tab | Explorer's; no setting frees it on 24H2+ | Windows' switcher stays; Aroot's on Alt+\` |
| Desktop | `HideIcons=1` (already set here) + Aroot's own desktop (`src/ui/desktop/`) in companion mode when `desktop_icons=true`: one layered see-through window per display (alpha 1/255 so clicks land on it), `HWND_BOTTOM` = right above Explorer's desktop and under the widgets, z-order kept in `WM_WINDOWPOSCHANGING` (no polling); Show Desktop raises it under the widgets; hidden in game mode / fullscreen like the widgets; off = no window at all (Explorer's desktop and right-click as they are) | **Built 2026-12-13** (rendered, unit-tested, not yet seen live): Finder-like icons, Aroot's right-click menu, drag/rename/double-click; wallpaper still Windows' (not decoded or drawn in companion) |
| Notifications | Package identity for aroot.exe (sparse package, `AllowExternalContent`) → `UserNotificationListener` reads every toast; per-app `ShowBanner=0` keeps Windows' banners away while toasts stay in the list | every app's notification as an Aroot banner + Aroot Notification Center; a toast's own buttons can't be pressed from ours (click opens the app) |
| Search, Widgets | Aroot's panels replace them; policies (`DisableSearch`, `AllowNewsAndInterests`) only after testing | Windows' versions never shown |
| Settings app | can't be themed (own process) and `ms-settings:` is reserved | **Aroot System Settings** (below); Windows Settings only for what has no API |
| Other apps' windows | DWM attributes ([[ADR-021 Window style via DWM attributes]]) | macOS-like chrome; caption buttons stay |
| Copilot key | `SetCopilotHardwareKey` = Aroot's AUMID (needs the identity) | to test |

What stays out of reach (would need injection): Ctrl+Esc, Alt+Tab, Explorer's internal UI, other apps' caption
buttons, the Settings app's look, setting default apps (blocked by Windows even for admins).

## Implementation: Take over Windows (step 2, built 2026-12-13)
- `src/shell/takeover.rs`: the switch. States **Off** → **Pending** (values written, Explorer still runs with the
  old ones) → **On** (Explorer started with them) and back; Pending also covers "off again, Explorer still has the
  letters freed". On = a freed letter registers (probe: `RegisterHotKey` + release at once), or the running Aroot
  holds them (process flag + a named event `Local\aroot.TakeoverHeld` for other `aroot.exe` processes).
- Values: HKCU `Explorer\Advanced\DisabledHotkeys` = the user's own characters + `SDANQT` (each once, ≤ 22).
  Backup `%APPDATA%\aroot\takeover-backup.json` (old value present or missing, plus `HideIcons`, `TaskbarDa`,
  `ShowTaskViewButton` recorded, never written) via the macOS look's registry helpers (`system::look`). Off
  writes the old value back with its type, or deletes it. `NoWinKeys` and HKLM are never written.
- Parts (`takeover::Part`, `select_parts`): Quick Settings (`DisableControlCenter=1`, A) and Notification Center
  (`DisableNotificationCenter=1`, N) under HKCU `Software\Policies\Microsoft\Windows\Explorer`. Each old value goes
  into the same backup (`"policies"`, version 2) before it is written, the key into `"created"` when Aroot made it
  (deleted again on restore when empty). A version-1 backup (no parts) still restores, and turning the switch on
  again adds the parts to it. Changing a part, or `notify_takeover` turning on (the Notification Center part is
  refused then, logged), writes or restores just that value (`App::takeover_parts_changed`; getter/setter
  `App::takeover_part` / `App::set_takeover_part` for a Settings row). Per part state: written / pending sign-out /
  live (Win+<letter> free or held: per-letter events `Local\aroot.TakeoverHeld.<letter>`), in `--takeover status`.
- Letters, decided from what Aroot really does better: S/Q Spotlight, D Show Desktop, A Control Center, N
  Notification Center, T Dock focus. Left to Explorer: E (Aroot's Win+E would open the same File Explorer), R
  (Spotlight's `>` runs in a terminal: not the Run box's `shell:`/`%temp%`/`msconfig`), X, I, digits.
- Hotkeys: `shell::hotkeys::register_companion` (same ids and `WinKey` actions as shell mode) at start, with every
  re-registration, and 2 s after `TaskbarCreated`; a chord Explorer still holds is logged once and left to it; the
  fallbacks (Ctrl+Space, Ctrl+↑, Alt+\`) stay. Released in game mode. Lone Win behind `win_key_spotlight` (default
  off) with the shell-mode release check.
- Switch paths: config.ini `takeover=` (the registry follows it at start), `aroot --takeover on|off|status`
  (through the running instance when there is one), `App::set_takeover` for the coming Settings row,
  `--restore-shell` and `scripts\uninstall.ps1` turn it off. After a change that Explorer has not seen yet: the
  *Sign out to finish* alert (Later / Sign Out); sign-out only on the click.
- At start (`takeover::at_start`): config.ini and the registry are compared, and a policy value an earlier restore could
  not put back (the backup still lists it while the switch is off) is tried again. Never with a UAC prompt: what needs
  one waits for a change in Settings. A value that is already as it was before counts as restored.
- A change runs on a worker; its end is reported once in every case, also when the thread could not start
  (`Ended` in `app/shell_glue.rs`), so the count of running changes is always right again.
- Checks: `aroot --takeover-probe` (which chords are free now), unit tests on a temporary key
  `HKCU\Software\Aroot-test\…`; live steps in [[Testing Checklist]] › Take over Windows.

## Aroot System Settings
One macOS-style window (sidebar, search, grouped panes) that merges Aroot's own settings with Windows':
Wi‑Fi, Bluetooth, Network, VPN, Battery, General (About, Software Update, Storage, Apps, Login Items, Language &
Region, Date & Time, Sharing), Accessibility, Appearance, Control Center, Desktop & Dock, Displays, Menu Bar,
Spotlight, Wallpaper, Notifications, Sound, Focus, Lock Screen, Privacy & Security, Users & Groups, Games,
Keyboard, Mouse, Trackpad, Printers. Documented APIs cover most panes per user; admin-only actions (DNS, clock,
installing updates, device-wide privacy, users) go through a one-shot elevated `aroot --admin <verb>` with a
fixed verb list (the macOS padlock). Rows with no API open the matching `ms-settings:` page with a ↗ mark.
Live without polling (change notifications, only while the window is open).

Found on the way: Focus on/off in Control Center calls `TryStartFocusSession`/`DeactivateFocus`, which are
Limited Access Features (need a Microsoft token) → reading stays, switching goes to Windows' page. Wi‑Fi scans
need the location consent since 24H2 → an empty state that says so.

## Implementation: the padlock, VPN, Users & Groups (built 2026-12-13)
- `src/system/admin.rs`: `aroot --admin <verb> <args>` (verbs in [[Configuration]]). `parse` accepts only the fixed
  verbs with checked arguments (LUID digits, on/off, allow/deny, the three devices, ≤ 4 unicast IP addresses);
  `cli` refuses when not elevated, runs, logs, exits. The UI side, `start`, runs `ShellExecuteExW` (`runas`, no
  window) on a worker, waits for the helper (`WaitForSingleObject`, no polling), maps the exit code (`Done`:
  Ok, Updates {count, reboot}, Cancelled = ERROR_CANCELLED 1223, Failed) and posts `WM_APP_SETTINGS_DATA`; the
  pane then reads its values again on the slow worker. Nothing elevated stays running.
- Reads (no elevation): `prefs::time_auto`, `time_server`, `device_access`, `natural_scroll` (HID mice via SetupAPI
  `DIGCF_PRESENT`, `Device Parameters\FlipFlopWheel`), adapters' LUID and manual DNS (`GetInterfaceDnsSettings`).
- Rows: `Row::locked()` / `panes::padlock` (lock glyph, spinner, note; other padlock controls disabled while one
  runs). Manual DNS reuses the inline field (plain text, address characters only; Return = Apply, Esc = Cancel).
- VPN (`src/system/vpn.rs`): `RasEnumEntriesW` (all users' and this user's phonebook), `RasEnumConnectionsW`,
  Connect = `RasGetEntryDialParamsW` + synchronous `RasDialW` on a worker, Disconnect = `RasHangUpW`; status follows
  `RasConnectionNotificationW` (one thread blocked on the event and a stop event) only while the pane is open.
- Users & Groups (`src/system/users.rs`, read only): `NetUserEnum` level 20 (enabled normal accounts),
  administrators via `NetLocalGroupGetMembers` on the group named by SID S-1-5-32-544, the signed-in user first.
  The account picture is not drawn yet (a person symbol; “Picture and account info” ↗ `ms-settings:yourinfo`).
- Live steps: [[Testing Checklist]] › System Settings padlock, VPN, Users & Groups.

## Cost
Explorer as a hidden engine ≈ 300 MB working set (measured here: explorer 172, StartMenuExperienceHost 47,
SearchHost 16, ShellHost 8, sihost 22 MB). The admin policies can trim Search/Widgets ([[Windows Tuning]]).

## Order
1. Tests on this PC (need sign-outs and key presses by Arfa): lone Win, `DisabledHotkeys` letters, `NoWinKeys`.
   **Done 2026-12-13:** the letters work after one sign-out (Win+S/D/Q/T answered by Aroot); the lone Win key opens
   Start even when registered, so `win_key_spotlight` stays off; Win+A / Win+N need the policy parts (step 2).
2. "Take over Windows" switch: backup → HKCU values → sign out once; Restore puts everything back. Built (see
   Implementation above); the Settings row is wired; the live test is next.
3. Notification takeover: sparse package + listener + `ShowBanner` (built: [[Notification Takeover]]; the identity
   goes to a small helper exe, not aroot.exe, and needs one UAC prompt while the package is self-signed).
4. System Settings window (sidebar rewrite), pane by pane. **Built 2026-12-13** (`src/ui/settings/`), every pane
   above; the padlock (elevated helper), VPN and Users & Groups followed the same day (below).
5. Shell mode leaves the Settings UI (kept behind `--shell` for experiments). **Done 2026-12-13.**
6. "Optimize Windows": Settings › Performance, reversible HKCU/HKLM tweaks with exact backup, machine ones in one
   elevated `aroot --tune` run (built: [[Windows Tuning]]; the live test is next).

## Status (2026-12-13, end of day)
Built and running on Arfa's PC; what is proven live and what still needs a live test.

| Part | Live state | Still to test |
|---|---|---|
| Take over Windows (letters) | On; Win+S/D/Q/T answered by Aroot after sign-out | – |
| Quick Settings part (`DisableControlCenter`) | **Tested, rejected on build 26300:** after a restart the policy removed Quick Settings but Explorer kept Win+A registered, so Win+A did nothing. Default now off; the policy was removed again | – (Win+A stays Windows'; Aroot's Control Center opens from the menu bar) |
| Notification Center part | Off (refused while the notification takeover is on) | Whether the listener survives `DisableNotificationCenter` |
| Notification takeover | Live: background task in the package, toasts arrive as Aroot banners | Banner click opens the app for several apps |
| Liquid Glass full-screen-dirty skip | Live: 0.000–0.016 s / 10 s with a busy terminal (was ≈ 0.4) | Glass follows a window dragged under it |
| Padlock rows (`--admin`) | Built | Each action once, one declined UAC each; DNS list with commas; update install |
| VPN, Users & Groups panes | Built (off-screen renders checked) | VPN connect/disconnect with a saved entry |
| Optimize Windows (`--tune`, Performance pane) | Built; nothing applied yet | Apply 1–2 user tweaks, one machine run, Restore Windows Defaults, uninstaller step |
| Login Items toggles | Built | Matches Task Manager's Startup apps |

Next ideas from Arfa: more changes to come after this save; the live tests above come first.
