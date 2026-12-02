---
tags: [guide]
---
# Build and Install

## Prerequisites
- Rust `stable-x86_64-pc-windows-gnu` (pinned by `rust-toolchain.toml`)
- WinLibs MinGW via winget (`BrechtSanders.WinLibs…`) — `scripts\build.ps1` finds it automatically
- No Visual Studio, no admin rights

## Commands
```powershell
# release build -> target\release\aroot.exe
powershell -ExecutionPolicy Bypass -File scripts\build.ps1

# build + install to %LOCALAPPDATA%\Programs\aroot + autostart + start
powershell -ExecutionPolicy Bypass -File scripts\install.ps1
powershell -ExecutionPolicy Bypass -File scripts\install.ps1 -NoBuild

# remove install + autostart (-Purge also deletes %APPDATA%\aroot)
powershell -ExecutionPolicy Bypass -File scripts\uninstall.ps1
```

## Dev loop
1. Edit code.
2. `scripts\install.ps1` — it runs `aroot.exe --quit` on the running copy (which restores the taskbar),
   replaces the installed exe, and starts the new one.

Why the exe is installed outside the repo: [[ADR-004 Install outside the repo]].

## CLI flags
| Flag | Effect |
|---|---|
| `--quit` | close the running instance cleanly |
| `--panel battery\|wifi\|control\|close` | open/close a status panel in the running instance |
| `--restore-taskbar` | bring the Windows taskbar back (after a crash) |
