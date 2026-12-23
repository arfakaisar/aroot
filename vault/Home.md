---
tags: [moc]
---
# Aroot

A macOS-style Liquid Glass dock + menu bar for Windows 11, written in Rust (Win32 + Direct2D).
Goals: look as close to macOS as possible (following Apple's HIG, see [[Design Guidelines]]), cost nothing while idle,
and never conflict with games or anti-cheat.

## Map
- **Architecture**
  - [[Architecture Overview]] — modules, windows, data flow
  - [[Event Model]] — where events come from, why idle is 0% CPU
  - [[Rendering and Glass]] — Composition blur + Direct2D glass material
  - [[Smart Dock]] — smart hide, pill, genie, window previews (MyDockFinder analysis)
  - [[Menu Bar over Windows]] — maximized/snapped windows, unibody fill (MyDockFinder analysis)
  - [[Status Panels]] — Battery / Wi-Fi / Control Center
  - [[Flyout Repositioning]] — moving native Windows flyouts to the top
  - [[System Controls]] — Wi-Fi, Bluetooth, audio, brightness, power mode
  - [[Notification Takeover]] — every app's toasts as Aroot banners (package identity, helper exe)
   - [[Native Title Bars]] — other apps' own switch for the system title bar (Terminal, VS Code, Firefox), exact backup
- **Principles**
  - [[Game and Anti-cheat Safety]] (always wins)
- **Design** (Apple HIG): [[Design Guidelines]] → [[HIG Visual System]] · [[HIG Menu Bar and Menus]] ·
  [[HIG Panels and Controls]] · [[HIG Motion, Input and Accessibility]] · [[HIG Widgets]] · [[Liquid Glass Analysis]]
- **Guides**
  - [[Build and Install]]
  - [[Configuration]]
  - [[Testing Checklist]]
- **Decisions**: [[ADR-001 Composition blur]] · [[ADR-002 PrintWindow flyout measurement]] · [[ADR-003 Software Direct2D]] · [[ADR-004 Install outside the repo]] · [[ADR-005 Rebrand to aroot]] · [[ADR-006 Genie via DWM thumbnail strips]] · [[ADR-007 Workflow features and IPC]] · [[ADR-008 Follow Apple HIG]] · [[ADR-009 Tray host]] (proposed) · [[ADR-010 Force Quit]] · [[ADR-011 DWM effect graph for glass]] · [[ADR-012 Live refraction via screen capture]] · [[ADR-013 Smooth motion]] · [[ADR-014 Brand name Aroot]] · [[ADR-015 Unibody menu bar]] · [[ADR-016 Pace to the primary display]] · [[ADR-017 Dock over fullscreen apps]] · [[ADR-018 Fullscreen report needs a window]] · [[ADR-019 Mission Control overlay]] · [[ADR-020 Windows-wide macOS look]] · [[ADR-021 Window style via DWM attributes]] · [[ADR-022 Two shell modes]] · [[ADR-023 One Aroot over a hidden Explorer]] · [[ADR-024 Traffic lights overlay]] · [[ADR-025 Game on another display]] · [[ADR-026 Menu bar and Dock beside a game]] · [[ADR-027 Badges and progress on Dock icons]] · [[ADR-028 Menu bar on every display]] · [[ADR-029 Glass that follows its backdrop]] · [[ADR-030 Taskbar guard and helper processes]] · [[ADR-031 Check for updates]] · [[ADR-032 Menu bar over fullscreen apps]] · [[ADR-033 Reading the airplane mode value]] · [[ADR-034 Weather over the network]] · [[ADR-035 Desktops in Mission Control]] · [[ADR-036 Dock on its own display]] · [[ADR-037 The lock screen is no game]] · [[ADR-038 Displays by identity, Explorer off the UI thread]] · [[ADR-039 Dock hand-over between displays]] · [[ADR-040 One clock per display]] · [[ADR-041 Quick Capture writes in place]] · [[ADR-042 Options shown before they are saved]] · [[ADR-043 Notification stacks and banner actions]] · [[ADR-044 Control Center modules, players and app volumes]] · [[ADR-045 Mission Control on every display]] · [[ADR-046 Live capsule and timer]] · [[ADR-047 App buttons in window previews]] · [[ADR-048 Glass pours out of the Dock]] · [[ADR-049 Dock icons in the compositor]] · [[ADR-050 Coloured glass edge]] · [[ADR-051 Play games on a chosen display]] · [[ADR-052 Glass as macOS 27 draws it]]
- **Planning**: [[Roadmap]]
- **Local only** (not published): `Dev Log/`, `Audits/`, `Inbox/`

## Quick facts
| | |
|---|---|
| Binary | `aroot.exe` (~2.9 MB) |
| Installed at | `%LOCALAPPDATA%\Programs\aroot\aroot.exe` |
| Settings | `%APPDATA%\aroot\config.ini` · workflow: `%APPDATA%\aroot\workflow.ini` |
| Log | `%APPDATA%\aroot\aroot.log` (`AROOT_DEBUG=1` for verbose) |
| Autostart | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` → `aroot` |
| Window class | `arootWnd` |
| Toolchain | Rust `stable-x86_64-pc-windows-gnu` + WinLibs MinGW |
