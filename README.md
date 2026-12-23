<div align="center">

<img src="docs/media/hero.jpg" alt="Aroot: Liquid Glass dock and menu bar on Windows 11" width="100%">

# Aroot

### A macOS-style Liquid Glass dock and menu bar for Windows 11

Native Rust on Win32. Built to Apple's Human Interface Guidelines.<br>
Uses **almost no CPU when idle** and stays out of the way of games and anti-cheat.

[![Release](https://img.shields.io/github/v/release/arfakaisar/aroot?style=flat-square&color=0A84FF&label=release)](https://github.com/arfakaisar/aroot/releases/latest)
![Windows 11](https://img.shields.io/badge/Windows%2011-0078D4?style=flat-square&logo=windows11&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-native-B7410E?style=flat-square&logo=rust&logoColor=white)
[![CI](https://img.shields.io/github/actions/workflow/status/arfakaisar/aroot/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/arfakaisar/aroot/actions/workflows/ci.yml)
![Size](https://img.shields.io/badge/one%20exe-5.5%20MB-8E8E93?style=flat-square)
![Idle CPU](https://img.shields.io/badge/idle%20CPU-about%200%25-34C759?style=flat-square)
![Anti-cheat safe](https://img.shields.io/badge/no%20injection%2C%20no%20hooks-34C759?style=flat-square)
[![License: MIT](https://img.shields.io/badge/license-MIT-0A84FF?style=flat-square)](LICENSE)

**[Download](https://github.com/arfakaisar/aroot/releases/latest)** ·
[Features](#features) · [Game safety](#built-to-stay-out-of-the-way-of-games) · [Install](#install) ·
[Usage](#usage) · [Build from source](#build-from-source) · [Docs](#docs)

</div>

---

## Why Aroot

Most "Mac dock for Windows" apps are skins: a picture of a dock on top of the taskbar, built on Electron or
injected into Explorer. Aroot is a native desktop shell layer written from scratch in Rust.

|  |  |
|---|---|
| 🫧 **Real Liquid Glass** | The glass bends and blurs a live copy of what is behind it, with a specular rim. It is drawn on the GPU and stops as soon as nothing moves. |
| 🍎 **Follows Apple's HIG** | Menus, panels, motion, spacing and keyboard behaviour are built to the Human Interface Guidelines. Every deviation is written down with a reason. |
| 🪶 **One small exe** | About 5.5 MB. No runtime, no Electron, no background service, no admin rights. |
| 🎮 **Safe with games** | No injection, no global hooks, no handles to game processes. Everything hides while a game runs. |

## Features

### The dock

<div align="center"><img src="docs/media/dock.webp" alt="Dock magnification over Liquid Glass" width="88%"></div>

- **Liquid Glass**: a clear centre, content bending into the rim, a specular edge and a soft shadow.
- **Magnification**, a launch bounce, smooth add and remove, and dots under running apps.
- **Live window previews** on hover: click one to switch to it, × or middle-click to close it.
- **Pours like a drop**: menus, folder stacks and previews rise out of the Dock's glass and flow back into it.
- **On the display you use**: rest the pointer on another display's bottom edge and the Dock moves there.
- **Smart hide**: the dock slides away when a window covers it and comes back when you touch the bottom edge.
  You can also set it to Always Show or Auto-Hide.
- **Recent documents** of an app in its right-click menu. Optional badges and progress bars on the icons.
- **Drag and drop**: reorder icons; drop a file on an app, on the Trash or on a folder. Pinned folders open as
  stacks.

### Genie minimize and restore

<div align="center"><img src="docs/media/genie.webp" alt="Genie effect into and out of the dock" width="88%"></div>

A window pours into its own dock icon and back out, like on macOS. The animation runs on the GPU only while it
plays, and the window is shown again only after it has redrawn, so it never flashes stale content.

### The menu bar

<div align="center"><img src="docs/media/menus.webp" alt="Menu bar menus sliding from title to title" width="88%"></div>

- **The front app's menus** (File, Edit, View, Window, Help). Classic Win32 menus are mirrored.
- **Glass menus** with submenus, shortcuts, Alt alternates, type-select and full keyboard navigation.
- **Slide between titles**: with one menu open, move along the bar and every menu opens at once, as on macOS.
- **Tray icons in the bar**: the rest fold away behind a « chevron. Click, double-click and right-click work as on the
  taskbar.
- **On every display** if you like: each bar names the app in front on its own display and dims while you work elsewhere.
- **Status at a glance**: Wi-Fi strength, battery, Focus, a dot while an app uses the camera or microphone, and the
  keyboard layout when you have more than one.
- **Matches the wallpaper**: the bar is clear over the desktop and takes the colour of a window that touches it.
- **Over fullscreen apps**: rest the pointer on the top edge and the bar comes down, never over a game.
- **Live capsule**: a running timer, the music that plays, or headphones that just connected.
- **Your order**: Alt-drag a status icon to move it. Rest on an icon to see what it is.

### Control Center and status panels

<div align="center"><img src="docs/media/control-center.png" alt="Control Center in light and dark" width="80%"><br><br><img src="docs/media/battery.webp" alt="Battery panel opening from the menu bar" width="80%"></div>

| Panel | What it does |
|---|---|
| **Control Center** | Wi-Fi, Bluetooth with pairing, Hotspot, Focus, Dark Mode, Screen Mirroring, brightness, volume for each app and Now Playing. Arrange it your way |
| **Wi-Fi** | Turn Wi-Fi on or off, see networks and join one with the password sheet |
| **Battery** | Level, power source, time remaining and the Windows power mode |
| **Calendar** | A month grid and upcoming dates, with a dot by the clock when one is near |

Panels open from their icon with a bloom and update live. Slow system calls run on background threads, so the
UI never waits for them.

### Spotlight, dialogs and Settings

<div align="center"><img src="docs/media/spotlight.png" alt="Spotlight with an instant maths answer" width="72%"></div>

- **Spotlight** (Ctrl+Space): apps, files, actions and clipboard in one glass window, with instant answers such
  as maths and unit conversions.
- **About This PC** and **Force Quit**, drawn as macOS-style dialogs.
- **System Settings**: Aroot's own settings and the common Windows ones in one macOS-style window with search.
- **Mission Control** (Ctrl+Up) on every display, with your virtual desktops on top: switch, add or close them. **App
  Exposé** shows all windows of one app. And an **app switcher** (Alt+`).

### Desktop and notifications

- **Widgets**: Clock, Calendar, Month, Batteries (with Bluetooth devices), Now Playing, Reminders (the open tasks of a
  Markdown note) and Weather, in up to four sizes, added from a gallery. Each has its own options.
- **Weather** is optional. Nothing is sent until you add a Weather widget and search for a city. After that only the
  city's rounded position goes to Open-Meteo, at most every 30 minutes while the widget can be seen.
- **Notifications**: every app's notifications as macOS-style banners, in stacks, with a
  Notification Center (optional).
- **Traffic lights** on other apps' windows, drawn by Aroot without touching the app (optional).

### Motion

Animation is paced on the compositor clock with spring physics, at your display's refresh rate. It stops the
moment nothing moves. Aroot respects Windows' *Animation effects*, *Transparency effects* and contrast settings.

▶️ **[Watch the full demo video](docs/media/aroot-demo.mp4)**

## Built to stay out of the way of games

| What gets similar apps into trouble | Aroot |
|---|---|
| DLL injection into Explorer or other processes | **None.** It draws only in its own windows. |
| Global hooks (`SetWindowsHookEx`) | **None.** Events come from ShellHook and out-of-context WinEvents. |
| Handles to game processes | **Never** for anything in the game list. Process names come from a snapshot. |
| Overlays on top of games | When a game is in front, every window is **hidden** and drawing stops. With a second display free, the bar and Dock wait there instead, never on the game's display. |
| Animation loops that never stop | Event-driven: nothing is drawn while nothing on the screen changes. |
| Using the GPU | Only for Liquid Glass and while the genie plays. Both are released in game mode. The rest is software Direct2D. |
| Competing with the game for cores | **EcoQoS**: Windows keeps Aroot on efficiency cores with low memory priority. |

Measured on an i7-14700HX, CPU time per 10 s: 0.03 s at rest, 0.000 s with a full-screen game in front, and more while
a live wallpaper moves behind the Liquid Glass, which follows it at your display's rate (turn the glass off and that is gone too).

These rules are written down in [Game and Anti-cheat Safety](vault/Principles/Game%20and%20Anti-cheat%20Safety.md).
Breaking any of them requires a written decision record.

## Install

1. Download **`aroot.exe`** from the [latest release](https://github.com/arfakaisar/aroot/releases/latest).
2. Put it in a folder of its own, for example `%LOCALAPPDATA%\Programs\aroot\`, and run it.
3. To start it at every login, choose **Open Aroot at Login** in the logo menu.
4. Optional: for Aroot's own notification banners, put `aroot-notify.exe` and `aroot_bgtask.dll` from the same
   release in that folder too.

Requirements: Windows 11 on x64. No admin rights are needed. Aroot hides the Windows taskbar while it
runs and brings it back when it quits, even when it is ended from Task Manager.

> The exe is not code-signed yet, so SmartScreen may warn the first time. Choose **More info ▸ Run anyway**, or
> [build it yourself](#build-from-source).

**Updates:** Aroot never goes online to look for them by itself. Choose **About Aroot ▸ Check for Updates** in the logo menu
when you want to know; a new version is downloaded from the release page by hand.

**Uninstall:** turn off *Open Aroot at Login* and choose **Quit Aroot** in the logo menu. If you ever turned on an option
that changes Windows itself (Take over Windows, Performance, macOS look, Window style or notifications), put Windows
back before you delete Aroot: open a terminal in its folder and run

```powershell
foreach ($a in '--restore-shell', '--restore-taskbar', '--restore-look', '--restore-window-style') { .\aroot.exe $a | Out-Host }
.\aroot.exe --notify-takeover off | Out-Host
.\aroot.exe --identity remove | Out-Host
Start-Process .\aroot.exe '--tune restore' -Verb RunAs -Wait
```

Then delete the folder. Settings live in `%APPDATA%\aroot`.

## Usage

| Action | Result |
|---|---|
| Click a dock icon | Open, focus or minimize. Click again to cycle through the app's windows. |
| Middle-click a dock icon | New window |
| Right-click a dock icon | Window list, New Window, Options ▸ (Keep in Dock, Open at Login, Show in File Explorer), Quit |
| Right-click empty dock space | Magnification, genie, previews, dock mode, glass level |
| Logo menu | About This PC, About Aroot, Settings, Recent Items, Force Quit, Sleep, Restart, Shut Down, Lock, Dock ▸, Aroot Settings…, Open at Login, Quit |
| Battery, Wi-Fi, Control Center or clock | Opens its panel. Slide along the bar to switch between them. |
| Ctrl+Space | Spotlight |
| Ctrl+Alt+F2 / Ctrl+Alt+F3 | Keyboard focus to the menu bar / the dock |

**Command line** (sent to the running instance):

```powershell
aroot.exe --panel battery|wifi|control|calendar|close
aroot.exe --quit
aroot.exe --restore-taskbar        # bring the Windows taskbar back after a crash
```

**Configuration:** use the Settings window. Keys it doesn't show are in `%APPDATA%\aroot\config.ini` and listed in
[Configuration](vault/Guides/Configuration.md). After editing the file, hold Alt on **Aroot Settings…** in the logo
menu and choose **Reload Aroot**.

**Troubleshooting:** the log is at `%APPDATA%\aroot\aroot.log`. Set `AROOT_DEBUG=1` for verbose logging. If the
taskbar is missing after a crash, run `aroot.exe --restore-taskbar` or restart Explorer.

## Build from source

Toolchain: Rust `stable-x86_64-pc-windows-gnu` with WinLibs MinGW. Visual Studio is not needed.

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build.ps1       # -> target\release\aroot.exe
powershell -ExecutionPolicy Bypass -File scripts\install.ps1     # build, install for this user, start at login
powershell -ExecutionPolicy Bypass -File scripts\uninstall.ps1   # remove (-Purge also deletes settings)
```

Every push is built, tested and linted on GitHub Actions; pushing a `v*` tag builds the release exe and its
checksum into a draft release. Builds from source also carry developer tooling (off-screen renders, benches,
`--menu … --shot`); the published exe (`AROOT_PUBLIC_BUILD=1`) leaves it out.

`install.ps1` copies the exe to `%LOCALAPPDATA%\Programs\aroot\aroot.exe` and registers it to run at login. Run it
again after changing the code: it closes the running copy cleanly, replaces the exe and starts it again. Details
are in [Build and Install](vault/Guides/Build%20and%20Install.md).

<details>
<summary><b>Project layout</b></summary>

```
aroot/
├─ src/
│  ├─ main.rs           entry point, single instance, command line
│  ├─ app/              state, message loop, dispatch, game mode, smart dock, menus, commands
│  ├─ config.rs         %APPDATA%\aroot\config.ini
│  ├─ ui/               everything visible
│  │  ├─ liquid.rs, lens.rs, backdrop.rs, gfx.rs     Liquid Glass and rendering
│  │  ├─ shaders/                                    HLSL for the glass and the genie
│  │  ├─ dock.rs, genie/, genie_gpu.rs, preview.rs   dock, genie, window previews
│  │  ├─ bar.rs, barfill.rs, menu.rs, appmenus/      menu bar and menus
│  │  ├─ panel/, notify/                             Control Center, status panels, banners
│  │  ├─ spotlight/, dialog/, settings/              Spotlight, dialogs, System Settings
│  │  ├─ desk/, mission/, switcher/, traffic*.rs     widgets, Mission Control, app switcher, traffic lights
│  │  ├─ widgets/                                    shared controls: switch, slider, field, focus ring
│  │  └─ motion.rs, appearance.rs, icons.rs          pacing and springs, system appearance, icons
│  ├─ system/           Windows integration: controls, Wi-Fi, Bluetooth, display, tray, shell, search
│  └─ features/         workflow extras, IPC
├─ scripts/             build, install, uninstall, shaders, dev loop
├─ docs/media/          README images and demo video
└─ vault/               Obsidian vault: architecture, design, decisions
```

</details>

## Docs

Everything about how Aroot works lives in an Obsidian vault in [`vault/`](vault/). Open the folder as a vault
and start at [Home](vault/Home.md).

| | |
|---|---|
| [Architecture Overview](vault/Architecture/Architecture%20Overview.md) | Modules, windows and data flow |
| [Rendering and Glass](vault/Architecture/Rendering%20and%20Glass.md) | Liquid Glass, rendering and motion |
| [Design Guidelines](vault/Design/Design%20Guidelines.md) | How Apple's HIG maps to Windows |
| [Decisions](vault/Decisions/) | ADR-001 to ADR-035 |
| [Roadmap](vault/Roadmap.md) | What is done and what comes next |

## License

Aroot is released under the [MIT License](LICENSE).

Third-party: Aroot's interface font is [Inter](https://github.com/rsms/inter) by The Inter Project Authors
(v4.1, `assets/fonts/InterVariable.ttf`), embedded in the exe under the
[SIL Open Font License 1.1](assets/fonts/OFL.txt).

[Weather data by Open-Meteo.com](https://open-meteo.com/), licensed under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/); Aroot rounds the values and groups the weather codes. City
search is based on [GeoNames](https://www.geonames.org/). Open-Meteo's free service is for non-commercial use.

<div align="center">
<sub>Aroot is an independent project. It is not affiliated with Apple or Microsoft. macOS, Liquid Glass and Spotlight
are trademarks of Apple Inc.; Windows is a trademark of Microsoft.</sub>
</div>
