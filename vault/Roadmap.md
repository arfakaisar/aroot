---
tags: [planning]
---
# Roadmap

Design reference: [[Design Guidelines]] (Apple HIG, [[ADR-008 Follow Apple HIG]]). Bugs: the 2026-12-01 code audit.
Areas go one at a time: finished, checked by eye, shown to Arfa, then the next.

## Built 2026-12-01 (all six areas; waiting for Arfa's look, see [[Testing Checklist]])
1. **Foundation**: safety and data-loss bugs, HIG visual tokens ([[HIG Visual System]]).
2. **Menus**: new engine (one-level submenus with a safe pointer path, headers, subtitles, icons, ✓/◆, Alt
   alternates, type-select, Home/End/PageUp/Down, scrolling, row blink + fade-out); every menu rebuilt to
   [[HIG Menu Bar and Menus]] D1–D8; keystroke items dimmed when the front app can't receive them (desktop,
   elevated app); About opens the exe's Details; Exit Full Screen; Recent Items ▸; window lists ✓/◆; Dock
   menus with Options ▸ (Keep in Dock, Open at Login, Show in File Explorer), Show All Windows, Hide (Alt: Hide
   Others); projects as a submenu.
3. **Menu bar extras**: tray host ([[ADR-009 Tray host]]) with icons in the menu bar and a « / » overflow
   chevron that lays the hidden icons out in the bar (click, double-click, right-click behave as on the taskbar).
4. **Panels**: Settings window (General, Dock, Menu Bar, Games, Workflow); Quick Capture keeps its draft and
   confirms saves; Now Playing dims its buttons when nothing plays; Nearby Sharing labelled as a link.
5. **Keyboard**: Ctrl+Alt+F2 = menu bar, Ctrl+Alt+F3 = Dock (focus ring, ←/→, Return, ↑ for the menu, Esc);
   panels: Tab/Shift+Tab focus ring, Space/Return, ←/→ step sliders 1/16.
6. **Dock**: drop files on an app (open with it), on Trash (to the Recycle Bin), on a folder (copy); a pinned
   folder opens as a stack; a hidden dock comes up while an app asks for attention. (Arfa doesn't want a
   Downloads item: config v7 removes the one v6 added.)

## Built 2026-12-12 (waiting for Arfa's look, see [[Testing Checklist]])
- **Desktop widgets**, small (1:1) size: Clock, Calendar, Batteries, Month ([[HIG Widgets]]); Settings > Widgets.
- **Network status in real time**: offline the moment the last link is gone (cable pulled, Wi‑Fi dropped, resume
  elsewhere), see [[Event Model]].
- Game mode no longer sticks on a fullscreen report the shell never takes back
  ([[ADR-018 Fullscreen report needs a window]]); a bug pass over menus, Dock keyboard, tray strip, panels, glass.

## Still open (next)
- ~~Widgets: medium / large sizes, a gallery, Bluetooth device batteries, Now Playing; Wi‑Fi signal strength in the
  menu bar icon.~~ Built 2026-12-19.
- Vanguard/Valorant session with the tray host on ([[ADR-009 Tray host]]).
- ~~Camera/mic privacy indicator and input-language indicator in the menu bar (area 3).~~ Built 2026-12-19 (no location
  arrow on Windows builds that no longer record its use).
- ~~Control Center: Bluetooth device list in place, Now Playing artwork, height animation; Wi-Fi/Battery/Calendar
  loading and error states with Retry; own alerts instead of MessageBox (area 4).~~ Built, the last part 2026-12-19.
- ~~Windows text-size scaling (area 5).~~ Built 2026-12-19. Not wanted: Narrator / UI Automation (Arfa, 2026-12-01).
- ~~Jump Lists in dock menus~~ (recent documents, built 2026-12-19); ~~multi-monitor menu bar~~ (built 2026-12-19, [[ADR-028 Menu bar on every display]]; the Dock visits other displays since 2026-12-07, see [[Smart Dock]]); ~~virtual desktops~~ (in Mission Control, built 2026-12-20, [[ADR-035 Desktops in Mission Control]]); ~~genie fixes (Mica windows, transparency
  off, two monitors)~~ (fixed 2026-12-05) (area 6). Not wanted: a Downloads stack.

## Built 2026-12-20 (version 1.2.0; waiting for Arfa's look, see [[Testing Checklist]])
- **Liquid Glass at rest** draws less over a live wallpaper ([[ADR-012 Live refraction via screen capture]]).
- **Menu bar** over fullscreen apps ([[ADR-032 Menu bar over fullscreen apps]]), own order of the status icons, tips.
- **Widgets**: Weather ([[ADR-034 Weather over the network]]), Reminders, options, several of a kind, extra large.
- **Desktops in Mission Control**, About Aroot, Check for Updates ([[ADR-031 Check for updates]]), scrolling lists.

## Still to verify by hand
- [ ] The short list at the top of [[Testing Checklist]]
- [ ] Real-game session with Valorant/Vanguard; confirm game mode hides everything
- [x] Wi-Fi password entry inside the panel (password, enterprise and Join Other sheets, [[HIG Panels and Controls]])
- [x] Live brightness updates from the keyboard keys while the panel is open — 2026-12-19

## Later
- [x] Per-app menu bar menus: classic Win32 menus are mirrored, other apps get menus made for them (`ui/appmenus/`);
  UI Automation is not used
- [x] App badges and progress on Dock icons, off by default until a Vanguard session
  ([[ADR-027 Badges and progress on Dock icons]]) — 2026-12-19
- [x] Release pipeline: GitHub Actions CI (build, test, clippy) and a tag-driven draft release with checksum — 2026-12-05
- [ ] Code signing for the release exe (SmartScreen)
- [x] Split `app.rs`, `genie.rs`, `panel.rs`, `spotlight.rs`, `dialog.rs` into modules; one JSON reader; shared widgets — 2026-12-05
- [x] Dock: present only the changed area during animation (`UpdateLayeredWindowIndirect` dirty rect; 2026-12-17)

## Done
- [x] Smart hide, genie, live window previews ([[Smart Dock]])
- [x] Drag to reorder dock icons (persists to `pin=` order) — 2026-11-30
- [x] Now Playing in Control Center, live panels via notifications — 2026-11-30
- [x] Full bug-fix pass: crashes, config safety, taskbar restore, PID reuse, UI-thread blocking — 2026-11-30
- [x] Workflow features: Projects, own calendar panel with vault dates, Quick Capture, automation CLI, dev loop
  ([[ADR-007 Workflow features and IPC]]) — 2026-11-30
- [x] Full code audit + Apple HIG analysis into the vault — 2026-12-01

## Ideas
- ~~Liquid Glass refraction on the dock edge~~ (built, [[ADR-012 Live refraction via screen capture]])
- ~~Briefly reveal the hidden dock when an app requests attention~~ (built, area 6)
- ~~Windows notifications inside Aroot's own panel~~ (built, [[Notification Takeover]])
- "Minimize into app icon" vs. separate minimized-window tiles on the right of the dock
