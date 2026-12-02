---
tags: [adr]
status: accepted
date: 2026-11-29
---
# ADR-004 Install outside the repo

## Context
Aroot should start at every login. Pointing autostart at `target\release` breaks rebuilds: a running exe is
locked, so `cargo build` fails while Aroot is running.

## Decision
`scripts\install.ps1` copies the build to `%LOCALAPPDATA%\Programs\aroot\aroot.exe` and writes
`HKCU\…\Run\aroot`. It quits the running copy first (`--quit`, which restores the taskbar) and starts the new one.

## Consequences
- Per-user, no admin, no scheduled task.
- The repo stays free to rebuild; installing is an explicit step.
- The in-app "Open at Login" toggle writes the same Run value with the *current* exe path.
