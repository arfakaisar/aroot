---
tags: [principle, safety]
---
# Game and Anti-cheat Safety

Hard rules. Any change that breaks one of these needs an ADR.

1. **No injection.** Never load a DLL into another process; never patch explorer.exe. The other way round too: what loads
   other programs' code (the Properties sheet) runs in a short-lived helper, not in Aroot (ADR-030).
2. **No global hooks.** No `SetWindowsHookEx`. WinEvents are `WINEVENT_OUTOFCONTEXT` only. Menus close via `WM_ACTIVATE`, not a mouse hook.
   Raw *mouse* input is asked for only while Liquid Glass holds its picture (5 minutes without input) and until the first
   message; never the keyboard, never in game mode ([[ADR-012 Live refraction via screen capture]]).
3. **Never touch game processes.** Process names come from a Toolhelp snapshot. A handle
   (`PROCESS_QUERY_LIMITED_INFORMATION` only) is opened just for non-game processes that own a dock window, once per process.
   A running game's pid (any window filling a display as a game) is never opened either, listed or not (ADR-026).
   One exception: Force Quit opens `PROCESS_TERMINATE` on a non-game dock app after the user confirms ([[ADR-010 Force Quit]]).
   Not touching it either: with `game_display` set, a game on another display than the chosen one makes the *other displays* go off
   until it is closed, and Windows moves it ([[ADR-051 Play games on a chosen display]]).
4. **Disappear during games.** Game list match, a window covering the monitor (a maximized one only on the dock's
   monitor, without a caption), `ABN_FULLSCREENAPP`, or
   `QUNS_RUNNING_D3D_FULL_SCREEN` / presentation mode → every window hidden, rendering + flyout timers stopped.
   The shell's report (`ABN_FULLSCREENAPP`) counts only while some game's window still fills a monitor: a report the
   shell never takes back, or one about a fullscreen app, hides nothing ([[ADR-018 Fullscreen report needs a window]]).
   Exception: a full-screen snip (`XamlWindow` of SnippingTool.exe) and Explorer's Alt+Tab / Task View
   (`XamlExplorerHostIslandWindow` of explorer.exe), known by class **and** program: while one is in front everything stays as
   it was, hidden over a game too. Listed, or in D3D exclusive mode, it still counts as a game (`decide::is_cover`).
   Exception: a window covering its monitor whose class is a desktop app's (browser, Electron, Store app, video
   player) and that is not listed is a fullscreen app, not a game: the bar hides and the Dock comes up from the
   bottom edge ([[ADR-017 Dock over fullscreen apps]]). The menu bar comes down from the top edge only over windows that
   are surely apps, never while a game runs anywhere ([[ADR-032 Menu bar over fullscreen apps]]).
   Exception: the black cover of a second screen that is off (`screen_off_min`) stays; it is a still window with no
   work, and a game on that screen comes to the front there, which removes it. It never covers a whole monitor in
   one window (the last row is a second window), so the shell doesn't take it for a fullscreen app.
   Exception: a game on another display. While the game is not in front, the window in front is on a display no game
   covers, and the game is not D3D exclusive / presentation mode, Spotlight (its shortcut) and the Dock visiting that
   display may come up there; game mode stays on otherwise (no Liquid Glass, no capture, no GPU, menu bar hidden), and
   they go at once when the game comes back to the front ([[ADR-025 Game on another display]]).
   Exception: with `game_other_display` on (default), a game filling one display while another is free (not
   exclusive): game mode stays off and the menu bar and the Dock live on the free display while it runs, with the
   game stats panel there. Nothing of ours on the game's display, no Liquid Glass, the genie on the CPU only (never
   for the game's windows), no previews or Mission
   Control, our shortcuts only while the game is not in front, and the game's pid is protected by window
   ([[ADR-026 Menu bar and Dock beside a game]]).
5. **No GPU.** Direct2D software rendering only ([[ADR-003 Software Direct2D]]). Two exceptions:
   - the genie animation, only while it runs;
   - Liquid Glass ([[ADR-012 Live refraction via screen capture]]). It captures the screen under visible glass and
     works only when something there changes. Our windows are excluded from capture. In game mode the device and every
     capture session are closed and the exclusion is cleared.
   - Not GPU work, listed for completeness: with monitors at mixed refresh rates, animation frames wait for the
     primary's vblank through a DXGI output (no device), only while frames run ([[ADR-016 Pace to the primary display]], [[ADR-040 One clock per display]]).
6. **No idle work.** Event-driven; 0 FPS when nothing moves ([[Event Model]]). Exception: the game stats panel reads its numbers once a
   second on a worker, only while it shows; the FPS comes from a passive ETW session of our own (no driver, opt-in
   permission), also only while it shows ([[ADR-026 Menu bar and Dock beside a game]]).
7. **Yield the CPU.** EcoQoS (E-cores) + low memory priority, unless `eco_mode=false`. Exception: while our own
   animation frames run, the UI thread and the vblank helper it waits for are HighQoS; at rest and in game mode they
   follow the process again ([[ADR-013 Smooth motion]], [[ADR-016 Pace to the primary display]]).
8. **Always give the taskbar back.** On quit, crash (panic hook: the first step, without the heap), or
   `--restore-taskbar`; when Aroot is killed, by its guard, a second process of our own exe that only waits on Aroot
   itself ([[ADR-030 Taskbar guard and helper processes]]).

## Measured
i7-14700HX: idle 0.000 s CPU over 10 s; fullscreen game 0.000 s; ~24–32 MB private RAM.

> [!todo] Still to verify with a real Valorant/Vanguard session — see [[Testing Checklist]].
