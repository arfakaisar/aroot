---
tags: [adr]
status: accepted
date: 2026-12-19
---
# ADR-027 Badges and progress on Dock icons

## Context
On macOS a Dock icon shows its app's unread count and the progress of a download or copy. Windows apps tell the
taskbar the same through the documented `ITaskbarList3` (overlay icon with a description, progress value and state).
The taskbar is hidden while Aroot runs, so nobody sees it.

`ITaskbarList3` has no way to listen in, but its other end is plain window messages. Measured on a private, never
shown desktop, with an app, a relay and a stand-in for Explorer in three processes:
- It takes the first `Shell_TrayWnd`, reads that window's `TaskbandHWND` property and sends `WM_USER + n` messages to
  the window named there: 50, 60, 64 (value, full = 65534), 65 (state), 67, 68, 71, 72, 76–78 (thumbnail buttons),
  79 (overlay icon), 80, 81, 85 (overlay description), 87, and the registered `SHELLHOOK` message for tabs.
- While the first `Shell_TrayWnd` has **no** such property, `HrInit` fails (`E_NOTIMPL`). With the tray host
  ([[ADR-009 Tray host]]) on, that is what apps get: their progress reaches nobody, not even Explorer.
- 76–78, 80, 81 and 85 carry shared memory made for the process that owns the window. The app frees the block and the
  overlay icon as soon as the call returns.
- The object remembers the window. When that window is gone, its next call looks for the taskbar again and finds the
  next one.

## Decision
`dock_badges` (default **off**; Settings › Desktop & Dock › Show badges and progress), part of the tray host.
- The tray host sets `TaskbandHWND` on **its own** `Shell_TrayWnd` and points it at a message-only window on its
  thread (`src/system/taskband.rs`), before it broadcasts `TaskbarCreated`; turning the setting on broadcasts it too.
- Every message goes on to Explorer's own taskbar window and its answer goes back to the app (`SendMessageTimeout`,
  `SMTO_ABORTIFHUNG`, 1 s). A shared block is copied into a new one for Explorer's process, freed after the call.
- A message that is not in the list above is dropped and logged once: its value could be a handle that means
  something else in Explorer.
- The overlay icon is copied into pixels before the call returns.
- Drawn by `src/ui/dockmark.rs` (macOS look). A description with exactly one number in it ("3 unread") is a count: a red
  badge. Any other overlay is drawn as the app's own small picture, never on red
  ([[HIG Motion, Input and Accessibility]] 41). Progress is a capsule bar across the icon: accent, orange where it is paused, full and red after
  an error, still dashes when no amount is known (an endless animation would keep the Dock drawing).

## Undo
Nothing of Explorer's is changed: its property and windows are only read, and it has every call. Turning the setting
off, stopping the tray host or quitting removes the property and closes the window; in a crash both go with the
process. Apps then find Explorer's taskbar by themselves. After `TaskbarCreated` (Explorer restarted) its new window is
looked up for the next call.

## Safety ([[Game and Anti-cheat Safety]])
- No injection, no hook, no timer. The only process handle is Explorer's (for the shared block, as the AppBar calls
  already do). A game that shows progress is never opened: it sends to us.
- Progress is taken in 128 steps and several changes post one message, so a chatty app costs a few small repaints.
- In game mode the calls are still passed on (the apps wait for an answer), but nothing is drawn.

## Limits
- An app that asked for the taskbar before Aroot started keeps talking to Explorer until it makes a new taskbar
  object (many do after `TaskbarCreated`, which the tray host broadcasts). Its icon has no badge until then.
- Apps that show unread items only in their title, tray icon or through Windows notifications have no overlay to show.
- Numbers are recognised from the description, in any language; an app that sends none shows its picture.

## Rejected
- **Setting the property on Explorer's window**: changes Explorer's state, and a crash would leave it broken.
- **Reading the taskbar through UI Automation**: polls, and the hidden Windows 11 taskbar exposes no overlay text.
