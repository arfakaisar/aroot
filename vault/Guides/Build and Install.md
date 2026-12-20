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

## Published build and CI
- `AROOT_PUBLIC_BUILD=1` (use `CARGO_TARGET_DIR=target\public`) builds the exe as published: no machine-local
  extensions and no developer tooling (`cfg(aroot_dev)` off).
- `.github/workflows/ci.yml`: every push to `main` and every pull request builds, tests and runs
  `cargo clippy -- -D warnings` on `windows-latest` (published configuration) and keeps the exe as an artifact.
- `.github/workflows/release.yml`: pushing a tag `vX.Y.Z` (must match `Cargo.toml`) builds, tests, and attaches
  `aroot.exe` + `aroot-notify.exe` (the notification helper, [[Notification Takeover]]) + `aroot_bgtask.dll` (its background task) + `SHA256SUMS.txt` to a **draft** release; write the notes and publish it by hand.

## Dev loop
1. Edit code.
2. `scripts\install.ps1` — it runs `aroot.exe --quit` on the running copy (which restores the taskbar),
   replaces the installed exe (and `aroot-notify.exe` next to it), and starts the new one. If Aroot's package
   identity was registered before, it points it at the install folder again (`aroot --identity install`).
   Building needs `windres` (MinGW-w64 binutils, on PATH with WinLibs) for the helper's manifest.

Why the exe is installed outside the repo: [[ADR-004 Install outside the repo]].

## CLI flags
| Flag | Effect |
|---|---|
| `--quit` | close the running instance cleanly |
| `--panel battery\|wifi\|control\|close` | open/close a status panel in the running instance |
| `--restore-taskbar` | bring the Windows taskbar back (after a crash) |
| `--guard <pid>` | internal: gives the taskbar back if the Aroot with that process id is killed ([[ADR-030 Taskbar guard and helper processes]]) |
| `--properties <pid> <page\|-> <path>...` | internal: the "Get Info" sheet, in a process of its own |
