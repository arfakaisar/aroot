---
tags: [guide]
---
# Configuration

File: `%APPDATA%\aroot\config.ini` (plain `key=value`, `#` comments). Most keys are set in the **Settings window**
(logo menu → *Aroot Settings…*, or *Dock Settings…* in the dock's menu): every control applies at once. The file
itself opens from Settings → Workflow → *All Aroot settings*; after editing it by hand use *Reload Aroot* (hold Alt
on *Aroot Settings…*).

| Key | Default | Meaning |
|---|---|---|
| `icon_size` | 48 | dock icon size (DIP), 24–128 |
| `magnification` | 1.75 | hover magnification, 1.0 = off |
| `squircle_icons` | true | clip filled square icons into squircles |
| `glass_tint` | 0.25 | 0 = ultra clear … 1 = fully tinted |
| `theme` | auto | `auto` / `dark` / `light` |
| `accent` | auto | `auto` = macOS blue unless a Windows accent was picked / `system` / `blue` |
| `reduce_motion` | auto | `auto` follows Windows "Animation effects" / `on` / `off` (no genie, intro, bounce) |
| `menubar` | true | show the top menu bar |
| `menubar_height` | 24 | DIP (Apple HIG; config v5 moves an old 26 to 24) |
| `menubar_glass` | false | glass background instead of transparent |
| `menubar_match` | true | unibody bar: takes the colour of a maximized or snapped window that meets it, per column, when that colour matches Dark/Light mode ([[Menu Bar over Windows]]) |
| `battery_percent` | true | show % next to the battery icon |
| `logo_image` | *(empty)* | path to your own PNG for the top-left logo |
| `hide_taskbar` | true | hide the Windows taskbar while Aroot runs |
| `dock_mode` | smart | `smart` = slides away while the active window overlaps it · `always` = always visible, maximized windows stop above it · `autohide` = hidden until the pointer touches the bottom edge ([[Smart Dock]]) |
| `reveal_delay_ms` | 120 | pointer dwell at the bottom edge before a hidden dock slides up |
| `genie` | true | genie minimize/restore ([[ADR-006 Genie via DWM thumbnail strips]]) |
| `window_previews` | true | live window previews when hovering a running app |
| `liquid_glass` | true | Liquid Glass: the glass refracts and lightly blurs a live copy of what is behind it ([[ADR-012 Live refraction via screen capture]]). Off = the DWM glass. While on, Aroot's glass is invisible to other apps' screen captures; use `aroot --screenshot` |
| `screen_off_min` | 5 | minutes a screen other than the primary may go unused (no pointer, no front window there) before it turns black; on OLED that is off. The pointer or a window there brings it back. Not while an app keeps the display on (video) and has a window there. 0 = never |
| `widgets` | true | desktop widgets (small, like macOS: [[HIG Widgets]]): on the desktop under every window, full colour while the desktop is in front, dimmed behind apps; hidden in game mode |
| `widget` | `clock,0,0,0` · `calendar,0,0,1` · `batteries,0,0,2` | one line per widget: kind (`clock`, `calendar`, `month`, `batteries`), monitor (0 = primary), column from the right edge, row from the top. Dragging a widget rewrites its line; Settings > Widgets adds and removes. A single empty `widget=` means none |
| `liquid_fps` | 30 | most frames per second the liquid glass follows moving content behind it (15–60). With no change under the glass it drops to 4/s by itself |
| `dock_lens` | true | liquid edge: the dock's rim refracts the wallpaper (a band baked once per wallpaper / dock size / scale on the CPU, [[Liquid Glass Analysis]] item 7). Shown only while nothing but the wallpaper is under the dock: it fades out when a window overlaps the dock, while it slides, with a live wallpaper (Wallpaper Engine, Lively), a solid-colour background, Reduce Transparency, battery saver, a contrast theme or a game. Costs nothing at idle |
| `max_fps` | 0 | animation frame cap; 0 = the display refresh rate. Others (30–360) become an even divisor of the refresh rate. 120 (the old default) reads as 0 |
| `eco_mode` | true | EcoQoS + low memory priority |
| `game=` | list | one per line; exe names treated as games |
| `pin=` | list | one per line; `.exe` path, `.lnk`, `aumid:<AppUserModelID>`, or a **folder** (shown as a stack: a click lists its newest files). |
| `tray_host` | true | show tray icons (notification area) in the menu bar while the taskbar is hidden ([[ADR-009 Tray host]]) |
| `tray_pin=` | list | tray icons shown in the menu bar, in order (`exe#uid` or `exe#{guid}`); set from the ⌄ menu → *Show in Menu Bar* |
| `tray_hide=` | list | tray icons Windows shows on its taskbar but the user took out of the menu bar |
| `spotlight_hotkey=` | text | Spotlight shortcut, default `ctrl+space` (config v8 moves `alt+space` to it); `off` = none |

### Command line (for scripts and checks)
Everything below except `--screenshot`, `--record` and `--panel` is developer tooling: it exists in builds from
source (`cfg(aroot_dev)`), not in the published exe ([[Architecture Overview]] › Builds).

- `aroot --menu logo|app|file|edit|view|window|help|menu<N>|dock|item<N>|extra0|extra1|tray [row] [--alt]` opens a
  menu (row = the root row whose submenu opens). file/edit/view = the front app's first three menus,
  window/help = the last two, `menu<N>` = any. Add `--shot` to render it to `%APPDATA%\aroot\shots\` (root.png,
  sub.png, layout.txt) **without showing anything** on screen; `--menu settings<0-4> --shot` (4 = Widgets) renders a Settings
  pane to `settings.png`.
- Stand-alone renders (no running instance needed, nothing shown, config not touched):
  `--cc-render [dir]` (Control Center main + detail views, sample and real data),
  `--spotlight-render <dir> [query…]` (Spotlight, real search), `--menus-render <dir> <exe|desktop|mirror-sample> [dark]`
  (bar titles + every app menu of a profile),
  `--desk-render [dir]` (desktop widgets: full colour, dimmed, other states, light + dark, and Settings > Widgets).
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
- `--menu strip --shot` renders the tray overflow strip.
- `--menu-test <menu> <row> [subrow]` clicks a row of a menu shown off-screen (real mouse messages); the pick is
  only logged (`menu-test: PICK cmd=…`), never run.
- `--tray-list` logs every hosted tray icon; `--tray-click <N> left|right|double` clicks icon N of that list.
- `--panel battery|wifi|control|calendar|close` opens a status panel.

The dock mode, genie and previews can also be switched from the dock's right-click menu (on the dock background).
`reserve_dock_space` from config v2 is replaced by `dock_mode` (v3).

On first run after the rebrand, `%APPDATA%\DockBar\config.ini` is migrated to `%APPDATA%\aroot\` automatically.
