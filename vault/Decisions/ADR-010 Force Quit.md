---
tags: [adr]
status: accepted
date: 2026-12-01
---
# ADR-010 Force Quit

## Context
Arfa wants every menu-bar function to stay in Aroot's own UI, including Force Quit… in the logo menu. That item used
to open Task Manager ([[HIG Menu Bar and Menus]] B8). macOS has a Force Quit Applications window. Ending an app
needs `PROCESS_TERMINATE`, which Safety rule 3 did not allow ([[Game and Anti-cheat Safety]]).

## Decision
Aroot gets its own Force Quit Applications window (`src/ui/dialog.rs`). Rule 3 gets one narrow exception:
- It lists only apps that own a dock window. It never lists games (when `config.ini` can't be read, it skips
  everything), Aroot, explorer or system processes. It never opens handles while listing.
- `PROCESS_TERMINATE` is opened **only after the user confirms** ("Do you want to force “App” to quit?").
  The window first takes a fresh Toolhelp snapshot to check that the PID still runs the same exe.
- "Not responding" uses `IsHungAppWindow`, every 2 s and only while the window is open.
- Holding Alt on the menu item shows **Task Manager** as the alternate item.

## Consequences
- The game rule still holds: game processes never appear and never get a handle.
- Store apps end their CoreWindow process, not ApplicationFrameHost.
- The same exception may later cover "Force Quit *App*" from the Dock with Alt, under the same conditions.
