---
tags: [adr]
status: accepted
date: 2026-12-14
---
# ADR-026 Menu bar and Dock beside a game, with game stats

## Context
[[ADR-025 Game on another display]] made a free display usable during a game (Spotlight and a visiting Dock), but
the menu bar stayed hidden and the Dock only visited. Arfa plays fullscreen on the AOC (primary) and works on the
laptop screen next to it. On macOS a game in full screen on one display leaves the others as they are: menu bar,
Dock and all. He also wants the game's frame rate, CPU and GPU load and temperatures on the free display while it
runs.

## Decision
### Menu bar and Dock move to the free display (`staged`)
When a game fills one display, another display is free of games, the game is not D3D exclusive / presentation mode
and `game_other_display` is on (default), **game mode stays off** and the menu bar and the Dock live on the free
display for as long as the game runs (`game_mode.rs::set_stage`, `home_monitor`): the bar at its top, the Dock at
its bottom with the usual hide and show. Bar menus, panels, Spotlight, banners: all there. The display they use is
kept while it stays free, else the primary if free, else the largest free one. When the game ends (its window no
longer fills its display) they go back (`end_stage`). A game on every display, or exclusive mode: full game mode as
before (everything hidden; ADR-025 for the free display when the setting is off).

Detection keeps measuring against the primary (`det_mon`): with the AppBar gone from the primary, a maximized
frameless window there would otherwise start to count as a game, moving the bar back and forth. A moment without a
window in front keeps the state (the shell's report moves with the AppBar).

On a display other than the one measured, a window counts only when it fills the whole display without a caption, and a
maximized one only when it is a listed game: otherwise a maximized app beside a fullscreen app switched game mode on.

When a game that had everything hidden leaves a display free, the stage waits 600 ms and looks again
(`STAGE_SETTLE`): a closing game drops its exclusive mode a moment before its window goes, and the bar and the Dock
moved to the other display and straight back.

While staged, everything that would touch the game or use the GPU stays off:
- nothing of ours on a game's display: no Dock trigger strip there, no black screen cover, Spotlight falls back to
  the bar's display, desktop widgets rest;
- no Liquid Glass capture (the glass hosts fall back to the DWM effect graph), the genie on the CPU warp only (no
  device, at most 4 threads; never for the game's windows or a window touching its display: `genie_place`), no
  unibody bar colour sampling, no window previews and no Mission Control (no thumbnails of the game);
- the game's process id is known (`sysinfo::set_game_pids`, from its window): `ProcCache::info` opens no handle to
  it even when it is not listed, Force Quit leaves it out, Window style never touches it, its menus are not read,
  Window menu commands don't target it, no queued menu shortcut is sent to it, the location hook never follows it;
- our shortcuts (Spotlight, Mission Control, the switcher, Ctrl+Alt+F2/F3, the shell keys) are registered only
  while the game is not in front, so the game gets every key;
- a menu or panel still open when the game comes back to the front closes.

### Game stats panel (`ui/perf`)
A small glass panel at the top left of the free display, under the menu bar (the top right is the banners'): FPS
with a minute's sparkline, CPU and GPU load with sparklines, CPU and GPU temperature. Widget family size and corner
(`radii::WIDGET`, 232 × 148 pt), widget type (11 pt capitals, a 34 pt number, 12 pt rows). Drag it anywhere on
that display (kept below the menu bar; `game_stats_at` in config.ini). It shows only while
staged, if `game_stats` is on (default); its close button or Window › Hide Game Stats hides it for this game.
The numbers are read on a worker thread once a second that exists only while the panel shows; hidden, nothing runs.

Sources (`system/perf`), none a driver, none touching the game:

| value | source | on Arfa's PC (i7-14700HX, RTX 5060 Laptop + UHD) |
|---|---|---|
| CPU load | `GetSystemTimes` | works |
| GPU load | PDH `\GPU Engine(*)\Utilization Percentage`: per adapter the busiest engine, summed over processes (Task Manager's number), on the adapter the game's pid uses | works (63 % with Silver Palace) |
| GPU temperature | `D3DKMTQueryAdapterInfo(KMTQAITYPE_ADAPTERPERFDATA)` (WDDM 2.4+, Task Manager's number) of the game's adapter | 69.5 °C on the RTX 5060; the UHD reports none |
| CPU temperature | HWiNFO's shared memory (`Global\HWiNFO_SENS_SM2`) when HWiNFO runs; else ACPI `\Thermal Zone Information(*)\Temperature`, only once it moves | none (no ACPI zones): "—", hover says why |
| FPS | ETW: `Microsoft-Windows-DXGI` `Present_Start` (42) and `PresentMultiplaneOverlay_Start` (55) events of the game's pid, in our own real-time session `Aroot Frame Rate`, rated by the events' own time stamps over the newest second (not by arrivals: ETW delivers in ~1 s batches); 1% low = 99th-percentile frame time over 10 s; "rendered" = NVIDIA PC Latency `PCLStatsEvent` SimulationStart markers (provider `0D216F06-82A6-4D49-BC4F-8F38AE56EFAB`, Reflex games) in the same session, so frame generation shows as e.g. 72 with 36 rendered | needs the permission below |

NVML was not needed: D3DKMT gives the NVIDIA GPU's temperature without loading NVIDIA's library.
CPU temperature without a driver is only what Windows exposes; kernel drivers that read the MSRs (WinRing0,
LibreHardwareMonitor's) are on Microsoft's vulnerable-driver blocklist and anti-cheats flag them, so never.

### FPS permission
A real-time ETW session needs an administrator token or the **Performance Log Users** group (S-1-5-32-559). Aroot
never runs elevated. "Enable" in the panel (or Settings › Games › Show FPS › Allow…) runs `aroot --admin perf-users
<user SID>` once (UAC; the SID is validated as `S-1-5-21-…`), which adds the account to the group
(`NetLocalGroupAddMembers`). Group membership is in the sign-in token, so it works after signing out and in again;
the panel says so meanwhile. The session starts only when this sign-in may (`etw::permission`, never a failing
attempt), only while the panel shows, and stops when it hides; a session left by a crash is stopped by name at
start and before each new one.

Passive ETW consumers and anti-cheats: the session only receives events DXGI writes for every process; nothing is
opened, injected or hooked in the game. It is how Intel PresentMon, NVIDIA FrameView, CapFrameX, AMD's OCAT and the
Xbox Game Bar's performance widget measure frame rate (the Game Bar's "Request access" is this same group
membership, also effective after a sign-out). No anti-cheat is known to flag such a consumer.

## Safety
- Rule 4 changes: with a free display the bar and Dock stay up there during a game. Nothing of ours is on, over or
  touching the game's display, and exclusive mode / a game on every display still hides everything.
- Rule 3 is stricter than before: the game's pid is protected by window, not only by the game list.
- Rule 5: no capture and no GPU while staged (Liquid Glass off, DWM glass; the genie on its CPU warp, 2026-12-15:
  Arfa missed it when minimizing on the laptop while Silver Palace ran on the AOC).
- Rule 6: the panel's 1 s reader is the only periodic work, and only while it shows. The bar's minute clock runs.
- ETW: a user-mode consumer of public provider events (no driver), with an opt-in, one-time permission.

## Not covered
- A fullscreen app (browser F11) on the free display during a game: the bar stays over it.
- The game going windowed with Alt+Enter while in front is seen on the next focus change (no location hook on it).
- Not yet verified with Vanguard / Valorant (see [[Testing Checklist]]).
