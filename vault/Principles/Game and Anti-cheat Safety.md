---
tags: [principle, safety]
---
# Game and Anti-cheat Safety

Hard rules. Any change that breaks one of these needs an ADR.

1. **No injection.** Never load a DLL into another process; never patch explorer.exe.
2. **No global hooks.** No `SetWindowsHookEx`. WinEvents are `WINEVENT_OUTOFCONTEXT` only. Menus close via `WM_ACTIVATE`, not a mouse hook.
3. **Never touch game processes.** Process names come from a Toolhelp snapshot. A handle
   (`PROCESS_QUERY_LIMITED_INFORMATION` only) is opened just for non-game processes that own a dock window, once per process.
   One exception: Force Quit opens `PROCESS_TERMINATE` on a non-game dock app after the user confirms ([[ADR-010 Force Quit]]).
4. **Disappear during games.** Game list match, a window covering the monitor (a maximized one only on the dock's
   monitor, without a caption), `ABN_FULLSCREENAPP`, or
   `QUNS_RUNNING_D3D_FULL_SCREEN` / presentation mode → every window hidden, rendering + flyout timers stopped.
   The shell's report (`ABN_FULLSCREENAPP`) counts only while some window still fills a monitor: a report the shell
   never takes back hides nothing ([[ADR-018 Fullscreen report needs a window]]).
   Exception: a window covering its monitor whose class is a desktop app's (browser, Electron, Store app, video
   player) and that is not listed is a fullscreen app, not a game: the bar hides and the Dock comes up from the
   bottom edge ([[ADR-017 Dock over fullscreen apps]]).
   Exception: the black cover of a second screen that is off (`screen_off_min`) stays; it is a still window with no
   work, and a game on that screen comes to the front there, which removes it. It never covers a whole monitor in
   one window (the last row is a second window), so the shell doesn't take it for a fullscreen app.
5. **No GPU.** Direct2D software rendering only ([[ADR-003 Software Direct2D]]). Two exceptions:
   - the genie animation, only while it runs;
   - Liquid Glass ([[ADR-012 Live refraction via screen capture]]). It captures the screen under visible glass and
     works only when something there changes. Our windows are excluded from capture. In game mode the device and every
     capture session are closed and the exclusion is cleared.
   - Not GPU work, listed for completeness: with monitors at mixed refresh rates, animation frames wait for the
     primary's vblank through a DXGI output (no device), only while frames run ([[ADR-016 Pace to the primary display]]).
6. **No idle work.** Event-driven; 0 FPS when nothing moves ([[Event Model]]).
7. **Yield the CPU.** EcoQoS (E-cores) + low memory priority, unless `eco_mode=false`. Exception: while our own
   animation frames run, the UI thread is HighQoS; at rest and in game mode it follows the process again
   ([[ADR-013 Smooth motion]]).
8. **Always give the taskbar back.** On quit, crash (panic hook), or `--restore-taskbar`.

## Measured
i7-14700HX: idle 0.000 s CPU over 10 s; fullscreen game 0.000 s; ~24–32 MB private RAM.

> [!todo] Still to verify with a real Valorant/Vanguard session — see [[Testing Checklist]].
