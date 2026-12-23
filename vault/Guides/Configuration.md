---
tags: [guide]
---
# Configuration

File: `%APPDATA%\aroot\config.ini` (plain `key=value`, `#` comments). Most keys are set in the **Settings window**
(logo menu → *Aroot Settings…*, or *Dock Settings…* in the dock's menu): every control applies at once. The file
itself opens from Settings → Workflow → *All Aroot settings*; after editing it by hand use *Reload Aroot* (hold Alt
on *Aroot Settings…*). Until then an edit stays in the file also when Aroot saves something else: only a key changed in both
places takes Aroot's value.

| Key | Default | Meaning |
|---|---|---|
| `icon_size` | 54 | dock icon size (DIP), 24–128 (was 48; an existing config.ini keeps its value) |
| `magnification` | 1.75 | hover magnification, 1.0 = off |
| `squircle_icons` | true | uniform icons: every app icon on the same squircle tile (a filled square icon is clipped to it, any other icon sits at 78 % on a neutral tile); false = icons as Windows draws them |
| `icon_style` | default | app icon style on the tiles (Dock, Spotlight, app switcher): `default` (white tile; dark tile in Dark mode), `dark` (dark tile, icon dimmed), `clear` (glass tile, grey icon), `tinted` (icon in the accent colour on dark glass). Settings > Appearance > Icon style |
| `glass_tint` | 0.25 | Liquid Glass, Clear 0 … Tinted 1: every glass follows it (text surfaces between fill 0.35 and 0.60, [[HIG Visual System]] rule 3) |
| `theme` | auto | `auto` / `dark` / `light` |
| `accent` | auto | Settings > Appearance swatches: `auto` (Multicolour) = the Windows accent, macOS blue while Windows still has its factory blue / `system` / `blue` / `purple` / `pink` / `red` / `orange` / `yellow` / `green` / `graphite`. Light swatches are drawn a little darker where white text sits on them (≥ 4.5:1) |
| `highlight` | auto | Settings > Appearance > Highlight colour: the colour behind selected text in Aroot's fields. `auto` (Automatic) = the accent colour, or `blue` / `purple` / `pink` / `red` / `orange` / `yellow` / `green` / `graphite` |
| `font` | inter | Aroot's own text: `inter` = the bundled Inter (SIL OFL 1.1), the open stand-in for SF Pro, at its Text optical size below 20 DIP and Display from 20; glyphs it lacks come from Segoe UI Variable, then Windows' font fallback (CJK, emoji) / `segoe` = Segoe UI Variable (Small/Text/Display). Loaded from memory, never installed. Settings › Appearance › *Font* (restarts Aroot) |
| `look_theme` | keep | macOS look ([[ADR-020 Windows-wide macOS look]]), used only when Apply is pressed: Windows' own `keep` / `light` / `dark` (also turns Windows transparency effects on) |
| `look_accent` | true | Apply sets Windows' accent to the Aroot swatch (Multicolour = macOS blue #007AFF) and turns accent on title bars, Start and taskbar off |
| `look_cursors` | true | Apply sets Aroot's own pointer set (`%APPDATA%\aroot\cursors\`, scheme "Aroot") |
| `look_wallpaper` | true | Apply sets Aroot's wave wallpaper (`%APPDATA%\aroot\wallpapers\`, light/dark at the primary display's resolution); it follows Windows light/dark while it is still set |
| `window_style` | false | Window style ([[ADR-021 Window style via DWM attributes]]): other apps' window frames get the choices below through DWM attributes, at once and on every new window; `false` puts back everything Aroot set. Listed games, the process that was in front when game mode began, full-screen, console and game-engine windows are never touched; nothing runs in game mode |
| `window_corners` | true | round corners (`DWMWCP_ROUND`); a window that asked for small round corners keeps them |
| `window_titlebars` | true | title bars follow Windows' app mode: dark flag in Dark mode; without a backdrop also neutral caption colours (light #F6F6F6 / text #1D1D1F, dark #202020 / text #E5E5E7), never the accent |
| `window_border` | hairline | `hairline` (#C6C6C8 light / #4A4A4D dark) / `none` (no border line) / `default` (Windows' own, not touched) |
| `window_backdrop` | off | `off` (not touched) / `mica` / `acrylic`; an app's own backdrop is kept. Shows only where the app's background lets it through |
| `traffic_lights` | true | traffic lights (close / minimize / zoom) on every eligible window (≤ 32) **in place of Windows' caption buttons, at the top right**: each on a patch of Aroot's on its own thread (a child of the window when its title bar is client area, else owned), shaped like the window's corner and coloured like its title bar (read from the screen), zoom light 12 pt from the right edge; active window coloured, others grey; the app's own title stays as it draws it, no colour of the window is changed. Never on listed games, full-screen windows, in game mode or Mission Control ([[ADR-024 Traffic lights overlay]]) |
| `traffic_lights_selfdrawn` | true | windows that draw their own title bar (Chrome, Edge, Electron, Discord, WinUI, Explorer, Terminal) get the same lights over their own min / max / close (found by `WM_NCHITTEST`). false = such windows keep their own buttons ([[ADR-024 Traffic lights overlay]]) |
| (with `traffic_lights`) | — | Windows Terminal's tab row is made opaque while traffic lights are on: root `"useAcrylicInTabRow": false` in its `settings.json`, backed up in `apptitle-backup.json` (id `terminal-tabrow`) and put back when traffic lights go off or by `--restore-shell` ([[Native Title Bars]]) |
| `traffic_titlebar` | — | retired (the macOS title bar plate over native captions); ignored when read |
| `reduce_motion` | auto | `auto` follows Windows "Animation effects" / `on` / `off` (no genie, intro, bounce) |
| `menubar` | true | show the top menu bar |
| `menubar_height` | 24 | DIP (Apple HIG; config v5 moves an old 26 to 24) |
| `menubar_glass` | false | glass background instead of transparent |
| `menubar_match` | true | unibody bar: takes the colour of a maximized or snapped window that meets it, per column, when that colour matches Dark/Light mode ([[Menu Bar over Windows]]) |
| `menubar_displays` | main | `main` = the menu bar on the main display · `all` = on every display, dimmed on those not in use ([[ADR-028 Menu bar on every display]]) |
| `extras_order` | empty | the menu bar's status items from left to right: `focus`, `input`, `battery`, `wifi`, `spotlight` (empty = that order). Set by Alt + dragging an item in the bar. Unknown names are ignored, missing ones stand at their usual place |
| `live_capsule` | true | a capsule in the menu bar while a timer runs, music plays or headphones connect ([[ADR-046 Live capsule and timer]]). Off: timers still work and end with the banner and chime |
| `live_music` | true | music (artwork and title) in that capsule. Off: Aroot doesn't listen to Now Playing for the menu bar |
| `control_center` | empty | the Control Center's modules in order, comma separated ([[ADR-044 Control Center modules, players and app volumes]]). Empty = the default grid, `none` = no module. Names: `connectivity`, `focus`, `darkmode`, `mirroring`, `display`, `sound`, `nowplaying`, `nightshift`, `microphone`, `hdr`, `screenshot`, optionally with a size the module has (`:small`, `:wide`, `:large`, `:full`). Changed by Edit Controls; unknown names are kept |
| `battery_percent` | true | show % next to the battery icon |
| `logo_image` | *(empty)* | path to your own PNG for the top-left logo |
| `hide_taskbar` | true | hide the Windows taskbar while Aroot runs |
| `dock_mode` | smart | `smart` = slides away while the active window overlaps it · `always` = always visible, maximized windows stop above it · `autohide` = hidden until the pointer touches the bottom edge ([[Smart Dock]]) |
| `dock_last` | main | written by Aroot: the id of the display a Dock that follows was last called to |
| `dock_display` | follow | where the Dock is: `follow` = it moves to the display whose bottom edge the pointer rests on, and stays · `main` = only the main display · a display's id as Settings writes it, for example `ACR0A3F#5&22222222&0&UID4353 (XB271HU)` = there and nowhere else (not connected = the main display until it is back). `DISPLAY1` still works and is replaced by that display's id. Settings > Desktop & Dock > Show the Dock on ([[ADR-036 Dock on its own display]], [[ADR-038 Displays by identity, Explorer off the UI thread]]) |
| `reveal_delay_ms` | 120 | pointer dwell at the bottom edge before a hidden dock slides up; also at the top edge for the menu bar over an app in full screen, there at least 350 ms |
| `genie` | true | genie minimize/restore ([[ADR-006 Genie via DWM thumbnail strips]]) |
| `window_previews` | true | live window previews when hovering a running app |
| `dock_badges` | false | badges and progress bars on Dock icons, and apps' own buttons in window previews ([[ADR-047 App buttons in window previews]]), from what apps send the Windows taskbar; needs `tray_host` and `hide_taskbar` ([[ADR-027 Badges and progress on Dock icons]]) |
| `liquid_glass` | true | Liquid Glass: the glass refracts and lightly blurs a live copy of what is behind it ([[ADR-012 Live refraction via screen capture]]). Off = the DWM glass. While on, Aroot's glass is invisible to other apps' screen captures; use `aroot --screenshot` |
| `glass_pour` | true | Dock menus, stacks and window previews pour out of the Dock's glass and flow back into it ([[ADR-048 Glass pours out of the Dock]]). Liquid Glass only; Reduce Motion, Reduce Transparency and contrast themes keep the plain fade |
| `glass_prism` | false | coloured edge: the rim of the glass splits light like a prism ([[ADR-050 Coloured glass edge]]). Liquid Glass only; Settings > Appearance > Coloured glass edge |
| `screen_off_min` | 5 | minutes a screen other than the primary may go unused (no pointer, no front window there) before it turns black; on OLED that is off. The pointer or a window there brings it back. Not while an app keeps the display on (video) and has a window there. Time in a game, asleep or locked does not count; waking or unlocking lights every display ([[ADR-037 The lock screen is no game]]). 0 = never |
| `game_display` | any | the display games are played on ([[ADR-051 Play games on a chosen display]]): `any` = where they open, else a display's id as in `dock_display`. A game that fills another display makes the other displays go off until it is closed, and Windows moves it over. Settings ▸ Games ▸ Play games on |
| `widgets` | true | desktop widgets (like macOS: [[HIG Widgets]]): on the desktop under every window, full colour while the desktop is in front, dimmed behind apps; hidden in game mode |
| `widget` | `clock,0,0,0` · `calendar,0,0,1` · `batteries,0,0,2` | one line per widget, several of a kind allowed (40 in all): kind (`clock`, `calendar`, `month`, `batteries`, `nowplaying`, `weather`, `reminders`), monitor (0 = primary), column from the right edge, row from the top, then `medium` (Calendar, Batteries, Now Playing, Weather, Reminders), `large` (all but Clock and Now Playing) or `xlarge` (Calendar, Month) for a bigger one; a size the kind does not come in shows as the next smaller (right-click a widget for its size). After the size a sixth field can hold the widget's own options, `name=value` with a vertical bar (U+007C) between them: Clock `zone` (Windows' time zone name) and `city`; Weather `city`, `at` (latitude and longitude, 2 decimals) and `unit` (`c` / `f`); Calendar and Month `list` (a heading of the calendar note); Reminders `file` (the Markdown note): `widget=reminders,0,1,0,medium,file=C:\Notes\To do.md`. Right-click > Edit writes them. Dragging a widget rewrites its cell; Settings > Widgets adds and removes. Lines, sizes and options this version does not know (a typo, a newer Aroot) stay in the file as they are. A single empty `widget=` means none |
| `widget_style` | default | how the widgets look on the desktop: `default` (full colour, light plate; dark in Dark mode), `dark` (dark plate in Light mode too), `clear` (see-through, white content), `tinted` (a plate in the wallpaper's colour). Behind apps they all dim to the wallpaper-tinted look (`widget_dim`). Settings > Widgets > Widget style |
| `widget_dim` | auto | when the widgets dim: `auto` (while an app is in front), `always`, `never`. Settings > Widgets > Dim widgets on desktop |
| `widgets_display` | main | which display the widgets are on: `main` (the main display, like macOS), `all` (each `widget=` line's monitor number: 0 = main, then the others), or a display's id as in `dock_display` (not connected = the main display). Settings > Desktop & Dock > Show widgets on. A config.ini without this key (from before it) moves its widgets to the main display once, keeping their cells where they fit |
| `desktop_icons` | false (Arfa: a clean desktop, widgets only) | the items of the user's and the Public Desktop folders on Aroot's desktop, in shell mode ([[Shell Mode]] › Desktop, with the wallpaper) and in companion mode ([[One Aroot]]: see-through windows right above Explorer's desktop, which keeps the wallpaper; off = no Aroot desktop window, Explorer's desktop as it is). Settings > Desktop & Dock > Show desktop icons. Positions live in `%APPDATA%\aroot\desktop.txt` (one `column<TAB>row<TAB>path` line per item, columns from the right edge; dragging an icon rewrites it; *Clean Up* in the desktop's menu clears it) |
| `glass_fps` | 90 | most frames per second the liquid glass follows moving content behind it (15–90), never more than the display's refresh (a faster display: a whole fraction of it). Motion that goes on by itself behind glass nobody touches (an animated wallpaper) is followed at about 20, behind desktop widgets at about 10. Only while what is under a visible glass changes; with no change under it it drops to 4/s by itself, a still screen costs nothing, what a window hides of a widget renders nothing ([[ADR-012 Live refraction via screen capture]], amendment of 2026-12-20). Replaces `liquid_fps` (default 30), which is ignored |
| `dock_lens` | true | liquid edge: the dock's rim refracts the wallpaper (a band baked once per wallpaper / dock size / scale on the CPU, [[Liquid Glass Analysis]] item 7). Shown only while nothing but the wallpaper is under the dock: it fades out when a window overlaps the dock, while it slides, with a live wallpaper (Wallpaper Engine, Lively), a solid-colour background, Reduce Transparency, battery saver, a contrast theme or a game. Costs nothing at idle |
| `dock_compositor` | false | experiment ([[ADR-049 Dock icons in the compositor]]): Windows' compositor moves the Dock's icons instead of Aroot's own drawing. Needs `liquid_glass`; config file only |
| `max_fps` | 0 | animation frame cap; 0 = the display refresh rate. Others (30–360) become an even divisor of the refresh rate. 120 (the old default) reads as 0 |
| `eco_mode` | true | EcoQoS + low memory priority |
| `game=` | list | one per line; exe names treated as games |
| `pin=` | list | one per line; `.exe` path, `.lnk`, `aumid:<AppUserModelID>`, or a **folder** (shown as a stack: a click lists its newest files). |
| `tray_host` | true | show tray icons (notification area) in the menu bar while the taskbar is hidden ([[ADR-009 Tray host]]) |
| `tray_monochrome` | true | tray icons in the menu bar as single-colour template images in the bar's text colour (follows light/dark under it, like macOS menu bar extras); a filled icon keeps its inner mark as a cut-out. `false`: only icons that are single-colour already, colourful ones keep their colours. Settings › Control Center › *Single-colour icons* |
| `tray_banners` | false | show tray apps' balloon notifications as Aroot banners (top right, under the menu bar) instead of Windows' toasts; needs `tray_host`. Shell mode always does this (nothing else shows them). Settings › General › *Show tray notifications as banners* ([[Shell Mode]] › Notifications) |
| `notify_takeover` | false | every app's notifications (toasts) as Aroot banners and in Aroot's Notification Center, Windows' own banners off per app ([[Notification Takeover]], [[ADR-023 One Aroot over a hidden Explorer]]). Turning it on registers Aroot's package identity (one UAC prompt the first time), asks Windows for notification access (its consent prompt) and writes `ShowBanner=0` per app with a backup in `%APPDATA%\aroot\notify-backup.json`; off restores every value. Use `aroot --notify-takeover on\|off`, not a hand edit |
| `tray_pin=` | list | tray icons shown in the menu bar, in order (`exe#uid` or `exe#{guid}`); set from the tray chevron's right-click menu → *Show in Menu Bar*, the order also by Alt + dragging an icon in the bar |
| `tray_hide=` | list | tray icons Windows shows on its taskbar but the user took out of the menu bar |
| `spotlight_hotkey=` | text | Spotlight shortcut, default `ctrl+space` (config v8 moves `alt+space` to it); `off` = none |
| `mission_hotkey=` | text | Mission Control shortcut, default `ctrl+up` (like macOS; it is taken from every app while Aroot runs, editors use Ctrl+↑ too); `off` = none. Also a switch in Settings › Dock. Window › Mission Control and `aroot --mission` always open it, on every display ([[ADR-019 Mission Control overlay]], [[ADR-045 Mission Control on every display]]). In App Exposé it leads to Mission Control |
| `switcher_hotkey=` | text | App switcher (macOS Command-Tab), default `auto`: Alt+Tab where Windows lets Aroot register it, else Alt+\` (the key above Tab). While Explorer runs it keeps Alt+Tab for itself (`RegisterHotKey` refused, tested 2026-12-13), so companion mode gets Alt+\`; with Aroot as the shell Alt+Tab is free and "auto" takes it. Or a chord (`alt+tab`, ``alt+` ``, `ctrl+alt+s`, ...); `off` = none. The outcome is logged and shown in Settings › General › App switcher (Alt+Tab / Alt+\` / Off). Keys while it is open: hold the modifier; Tab or the trigger again / Shift+… / ←→ / Home End move; the key above Tab picks the app's next window (not when it is the trigger); Q quits the app (the Dock's Quit), H hides it, Esc cancels, Return or a click picks; letting go switches. A quick tap switches to the previous app without showing the panel |
| `takeover=` | bool | **Take over Windows** ([[ADR-023 One Aroot over a hidden Explorer]]), default `false`. On: Explorer leaves Win+S, D, A, N, Q, T to Aroot (HKCU `DisabledHotkeys`, backed up first); needs one sign-out each way. See *Take over Windows* below |
| `takeover_quick_settings=` | bool | Part of *Take over Windows*, default `false`: while `takeover=true`, HKCU policy `Software\Policies\Microsoft\Windows\Explorer` `DisableControlCenter=1` (backed up first; written through `--admin explorer-policy`, one UAC) removes Windows' Quick Settings. On build 26300 Explorer still holds Win+A afterwards, so the key does nothing: keep it off |
| `takeover_notification_center=` | bool | Part of *Take over Windows*, default `false`: `DisableNotificationCenter=1` (same key, backed up) removes Windows' Notification Center and calendar flyout so Win+N opens Aroot's. **Never written while `notify_takeover=true`** (logged): Windows may stop keeping the toasts the notification takeover reads |
| `win_key_spotlight=` | bool | Experimental, default `false`: the Win key alone opens Spotlight next to Explorer (`RegisterHotKey(MOD_WIN, VK_LWIN/VK_RWIN)`, acted on when Win comes up with no other key). Whether Start still opens as well is being tested |

### Shell mode ([[ADR-022 Two shell modes]])
Not a config.ini key: Settings › General › *Use Aroot as the Windows shell (Lite, experimental)* writes HKCU
`Software\Microsoft\Windows NT\CurrentVersion\Winlogon\Shell` = `"%LOCALAPPDATA%\Programs\aroot\aroot.exe"`
(the installed exe; the switch is greyed out until `scripts\install.ps1` put it there) and offers *Sign Out Now* /
*Later*. Off deletes the value (only when it points at Aroot). It applies at the next sign-in.

| Item | Meaning |
|---|---|
| mode at start | **Shell** when `GetShellWindow()` is null, no other process has a `Shell_TrayWnd` / `Progman`, and Winlogon does not start Explorer for this user; **Companion** otherwise (also right after an Explorer crash). Logged as `shell mode: …` |
| `--shell` / `--noshell` | force the mode for this run (`--shell` beside Explorer is a test only: the shell window and Win+ keys stay Explorer's, login items are not started) |
| `--restore-shell` | (every build; uninstall runs it) deletes the Winlogon value if it points at Aroot, clears the crash counter, starts `explorer.exe` if nothing is the shell |
| `--explorer-after <pid>` | internal: started by a crashing shell-mode Aroot; starts Explorer once that process is gone and nothing else became the shell |
| `--shell-dry [dir]` | (dev builds) writes `shell-dry.txt` (default `%APPDATA%\aroot\shots`): the mode this PC would get and why, the work area per monitor, every startup item with run / skip (off in Task Manager, game, Aroot itself), the Win+ keys. Changes nothing |
| `%APPDATA%\aroot\shell_starts.txt` | crash counter: shell-mode starts that did not reach ready + 60 s. A crash at count 3 removes the Winlogon value; a start that finds 3 goes back to Explorer at once (value removed, Explorer started, Aroot beside it) |
| HKCU `Software\aroot\Volatile` `StartupLogon` | volatile (gone at sign-out): the logon id the login items were started for, so an Aroot restart never starts them twice |

In shell mode: Win (alone, on release) / Win+Space / Win+S = Spotlight, Win+R = Spotlight in `>` command mode,
Win+Q = Spotlight, Win+Tab = Mission Control, Win+D = Show Desktop (again = back), Win+E = File Explorer at the user
folder, Win+A = Control Center, Win+N = notification centre (Control Center until there is one), Win+I = Aroot
Settings, Win+T = keyboard focus in the Dock. `ms-settings:`
links (System Settings…, Spotlight's settings results, panel links) open Aroot Settings; the Microsoft Store item is
greyed out; `explorer.exe` always gets a folder. Apple menu: *Restart with Explorer…* and *Quit Aroot* (Explorer
takes over the session).

### Take over Windows ([[ADR-023 One Aroot over a hidden Explorer]], [[One Aroot]])
Companion mode only. config.ini `takeover=true`, `aroot --takeover on` or (soon) the Settings switch:

1. `DisabledHotkeys` (and, for the record, `HideIcons`, `TaskbarDa`, `ShowTaskViewButton`, never changed) under HKCU
   `Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced` go to `%APPDATA%\aroot\takeover-backup.json`
   (present or missing). Then `DisabledHotkeys` = the user's own characters + `SDANQT` (each once, at most 22: Explorer
   ignores a longer value; letters that don't fit stay Explorer's and are logged). Never HKLM, never `NoWinKeys`.
2. State **Pending** until Explorer starts again (sign-out): Aroot shows *Sign out to finish* (Later / Sign Out;
   `ExitWindowsEx(EWX_LOGOFF)` only after the click).
3. **On**: at start and 2 s after every `TaskbarCreated` (Explorer restarted) Aroot registers each freed letter;
   each one Explorer still holds is left to it and logged once (`take over: …`). The fallback shortcuts
   (`spotlight_hotkey`, `mission_hotkey`, `switcher_hotkey`) stay either way. Game mode releases them all.
4. Parts: Win+A and Win+N are not in the taskbar's hotkey list, so `DisabledHotkeys` alone leaves them to Windows.
   `takeover_quick_settings` (default off; on build 26300 it frees nothing) writes `DisableControlCenter=1`, `takeover_notification_center` (default
   off, refused while `notify_takeover` is on) `DisableNotificationCenter=1`, both DWORD under HKCU
   `Software\Policies\Microsoft\Windows\Explorer`, each old value (or "missing", and whether Aroot created the key)
   in the same backup first. `aroot --takeover status` lists each part: off / written, pending sign-out / live.

| Chord | Aroot |
|---|---|
| Win+S, Win+Q | Spotlight |
| Win+D | Show Desktop (again = back) |
| Win+A | Control Center (no menu bar: Windows' Quick Settings via `ms-actioncenter:controlcenter`) |
| Win+N | Notification Center (no menu bar: Windows' via `ms-actioncenter:`) |
| Win+T | keyboard focus in the Dock |

Stay Explorer's/Windows': Win+E, R, X, I, digits (Aroot has no better File Explorer, Run box, Win+X menu, Settings
app or taskbar slots), Win+Tab, Win+Ctrl+arrows, Snap, Ctrl+Esc, Alt+Tab (not in Explorer's list). While Aroot is
not running the freed letters do nothing. Off writes the old values back exactly (deleted when they were missing; the policy key too when Aroot created it and it is empty),
removes the backup and asks for a sign-out again. config.ini is the switch: at start the registry follows it
(never with an unreadable config.ini).

| Command | Meaning |
|---|---|
| `--takeover on\|off\|status` | (every build) switch / show the state (`off`, `pending (sign out to finish)`, `on`). With Aroot running, on/off go to it (it saves config.ini and asks about signing out); without, they run in place and set `takeover=` in config.ini. Prints (when piped) and logs. Exit 1 = failed, 2 = bad argument |
| `--takeover-probe [dir]` | (every build) which chords Windows lets Aroot register right now (Win+A…Z, 0…9, Space, Tab, Esc, comma, period, lone Win, Ctrl/Alt+Esc, Alt+Tab, Alt+Space) and the state; each is registered and released at once (no hook, nothing pressed). Writes `takeover-probe.txt` (default the shots folder) |
| `--restore-shell` | also turns Take over Windows off (uninstall) |

`%APPDATA%\aroot\notify-muted.txt` (written by Aroot, gone when nothing is muted): the apps muted for an hour, one per line: end
time, group and name, tab-separated ([[ADR-043 Notification stacks and banner actions]]).

### Command line (for scripts and checks)
Notification takeover ([[Notification Takeover]]), in every build:
- `aroot --notify-takeover on|off|status`: with Aroot running, it switches there (on runs in the background and
  may show the UAC and consent prompts); without it, this process does the work and saves `notify_takeover`.
  `status` prints `key=value` lines (switch, banner backup, identity, the helper's identity and access).
- `aroot --identity install|remove [--keep-trust]|status`: Aroot's package identity for `aroot-notify.exe`
  (sparse package, external location = the folder of this aroot.exe). `install` asks for an administrator once
  (certificate into Local Machine › Trusted People); `remove` unregisters it and takes the certificate out
  (UAC only if it is there; `--keep-trust` leaves it). `trust <cer>` / `untrust` are the elevated steps
  `install`/`remove` start themselves. Exit code 0 = done.
- `aroot-notify.exe --status | --request-access | --listen <hwnd> <pid>`: the helper (Aroot starts `--listen`).
- `--restore-shell` also writes Windows' notification banners back from `notify-backup.json`.

System Settings' padlock rows, in every build (started by Aroot itself with the `runas` verb, one UAC prompt each;
running one by hand from an elevated terminal works the same):
- `aroot --admin <verb> <args>` runs one fixed operation as administrator and exits. Each argument is checked
  first (no paths, registry keys or command text are accepted); anything else exits 2. Exit 0 = done, 1 = failed,
  3 = not elevated; `update-install` exits `0x10000 | count` (`| 0x8000` when a restart finishes it). Every run is
  logged in `aroot.log` (`admin: …`).

| Verb | Arguments | Does |
|---|---|---|
| `dns` | `<interface-luid> auto\|<ip>[,<ip>…]` (≤ 4, IPv4/IPv6, no zones or ports) | `SetInterfaceDnsSettings` for that interface (IPv4 and IPv6 lists); `auto` = from the network |
| `time-sync` | – | starts the Windows Time service, then `w32tm /resync` |
| `set-time-auto` | `on\|off` | W32Time `Parameters\Type` = `NTP` / `NoSync` (+ `w32tm /config /update`) |
| `tz-auto` | `on\|off` | `tzautoupdate` service `Start` = 3 / 4 |
| `privacy` | `camera\|microphone\|location allow\|deny` | HKLM `CapabilityAccessManager\ConsentStore\<device>` `Value` (the whole PC) |
| `natural-scroll` | `on\|off` | `FlipFlopWheel` of every present HID mouse (takes effect when it is reconnected) |
| `update-install` | – | Windows Update Agent: search, download and install pending software updates that need no input |
| `explorer-policy` | `control-center\|notification-center on\|zero\|off` | HKCU `Software\Policies\Microsoft\Windows\Explorer` `DisableControlCenter` / `DisableNotificationCenter` = 1, 0 or deleted (the takeover's Win+A / Win+N parts; that key is admin-only) |

Optimize Windows ([[Windows Tuning]], Settings › Performance), in every build:
- `aroot --tune list` (id, user/machine, on/off/partial, title), `--tune status` (`id=state [saved]` lines, then
  `elevated= insider= backup=`).
- `aroot --tune apply <ids…>`: ids from the list (any unknown id refuses the call); machine ids need an elevated
  prompt (Settings starts one with UAC); `telemetry`/`diagtrack` are refused on Insider builds. Backup first:
  `%APPDATA%\aroot\tune-backup.json`.
- `aroot --tune restore [ids…]`: put back exactly what was saved (all when no ids). Not elevated: machine tweaks
  stay saved and are listed (`needs administrator:`), exit 1. `--restore-shell` and the uninstaller run it.

Native title bars ([[Native Title Bars]], Settings › Appearance), in every build:
- `aroot --app-titlebars list`: id, `on`/`off`/`not-installed`, name, `(saved)` when Aroot holds the original,
  `(running)` when the app has a window open.
- `aroot --app-titlebars apply <ids…>`: refused while the app runs (`Quit <App> first`). Backup first:
  `%APPDATA%\aroot\apptitle-backup.json`.
- `aroot --app-titlebars restore [ids…]`: the original value back (removed when it was missing); running apps stay
  saved and are listed, exit 1. `--restore-shell` and the uninstaller run it.

Everything below except `--screenshot`, `--record`, `--panel`, `--mission`, `--restore-look`, `--restore-window-style`, `--restore-shell`, `--takeover`, `--takeover-probe`, `--admin`, `--tune` and `--app-titlebars` is developer tooling: it exists in builds from
source (`cfg(aroot_dev)`), not in the published exe ([[Architecture Overview]] › Builds).

- `aroot --menu logo|app|file|edit|view|window|help|menu<N>|dock|item<N>|extra0|extra1|tray [row] [--alt]` opens a
  menu (row = the root row whose submenu opens). file/edit/view = the front app's first three menus,
  window/help = the last two, `menu<N>` = any. Add `--shot` to render it to `%APPDATA%\aroot\shots\` (root.png,
  sub.png, layout.txt) **without showing anything** on screen; `--menu settings<0-5> --shot` (4 = Widgets, 5 = Appearance) renders a Settings
  pane to `settings.png`.
- Stand-alone renders (no running instance needed, nothing shown, config not touched):
  `--liquid-render <dir> <image…> [--tint T] [--scale S] [--prism K --sheen K]` (the real Liquid Glass shader off-screen over each image: Dock,
  a menu, a panel, Spotlight and a glass bar, light + dark, `liquid-<image>-light|dark.png` + `liquid-render.txt`; a one-off
  D3D11 device, no capture),
  `--cc-render [dir]` (Control Center main + detail views, sample and real data, and the Battery menu
  `battery-0|1-*.png`),
  `--spotlight-render <dir> [query…]` (Spotlight, real search, light + dark: always the empty field with its
  categories, the Applications grid, a question with a sample "Ask" row, the status pill and answer card waiting and
  answered, the field → pill collapse at 0–300 ms (`spotlight-morph-<ms>ms-*`); then
  each query with its inline top hit; prefixes `apps:` `files:` `actions:` `clip:` = Ctrl+1…4, suffix ` #actions` =
  the action list), `--menus-render <dir> <exe|desktop|mirror-sample> [dark]`
  (bar titles + every app menu of a profile),
  `--desk-render [dir]` (desktop widgets: full colour, dimmed, other states, light + dark, every widget style over
  four stand-in wallpapers, a widget being dragged with its outline, the states of every kind, the options' window, a contrast table, and
  Settings > Widgets),
  `--desk-liquid [dir] [image...]` (the widgets through the real Liquid Glass shader over still pictures, no
  capture, no window: a light and a dark stand-in wallpaper and each image given, default a Windows wallpaper
  photo; every style, dimmed and a drag, light + dark: `desk-liquid-<theme>-<bg>-<style|dimmed|drag>.png`),
  `--desktop-render [dir]` (the shell-mode desktop: this PC's Desktop items over its current wallpaper, the wave
  wallpaper when there is none, at 2560×1600 @150 % and 1920×1080 @100 %, light and dark: a selection with a rubber
  band, the same selection with an app in front, an item's and the desktop's right-click menu, two icons being
  dragged, with the menu bar over it; `-companion-layer.png` = the companion-mode see-through layer alone and
  `-companion.png` = it over the wallpaper with Clock, Calendar and a medium Batteries where the live widgets go;
  `desktop-render.txt` names the wallpaper used),
  `--bar-render [dir]` (the menu bar at 2x on light, warm and dark backgrounds with sample tray icons: the overflow
  folded, open, folding and unfolding, a crowded bar, an open menu's highlight, the battery states, another order and an item in the hand, the bar over an
  app in full screen, tooltips, Dock name labels),
  `--mission-render [dir]` (Mission Control's layout: sample window sets at 2560×1440 @150 % and 1080p, the enter
  animation at four points, Reduce Motion, no windows, the desktop strip as `mission-spaces-*.png` (light, dark,
  contrast, 150 % text, many desktops, messages), and this PC's windows on the primary display; stand-ins
  where the live DWM thumbnails go, plus `mission-render.txt` with the slots, scales and gaps),
  `--switcher-render [dir]` (the app switcher at scale 1.5 on a 1920 px display: 6 apps at full size and 14 apps
  shrunk to fit, the selection on the first, middle and last app, the key-above-Tab window title and a hidden app;
  light + dark over Aroot's wallpaper, plus `switcher-render.txt` with the sizes),
  `--settings-render <pane-id|all> [--dark] [--search <text>] [--out <dir>]` (System Settings panes with sample
  Windows values, never shown; pane ids are the sidebar titles in lower case without spaces or symbols: `wifi`,
  `general`, `desktopdock`, `privacysecurity`, `printersscanners`, `about`, `storage`, `loginitems`, `datetime`…;
  writes `settings-<id>-light|dark.png` and `settings-render.txt`; `--search` types into the sidebar field first),
  `--look-render [dir]` (the macOS look's pointer sheets at 32/64/128 px, the `.cur`/`.ani` files and both
  wallpapers at the primary display's resolution; nothing is applied to Windows).
  With the environment variable `AROOT_TEXT_SCALE=1.25` (1 to 2.25) the menus, panels, Settings, dialogs and banners
  are drawn at that Windows text size.
  Add `--tint <0..1>` to any render to draw the glass at that Liquid Glass tint (e.g. `--cc-render d --tint 0`).
- `--dialog-render [dir]` (the alerts, About This PC, About Aroot in each state of its update check, Force Quit; light and
  dark) writes PNGs and `dialog-render.txt`; nothing is shown or asked.
- `--update-check` (test only) runs the update check once, as About Aroot does, and prints the answer: one request to
  GitHub ([[ADR-031 Check for updates]]).
- `--switcher-probe [dir]` (test only) asks Windows which switcher chords Aroot could register right now (Alt+Tab,
  Alt+Shift+Tab, Alt+\`, Win+Tab, Ctrl+Alt+Tab, Alt+Esc): each is registered and unregistered at once, held for
  microseconds, nothing pressed and no hook; writes `switcher-probe.txt` and a log line.
- `--restore-look` puts back every Windows value the macOS look changed, from `look-backup.json`
  ([[ADR-020 Windows-wide macOS look]]); `scripts\uninstall.ps1` runs it. Nothing saved = nothing to do.
- `--restore-window-style` puts back what Window style set on other apps' windows when a session ended without doing
  it (killed, power loss), from `window-style.txt` (only windows that are still the same window of the same exe;
  listed games are skipped). Aroot does the same at every start; `scripts\uninstall.ps1` runs it.
- `--winstyle-test [dir]` (test only) styles a **hidden** window of a helper process (never shown, no other window
  touched), reads the values back, checks revert, recovery from the record file and the game bar, and writes
  `winstyle-test.txt` (PASS/FAIL per check).
- `--dock-render [dir] [--size N] [--tint T] [--scale S]` (dev build) draws the Dock with real app icons, no window: light and
  dark mode over a dark and a light wallpaper sample, magnified, and every icon style (glass face simulated over
  the flat colour); PNGs `dock-<mode>-<wall>-<style>[-mag].png` plus `dock-render.txt`. `--scale` = display scale (default 1.5).
- `--timer <10m|1h30m|90s>` (every build) starts a timer in the running instance ([[ADR-046 Live capsule and timer]]).
- `--welcome-render <dir>`, `--capture-render <dir>`, `--pour-render <dir>` (dev builds, nothing shown): the welcome window's
  steps, Quick Capture's states, and menus, cards and stacks pouring out of the Dock as sheets of moments.
- `--dock-bench` (dev build): what a Dock frame costs, in software and through the compositor, at 100 % and 200 %
  (`AROOT_BENCH_SCALE=<n>` for one scale). `--dock-comp-render <dir>`: both pictures, their difference and those numbers.
- `--lens-render [dir]` bakes the dock's liquid edge from this PC's wallpaper at scale 1.0 / 1.25 / 1.5 (+ the
  real scale) and writes PNGs per scale (`1-wallpaper`, `2-band`, `3-band-over-blur`, `4-glass`, `5-nolens`,
  `6-calib`) plus `lens-report.txt` (wallpaper, mapping, bake times).
- `--screenshot` asks the running instance to save the screen *with* its glass to `shots\screen.png` (other apps'
  captures don't see Aroot's glass while `liquid_glass` is on).
- `--record on|off` (demo videos): screen recorders (OBS, ffmpeg ddagrab) see the dock, menus, panels and genie;
  the glass keeps the frame it had when recording began, so record over a still backdrop. `off` hides everything
  from capture again and the glass goes live. `--screenshot` during a recording grabs the screen directly.
- `--liquid-peek <dir> [scale]` (test only) is `--glass-peek` with the liquid renderer: one frozen capture, no
  exclusion, so the screen grab shows the refraction.
- `--glass-peek <dir> [scale]` (test only) shows sample regular/clear glass for ~0.4 s near the bottom-left
  corner, only after 5 s without input (no focus, no input), and saves a screen grab plus `glass-peek.txt`.
- The tray overflow: `--bar-render` shows it folded and laid out in the bar; `--menu tray --shot` renders the
  chevron's *Show in Menu Bar* menu.
- `--menu-test <menu> <row> [subrow]` clicks a row of a menu shown off-screen (real mouse messages); the pick is
  only logged (`menu-test: PICK cmd=…`), never run.
- `--tray-list` logs every hosted tray icon; `--tray-click <N> left|right|double` clicks icon N of that list.
- `--panel battery|wifi|control|calendar|notifications|close` opens a status panel (`notifications` = the
  Notification Center; a second call closes it, like Win+N).
- `--notify <title> [body…] [--app name]` (scripts, any build) shows a notification banner and keeps it in the
  Notification Center (grouped by `--app`, else under Aroot). Nothing shows in game mode or while Focus is on;
  it is only listed.
- `--notify-render [dir]` (stand-alone, nothing shown) renders the banners (one, three stacked, long text and the
  close button, light + dark, 1x + 2x) and the Notification Center (dates and three apps, the first card under the
  pointer with its × (`nc-hover`), companion mode with the Windows link, empty) to PNGs plus `notify-render.txt`.
- `--mission` opens Mission Control in the running instance, or closes it when it is open (ignored in game mode).

The dock mode, genie and previews can also be switched from the dock's right-click menu (on the dock background).
`reserve_dock_space` from config v2 is replaced by `dock_mode` (v3).

On first run after the rebrand, `%APPDATA%\DockBar\config.ini` is migrated to `%APPDATA%\aroot\` automatically.
