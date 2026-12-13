---
tags: [adr]
status: proposed
date: 2026-12-13
---
# ADR-021 Window style via DWM attributes

## Context
Arfa wants the whole Windows UI to look like macOS, not only the Dock and the menu bar. [[ADR-020 Windows-wide macOS look]]
covers what Windows publishes as per-user settings (light/dark, accent, pointers, wallpaper). Other apps' windows still
look like Windows: square or Windows-rounded corners, title bars in Windows' colours (the accent when "Show accent
colour on title bars" is on), Windows' window border. The caption buttons, File Explorer's insides and every app's own
controls are drawn inside other processes; changing those needs injection ([[Game and Anti-cheat Safety]] rule 1)
and stays out of reach.

What is in reach: DWM, not the app, draws the frame of every top-level window, and it takes a few documented
attributes per window through `DwmSetWindowAttribute`. Tested on this PC (Windows build 26300): the call from another
process on a top-level window it does not own returns S_OK for `DWMWA_USE_IMMERSIVE_DARK_MODE` (20),
`DWMWA_WINDOW_CORNER_PREFERENCE` (33), `DWMWA_BORDER_COLOR` (34), `DWMWA_CAPTION_COLOR` (35), `DWMWA_TEXT_COLOR` (36)
and `DWMWA_SYSTEMBACKDROP_TYPE` (38). 20, 33 and 38 read back with `DwmGetWindowAttribute`; 34–36 are write-only
(E_INVALIDARG on read). Only the window handle is needed, no process handle.

## Decision
Settings > Appearance gets a group **Windows** under "macOS look". **Window style** (off by default) styles other
apps' windows through those attributes, at once and while it stays on:

| Choice | Default | Attribute and value |
|---|---|---|
| Rounded corners | on | 33 = `DWMWCP_ROUND` (2). A window that asked for `DWMWCP_ROUNDSMALL` keeps it |
| Title bars follow appearance | on | 20 = 1 in Dark mode, 0 in Light (Windows' app mode, `AppsUseLightTheme`, which apps' content follows). Without a backdrop also 35/36: light caption #F6F6F6 with text #1D1D1F, dark caption #202020 with text #E5E5E7 (COLORREF 0x00F6F6F6 / 0x001F1D1D, 0x00202020 / 0x00E7E5E5). Never the accent |
| Border | Hairline | 34: Hairline = #C6C6C8 light / #4A4A4D dark (0x00C8C6C6 / 0x004D4A4A), None = `DWMWA_COLOR_NONE` (0xFFFFFFFE), Default = not touched |
| Backdrop | Off | 38: Off = not touched, Mica = `DWMSBT_MAINWINDOW` (2), Acrylic = `DWMSBT_TRANSIENTWINDOW` (3). An app's own backdrop (Mica, Acrylic, Mica Alt) or an explicit `DWMSBT_NONE` is kept; where a backdrop shows, the title bar gets no solid colour (35/36 left alone) so the material shows through |

Which windows: the Dock's app windows (`is_app_window`: visible, not a tool window, unowned, not cloaked, titled, not
Aroot's own, not Progman / WorkerW / the taskbar), and of those only framed ones (`WS_CAPTION` or `WS_THICKFRAME`)
that don't fill their monitor, and not of a skipped class: console hosts (`ConsoleWindowClass`, `PseudoConsoleWindow`:
conhost accepts the values and puts its own back at once, tested) and game-engine windows (`UnrealWindow`,
`UnityWndClass`, `SDL_app`, `GLFW30`, `Valve001`, `CryENGINE`, ...).

When: a pass runs on events that already arrive, never on a timer: the Dock's window-list rescan (shell hook
window created/destroyed, out-of-context WinEvents for cloak/uncloak/minimize), Windows' light/dark broadcast
(`WM_SETTINGCHANGE` "ImmersiveColorSet"), a change in Settings or Reload, and leaving game mode. A window already
styled for the current choices and appearance costs no DWM call.

Record and revert: every value we set is recorded per window with what goes back. For 20, 33 and 38 that is the
window's own value, read first (and updated when the app later sets one of ours itself: its new choice is what goes
back); for the write-only colours it is `DWMWA_COLOR_DEFAULT` (0xFFFFFFFF). A value the window already has is not
set and not recorded. Off, Quit, log-off and the panic / unhandled-exception handlers put back only what we set
(the crash path never waits for the record: if it is busy, the next start does it). The record is also kept in
`%APPDATA%\aroot\window-style.txt` (window, pid, exe, attribute=value to put back), written only when it changes; a
session that died without cleaning up (killed, power loss) is undone at the next start or by
`aroot --restore-window-style` (`scripts\uninstall.ps1` runs it), only for windows that are still the same window
of the same exe.

## Safety ([[Game and Anti-cheat Safety]])
- Rule 1 (no injection): only `DwmSetWindowAttribute` / `DwmGetWindowAttribute` on window handles. The values go to
  DWM, which draws the frame; nothing is loaded into or written to another process.
- Rule 2 (no global hooks): no new hook. The passes ride the existing out-of-context WinEvents and the shell hook.
- Rule 3 (never touch game processes): no process handle is opened for this feature; the exe name comes from the
  Dock's Toolhelp snapshot cache. Windows of listed games (every process while the game list is unknown) are left
  out by name. When game mode begins, the process in front is barred for the session (pid + exe): its windows are
  never styled again, and windows of it that were styled before (an unlisted game that started windowed) are
  forgotten, not put back, so it is not touched at all. A game added to the list later is forgotten the same way.
  Full-screen windows and engine classes are skipped even when not listed.
- Rule 4 (disappear during games): in game mode no pass runs; windows created meanwhile are left alone until the
  game is gone. Reverting other apps' windows on game-mode entry is not needed for safety (those values live in DWM,
  not in any process) and would itself be work during the game, so it is not done.
- Rule 5/6 (no GPU, no idle work): the calls are a few DWM requests per new window; nothing runs at rest. Mica and
  Acrylic are drawn by DWM for the app's window, as when the app asks for them itself.

## Consequences
- Other apps' frames read much closer to macOS: rounded, neutral title bars that follow light/dark, a soft edge.
- Limits: apps that draw their own title bar (Chromium/Electron browsers and apps, UWP/WinUI, many Store apps)
  ignore the caption and text colours (corners, border and backdrop still apply). Mica and Acrylic show only where
  the app's own background is transparent (its title bar area at least, most apps nothing more). An app can set the
  same attributes itself afterwards and wins; we don't fight it (a window is restyled only when the choices or the
  appearance change). Elevated windows refuse the call from a non-elevated Aroot (UIPI): ignored, nothing recorded.
  A colour an app had set itself on 34–36 comes back as DWM's default, since it can't be read.
- Caption buttons, menus, controls inside apps, File Explorer's contents and Start keep their Windows look.
- Check: `aroot --winstyle-test [dir]` styles a hidden window of a helper process and reads the values back
  (never a window on screen); unit tests cover the plan, the colours, the filter and the record file.
- Proposed row for [[Design Guidelines]] › Decided adaptations:

  | Window style | "Windows" in Settings > Appearance styles other apps' window frames through DWM attributes: round corners, title bars in neutral light/dark (never the accent), a hairline edge, optional Mica/Acrylic; off by default, reverted on Off/Quit ([[ADR-021 Window style via DWM attributes]]) | macOS window chrome is neutral and follows Dark mode; DWM's per-window attributes are the only part of other apps' frames reachable without injection |
- Linked: [[Configuration]] keys `window_*` and `--restore-window-style`.
