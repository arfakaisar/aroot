---
tags: [adr]
status: accepted
date: 2026-11-30
---
# ADR-007 Workflow features: IPC, hotkey, and local extensions

## Context
Arfa opens many projects a day, keeps his dates in Obsidian, captures ideas mid-game or mid-stream, and drives
scripts that need to show a status or hide the UI. These features need things Aroot didn't do before: talking to
other processes, a global hotkey, and reading another app's UI (terminal tabs). Each of these touches
[[Game and Anti-cheat Safety]], so it needs a decision.

## Decision
- **IPC = `WM_COPYDATA` to a hidden message-only window** (`arootWorkflow`, `HWND_MESSAGE`). The client is the same
  exe with a flag (`--event`, `--status`, `--focus`, `--ui-hide`, `--capture`). It sends one message with a
  1 s `SendMessageTimeout` and exits. If Aroot isn't running, it exits 0 silently, so a calling script or hook never fails.
  The receiver only queues the event and posts `WM_APP_WORKFLOW` to the control window. The work then runs in the
  normal message loop, outside any `RefCell` borrow (see [[Architecture Overview]], Re-entrancy).
- **Local extensions** (`src/features/ext.rs`): optional modules in `src/features/local/` that are not published,
  compiled in when present (`build.rs` sets `cfg(aroot_local)`). They get IPC events of kinds the public code
  doesn't know, may show one menu bar item with its own menu, and may open projects their own way. The same safety
  rules apply to them. Published builds have none.
- **Attention uses the existing path.** An extension that needs attention calls `FlashWindowEx` on the window.
  The shell's `HSHELL_FLASH` then makes the dock bounce, the same way as any app that asks for attention.
- **Quick Capture uses `RegisterHotKey`.** It is a hotkey registration handled by the system, not a hook
  (`SetWindowsHookEx`), so principle 2 holds. It is **unregistered in game mode**, so it can never compete with game
  input. The capture window is a normal, non-layered popup so a native `EDIT` control works (IME, selection,
  clipboard). Windows 11 corners and a dark frame come from DWM attributes.
- **Terminal tabs via UI Automation** (extensions only, on a click): UIA is the out-of-process accessibility
  API, so nothing is injected, and it never runs while idle or in a game.
- **Own calendar panel instead of Win+N.** The clock opens a `PanelKind::Calendar` in the existing panel system
  (glass, rows, hover), with dates from the vault. The Windows notification center stays one click away.
- **Settings in `%APPDATA%\aroot\workflow.ini`**, separate from `config.ini` (its own format, re-read when its mtime
  changes, no restart).
- **No new crates**, and no new `windows` features: `COPYDATASTRUCT` is declared locally.

**Revised the same day after Arfa's review:** On Air + Privacy Shield were removed ("bloatware"), and the
Today bar item was merged into the calendar panel.

## Consequences
- Still no injection, no global hooks, and no idle work. The new work runs only when something happens: an IPC
  event, a click, the existing minute tick, or a hotkey press.
- Each IPC call is a short process start (~10–30 ms); callers that fire often should batch.
- `--ui-hide` releases the app-bar space temporarily, so automation (e.g. Studio *File → Publish* clicks) sees the
  same coordinates as a desktop without Aroot.

Code: `src/features/` (`ipc.rs`, `ext.rs`, `projects.rs`, `today.rs`, `capture.rs`, `settings.rs`, `winfind.rs`).
