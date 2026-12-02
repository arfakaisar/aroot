---
tags: [adr]
status: accepted
date: 2026-11-29
---
# ADR-005 Rebrand to aroot

> The display name is now **Aroot** (capital A): [[ADR-014 Brand name Aroot]]. Identifiers below are unchanged.

## Context
The project started as "DockBar" with an Indonesian UI. It now lives in the `aroot` GitHub repository.

## Decision
Rename everything to **aroot** and switch all UI text, comments, docs, and scripts to English.

| Item | Before | After |
|---|---|---|
| Binary | `dockbar.exe` | `aroot.exe` |
| Window class | `DockBarWnd` | `arootWnd` |
| Mutex | `Local\DockBar.SingleInstance` | `Local\aroot.SingleInstance` |
| Settings dir | `%APPDATA%\DockBar` | `%APPDATA%\aroot` (auto-migrated) |
| Log | `dockbar.log` | `aroot.log` |
| Debug env | `DOCKBAR_DEBUG` | `AROOT_DEBUG` |
| Install dir | `%LOCALAPPDATA%\Programs\DockBar` | `%LOCALAPPDATA%\Programs\aroot` |
| Run value | `DockBar` | `aroot` (old value removed) |
| Menu titles | Arsip/Edit/Tampilan/Jendela/Bantuan | File/Edit/View/Window/Help |
| Clock | regional day/month names | English (`en-US`) day/month names |

## Consequences
- `config.rs` migrates `config.ini` + `taskbar_state.txt` once and deletes the old folder.
- `install.ps1` quits any old `dockbar.exe`, removes its install folder and Run value.
- Old `config.ini` values in Indonesian (`ya`/`tidak`, `gelap`/`terang`) are no longer parsed; the config is
  rewritten with English comments on first load.
