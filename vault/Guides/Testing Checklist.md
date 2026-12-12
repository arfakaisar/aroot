---
tags: [guide, testing]
---
# Testing Checklist

Rule: never inject keystrokes while the user is actively typing — check idle time first, prefer `--panel` and
URIs over simulated keys.

## Verified
- [x] Dock corners clean (antialiased, no square artifacts) — pixel-zoom check
- [x] Icons without white tiles; silhouette shadows
- [x] Control Center: brightness (WMI) and volume read correctly
- [x] Wi-Fi panel: connected SSID, switch state
- [x] Battery panel: %, power mode
- [x] Quick Settings (Win+A) at top right, correct from the first frame via cache
- [x] Notifications (Win+N) at top right
- [x] Search (Win+S) at top center, clamped above the dock
- [x] Idle CPU 0.000 s / 10 s; ~32 MB private
- [x] Build + install from the new repo location; autostart entry written
- [x] Window preview card on hover (live thumbnail of a minimized window, title, close button)
- [x] Idle after the smart dock change: 0.000 s CPU / 10 s, ~20 MB private
- [x] Smart hide: floating window → dock shown; window dragged onto the dock → hidden + pill; maximized → hidden + pill
- [x] Genie minimize (WinForms test window) lands in its dock icon; no dock dip
- [x] Genie v2 (CPU warp): smooth curved edges, rounded corners, no strips; 3–6 ms/frame; capture 30–55 ms
- [x] Reverse genie when clicking the icon of a fully minimized app (posted dock click, WinForms window)

- [x] Unibody menu bar (2026-12-02, own test windows + `aroot --screenshot`): dark `8,7,12`, light `243,243,243` and
  tinted `32,80,140` tops matched to the pixel, text white/black/white; striped top edge-extended with the bands
  aligned; bar clear again after close; real use: Opera GX maximized and two snapped Terminals filled
- [x] Work area reserved again (`0,48,2560,1600`); a test AppBar from another process still works
- [x] Title bar dropped under the bar (simulated `EVENT_SYSTEM_MOVESIZEEND`) moves to the bar's edge; one lower down is left alone
- [x] Idle after the unibody bar: 0.000 s CPU / 10 s
- [x] Appearance rule: light (243) window under a dark system keeps the bar clear; dark and blue windows still join
- [x] Desktop switch (Win+Ctrl+→/←, full-res captures): each desktop slides with its own bar (logo + status), both
  directions; app menus come back on arrival; idle 0.000 s

## Not yet verified
- [ ] Unibody bar by hand: maximize/restore Chrome, Explorer (Mica), VS Code, a light app; Snap Layouts halves and
  thirds; minimize a maximized app to the Dock and back (no clear flash); drag a window's title bar up under the bar
  and drop it; snap by dragging to the top edge (must maximize, not be pushed down)
- [ ] 4-finger swipe between desktops (slow, held, and cancelled halfway): bar slides with each desktop, app menus
  fade in on arrival; Alt-Tab and Task View don't list an extra Aroot window
- [ ] Spotlight: magnifier, Ctrl+Space; Ctrl+K actions (Run as Administrator, Show in Explorer, Copy Path), Ctrl+1–4 filters, Windows section (Switch To), `C:` + Tab, `> cmd`, units, clipboard history once turned on; typing, ↑↓, Return opens and the app comes to the front, Ctrl+Return,
      Esc clears then closes, click outside closes, IME; hidden in game mode.
- [ ] Control Center: Bluetooth label / right-click opens the device list; connect + disconnect headphones;
      Sound output button switches the output; Focus, Hotspot, Screen Mirroring; Esc goes back, then closes.
- [ ] App menus: Chrome/Opera, File Explorer (Go menu), Terminal, VS Code, Discord items reach the app;
      a Win32 app (Notepad++/regedit) shows its own menus; Help search field.
- [ ] Dock: drag an exe/.lnk/folder into a gap pins it; drop files on a .lnk pin; Trash/Empty Trash with the
      UI staying live; folder icon click closes its stack; double-clicking an app starts it once.
- [ ] Restart… / Shut Down… / Log Out… show Aroot's alert with a countdown (choose Cancel; Esc cancels).
- [ ] About This PC window (data, More Info…, Esc closes); Force Quit… window (list, arrows, confirm sheet: choose Cancel).
- [ ] Wi‑Fi: join a new secured network with the password sheet; wrong password shows "Incorrect password"; Other… joins a hidden network; right-click Forget / Auto‑Join; Alt-click details.
- [ ] Bluetooth: Nearby Devices finds a device in pairing mode; pair with the code sheet; Forget This Device.
- [ ] Display: Night Shift toggle; HDR toggle; Screen Mirroring modes with an external monitor.
- [ ] Toggle Wi-Fi / Bluetooth radio from Control Center
- [ ] Connect to another Wi-Fi network from the panel
- [ ] Dark mode toggle (registry + broadcast)
- [ ] Power mode switching
- [ ] Slider dragging with the mouse (brightness/volume)
- [ ] Autostart after an actual reboot
- [ ] Game mode with real Valorant (Vanguard)
- [ ] Config migration from `%APPDATA%\DockBar` on a clean machine
- [ ] Smart dock by hand: reveal from the bottom edge over a maximized window, conceal on leave
- [ ] Genie zoom fallback: restore a window that was minimized before Aroot started
- [ ] Genie of a maximized 2560-wide window: frame time (expected ~10 ms at the start)
- [ ] Preview: slide between running apps, middle-click close, click a minimized window
- [ ] Fullscreen app (Edge/Chrome F11, YouTube full screen, VLC): menu bar gone, no pill; rest on the bottom edge →
      the Dock slides up over it, leaves again when the pointer goes; Dock menu and Ctrl+Space work over it; Esc out
      of full screen → bar back (debug log `game-eval ... game=false full_app=true`)
- [ ] A fullscreen game not in the list (Unity/Unreal borderless): still game mode, nothing shows at the bottom edge
- [ ] Spotlight opens on the display in use: the laptop while the Dock visits it, the pointer's display otherwise
- [ ] Genie for Win11 Notepad: an automated `SC_MINIMIZE` on it produced no `EVENT_SYSTEM_MINIMIZESTART` in Aroot's
      log (a WinForms window did). Check by hand with the title-bar button on Notepad, Opera, Explorer.
- [ ] Genie robustness pass (2026-11-30), by hand:
  - [ ] Clicks go through the GPU genie: click a window behind it during the animation (it gets the click).
  - [ ] Window on a second monitor: pours across to the dock's monitor and back; never vanishes; no game mode
        (debug log: no `game-eval ... -> true`); maximized there → square corners, normal → rounded at that DPI.
  - [ ] Win+M with 5+ windows: one genie plays to the end, no freeze (debug log: `minimized in a burst`); each
        window then restores with a real genie (`captured minimized`).
  - [ ] Click the icon while the window still pours in: it turns around smoothly. Double-click during a restore:
        no pop, no zoom on top.
  - [ ] Restore, then minimize again right after it lands: a real genie both ways (no zoom fallback).
  - [ ] Restore via Alt+Tab / taskbar while the minimize genie plays: the genie disappears at once.
  - [ ] 5K/6K (or 2× scaled 4K) maximized window: minimize + restore show the genie (no blink, no zoom fallback).
  - [ ] Restore genie, then start a game (or listed game exe) right away: the window does **not** pop in front.
  - [ ] Fullscreen game started while a genie runs still enters game mode (≤ 0.3 s after the genie).
  - [ ] GPU memory: Task Manager "Dedicated GPU memory" of Aroot drops back after the animation, and the device
        goes 8 s after the last genie, also when a minimize got no genie (window not in the dock).
  - [ ] Windows Terminal with `opacity` set only in the default profile, and with `unfocusedAppearance.opacity`:
        the genie uses the profile's value (debug log `look=Tinted(..)`).
- [ ] Terminal genie, seamless (2026-11-30 evening), by hand:
  - [ ] Click Terminal's dock icon (active): the genie starts on the exact window, no blink (`live minimize`).
  - [ ] Minimize button: blurred stand-in, then the genie with the live blur (animated wallpaper keeps moving
        behind it, no seam); note `frames on gpu` (target ≈ 6 ms at 165 Hz).
  - [ ] Restore (also after an Aroot restart): live blur, no seam, no wallpaper frozen inside.
  - [ ] Transparency effects off / energy saver: still a correct genie (matte fallback).
  - [ ] Black-edged frameless app (e.g. a borderless player) minimized before Aroot saw it: no edge cut off.
  - [ ] CPU fallback (force with a GPU failure, or a machine without D3D11): restore starts without a stale frame.

- [ ] Bug-fix pass (2026-11-30), by hand:
  - [ ] Hover an app with 5+ windows on a small/high-DPI screen: the preview card fits, no crash.
  - [ ] `config.ini` saved as UTF-16 (PowerShell 5 `>>`): settings and pins survive a restart.
  - [ ] Kill Aroot in Task Manager, start it with `hide_taskbar=false`: the taskbar comes back.
  - [ ] `uninstall.ps1` after a crash: taskbar restored.
  - [ ] Second launch while running: no message box, no extra dock icon.
  - [ ] Click an active app's icon repeatedly with 3 windows: cycles through all three.
  - [ ] Desktop focused → menu bar "Quit"/"Close Window" are disabled; no Shut Down dialog.
  - [ ] An app that flashes its taskbar button: 3 bounces, then an orange dot; clears on activation.
  - [ ] Drag icons to reorder; drag a running app among pins (pinned); drag a pin up and release (removed).
  - [ ] 30+ items or a portrait monitor: icons shrink to fit, no blur on the neighbouring monitor.
  - [ ] Narrow screen / long app name: menu bar truncates, right-side icons stay clickable.
  - [ ] Wi-Fi/Bluetooth toggles: UI never freezes; denied access reverts the toggle and opens Settings.
  - [ ] Plug in headphones with Control Center open: the volume slider follows the new device.
  - [ ] Brightness drag is smooth and changes the screen.
  - [ ] Wi-Fi panel: list fills in after the scan; connect shows "Connecting…" then the result; Disconnect works.
  - [ ] Now Playing shows the current track (Spotify / browser); play/pause icon follows.
  - [ ] Leave Notifications open > 2 min, close, reopen: still placed at the top.
  - [ ] Change resolution / scale / refresh rate: dock, bar, open panel re-layout; animations use the new rate.
  - [ ] Two monitors, the slower one primary (75 Hz + 165 Hz): `AROOT_PROF=1` dock runs at the primary's rate,
        gap max ≈ one refresh. Unplug: laptop primary, back to the compositor clock (165).
  - [ ] Plug a monitor in / switch the primary: Explorer's taskbars stay hidden; dock and bar move to the primary.
  - [ ] Settings dragged to a monitor of another scale: no `liquid glass: off/on` in the log, menus stay open.
  - [ ] A maximized frameless app (Discord, Obsidian) on the second monitor: no game mode.
  - [ ] Pointer to the middle of the second monitor's bottom edge: the Dock comes up there at that monitor's scale;
        hover magnifies, right-click menu and previews open on that monitor; leaving it, the Dock slides away and is
        back on the primary. Unplug the monitor during a visit: the Dock is home.
  - [ ] Leave the laptop screen alone 5 min (pointer and front window on the monitor): it turns black, the Dock
        and bar stay (no game mode). Pointer onto it or Alt+Tab to a window there: on at once. A video playing in a
        window on the laptop keeps it on; a desktop-only laptop goes black even then.
  - [ ] Ethernet cable in / out: the bar icon turns into ‹•••› / Wi‑Fi arcs within a second; the Wi‑Fi panel shows
        the Ethernet row while wired. Tailscale/VPN as the best route keeps the Wi‑Fi icon.
  - [ ] Cable out with Wi‑Fi off (no link left): the icon goes offline (dim arcs) within a second, not only once
        another network connects. Same after closing the lid on a cable and opening it elsewhere (2026-12-12).
  - [ ] Wi‑Fi switched off / out of range while on Wi‑Fi: offline within a second; back on reconnect.
  - [ ] Edit `menubar=false` + "Reload Aroot": Aroot restarts without the menu bar (and back).
  - [ ] Turn transparency effects off: glass switches to the solid fallback at once.
  - [ ] Trash icon switches between empty and full.
  - [ ] Idle CPU still 0.000 s / 10 s with panels closed (worker threads asleep).

- [ ] Area 1 Foundation (2026-12-01), by hand:
  - [ ] Menus: check glyph, disabled items in tertiary grey, highlight radius, a long window title ends in "…".
  - [ ] Windows contrast theme (Settings > Accessibility > Contrast themes): bar, dock, menus and panels opaque in
        system colours with borders; back to normal when turned off.
  - [ ] "Animation effects" off: no genie, dock intro or bounce; dock slides without overshoot.
  - [ ] Transparency effects off: opaque glass with a hairline, no sheen.
  - [ ] Pick a Windows accent colour: menu highlight, switches and selection follow it (`accent=auto`).
  - [ ] Light wallpaper: menu bar text turns black; mid-tone wallpaper doesn't flicker between the two.
  - [ ] Start Aroot while a game is in front: nothing appears until the game closes.
  - [ ] Quick Capture into a note saved as ANSI or open in an editor: note intact, line endings kept.
  - [ ] Drag an app that is quitting among the pins: the pin stays after it quits.

### Areas 2–6 by hand (2026-12-01)
- [ ] Menus: hover a row with ▸ → submenu opens beside it; move diagonally into it → it stays open; ←/→/Esc work;
      typing letters jumps to a row; a long Window menu scrolls; a chosen row blinks, then the menu fades.
- [ ] Hold Alt in the Window menu → "Minimize All"; logo menu → "Reload Aroot" replaces "Aroot Settings…".
- [ ] Desktop in front (or an app run as administrator): File/Edit/View items are dimmed.
- [ ] App menu → About opens the Properties dialog on Details (also for Store apps such as Terminal).
- [ ] Dock icon menu: windows ✓/◆, Options ▸ Open at Login adds/removes a Startup shortcut, Show All Windows
      opens the preview card, Hide / Alt: Hide Others, Quit.
- [ ] Tray: ⌄ opens the icon strip; hover shows the name; double-click opens the app (Discord, Steam…),
      right click shows its menu, Ctrl+click pins it to the bar, "…" = Show in Menu Bar checklist; the strip
      closes when the app comes to the front or on a click elsewhere; a pinned icon in the bar also double-clicks;
      restarting Explorer brings the icons back after ~2 s; maximized windows still stop below the bar.
- [ ] Settings → General: *Hide the Windows taskbar* off shows the taskbar at once, on hides it again;
      Menu Bar → *Show the menu bar* restarts Aroot.
- [ ] **Vanguard**: Valorant runs with the tray host on; vgtray's icon is listed; no anti-cheat complaint.
- [ ] Settings window: every control applies at once; Games → Add Running App…; Esc / Ctrl+W close; Ctrl+Tab
      switches panes; hidden by game mode.
- [ ] Quick Capture: type, click away, reopen → draft still there; Enter → "✓ Saved to …"; Esc clears, Esc closes.
- [ ] Ctrl+Alt+F2 opens the logo menu with the first row lit; Ctrl+Alt+F3 puts a focus ring on the dock.
- [ ] Drag a file onto an app icon (opens with it), onto Trash (Recycle Bin), onto Downloads (copies).
- [ ] Dock on smart-hide while an app flashes → the dock comes up, bounces, goes away again.

## Lessons
- "Buttons don't work" was mostly *semantics*, not dead code: a tray icon's single click often does nothing by
  design (double click opens). Check with `--tray-click` against `traytest.ps1` before blaming the click path.
- Menu picks must not hand the focus back before launching something: the launched app then opens behind.
- The Bash tool on this machine turns `\\` into `\` inside heredocs: write patch scripts with the Write tool.
- Python on Windows writes CRLF in text mode: open files with `newline=''` (the sources are LF).
- Checking menus on Arfa's live screen ("peek") let a click of his land in a menu: render off-screen instead
  (`aroot --menu … --shot`, composite with `scratchpad/tools/mshot.ps1`).
- A topmost window the size of the monitor makes the shell send `ABN_FULLSCREENAPP` → Aroot's game mode. The genie
  overlay is therefore sized to the animation area only and never covers any whole monitor (one edge row is left
  out). `ABN_FULLSCREENAPP` during a genie is re-checked after it, not dropped.
- DWM thumbnails don't render on a `WS_EX_NOREDIRECTIONBITMAP` window; use a layered window (color key) instead.
- A newly shown window (and its thumbnails) appears only after its first paint: call `UpdateWindow` right away, or
  better keep it shown. Measure blinks by sampling a screen pixel in a tight `GetPixel` loop (~7 ms resolution).
- Newly opened windows were never "prepared" (not in the dock list until the rescan) → Opera blinked. Rescan now
  re-prepares. A rescan in the middle of a genie stalled a frame for ~25 ms: rescans wait until it is done.
- D3D: a pixel shader reading a constant buffer needs `PSSetConstantBuffers` too (otherwise it reads 0 → invisible).
- DirectComposition content does not show on a layered window that is drawn with `UpdateLayeredWindow`. It does
  show on `WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT` with a constant
  `SetLayeredWindowAttributes(LWA_ALPHA, 255)` (also Windows.UI.Composition and `HostBackdropBrush`; experiment
  2026-11-30, Win11 26200), and only that combination is click-through: `WS_EX_TRANSPARENT` without
  `WS_EX_LAYERED` still swallows clicks on a top-level window (`WindowFromPoint` hits it).
- Minimize bursts (Win+M): each capture blocks the UI thread 30–55 ms; only the first window of a burst gets one.
- Pacing check: debug log `genie: N frames on gpu, avg X ms, max Y ms` (165 Hz → ~6.0 ms). Measure without a
  screen-sampling test running at the same time (GDI screen reads stall DWM).
- DWM thumbnails draw a window's invisible resize border as **solid black**; crop to `DWMWA_EXTENDED_FRAME_BOUNDS`.
- `PrintWindow(PW_RENDERFULLCONTENT)` renders a window's DWM thumbnails, even off-screen → invisible matting.
- Never "tap ALT" to get foreground rights: apps with a menu enter menu mode and wait (a test window hung 100 s).
  Aroot now uses a zero-length mouse move, then `AttachThreadInput` as a last resort.
- Test windows from a background process can't become foreground (foreground lock); paths that only run for the
  active window must be checked in real use (debug log: `prepared=true`).
- When restarting Aroot by hand: wait until the old process has exited, or the new one shows "already running".

## Liquid Glass ([[ADR-012 Live refraction via screen capture]])
- [x] `--liquid-peek <dir>`: refraction visible at the edges over text; dock clear, menus frosted (2026-12-02)
- [x] `aroot --screenshot` of the live dock: no self-capture (icons not doubled) (2026-12-02)
- [x] `--liquid-bench <dir>`: a still screen costs 0; animation away from the glass gives 4 frames/s (2026-12-02)
- [ ] Wallpaper Engine animating behind the visible dock: DWM 3D and Aroot CPU over 10 s
- [ ] A video playing under the dock; dragging a window under an open menu
- [ ] Menus, Control Center, Spotlight and dialogs live, light + dark
- [ ] Game mode: no capture session, no `d3d11` device, exclusion cleared (Process Explorer); back to normal after
- [ ] Display change / DWM restart: the glass comes back
- Gotchas:
  - A frame pool with 2 buffers capped capture at ~4 frames/s while we hold the newest frame; it needs 3.
  - `MinUpdateInterval` can't be changed on a running session.
  - `BeginDraw` with an update rect fails on a new surface.
  - Never let the capture objects drop in a thread-local destructor at exit: the process hangs while exiting.

## Motion ([[ADR-013 Smooth motion]])
- [x] `AROOT_BENCH=1 aroot --cc-render <dir>`: cached chrome = direct (≤ 2/255), 2–4× faster (2026-12-02)
- [x] `aroot --dock-bench`: magnification frame ≤ 2.1 ms average at 160 % (2026-12-02)
- [x] `--cc-render`: `cc-bloom-30/75`, `cc-press-slider` (lens), `cc-press-switch` (glass knob) look right (2026-12-02)
- [ ] Live, `AROOT_PROF=1`: dock magnification and Control Center opening at 165 fps with 0 late frames
- [ ] Dock magnifying: the glass and the icons move together (no one-frame trail)
- [ ] Control Center: bloom from the icon, fade-out on close, a click right after closing reaches the window behind
- [ ] Reduce Motion on: no bloom (fade only), springs settle without bounce
- [ ] Game mode while a panel fades out: it is gone at once

- [ ] Menu bar: open File, slide right along the bar: every title and status item (Wi‑Fi, Control Center, clock)
  opens at once, and the capsule glides along. Slide back the same way. A click on the next title switches menus.
- [ ] Menu bar: another app comes forward: its titles fade in. A menu closes: the capsule fades out.

## Audit pass 2026-12-05 (by hand)
- [ ] A real game (Valorant/Vanguard or any fullscreen game): nothing of Aroot shows or wakes; changing the game's
  resolution or the wallpaper mid-game does no work until the game ends; `aroot --focus` during the game does nothing.
- [ ] Holding Return on "restart" in Spotlight opens the alert but does not confirm it; the same for Force Quit.
- [ ] Settings: switches move like the Control Center ones; clicking a game chip focuses it, only × removes it;
  releasing the mouse on another control does nothing; moving Settings to a monitor with another scale.
- [ ] Unibody bar over a snapped window in front of a maximized one takes the front window's colour.
- [ ] Genie: a Mica app minimized from its dock icon, a window across two monitors, transparency effects off, a
  maximized 4K window (2x MSAA edges).
- [ ] Liquid Glass after a display change and after `--ui-hide` (glass live again, not frozen).
- [ ] Maximized windows still stop at the menu bar (AppBar space) with the tray host on.
- [ ] Bluetooth Forget on one of two same-model devices forgets only that one.
- [ ] Idle CPU 0.000 s / 10 s after using every surface once.

## Pass of 2026-12-12 (built and tested, not yet seen on screen)
- [ ] Desktop widgets ([[HIG Widgets]]): Clock, Calendar and Batteries in a column top right under the menu bar, on a
  light and a dark wallpaper; full colour with the desktop in front, one colour and dimmed behind an app (350 ms).
- [ ] Widgets stay under every window, never take the focus, are not in Alt+Tab; Win+D keeps them visible and an app
  coming back puts them under it again.
- [ ] Drag a widget: it snaps to a cell, swaps with the one already there, and is there again after a restart;
  right-click: Remove Widget, Edit Widgets… (Settings > Widgets); a click opens the Calendar / Battery panel.
- [ ] Widgets: gone in a game and during `--ui-hide`; right place after a monitor is plugged in or out and after a
  scale change; the clock moves on the minute; idle CPU still 0.000 s / 10 s with them on.
- [ ] Game mode no longer sticks behind an ordinary window ([[ADR-018 Fullscreen report needs a window]]); a
  real game on the second screen with a chat window in front still hides everything.
- [ ] Menus longer than the screen: first and last row whole at either end; the wheel moves the highlight with the
  rows; a wide submenu on a narrow screen stays on it.
- [ ] Dock keyboard (Ctrl+Alt+F3, ↑ for the menu, pick an item): the focus ring goes and Ctrl+Alt+F3 works again.
- [ ] Tray strip: a click on an icon of an app that updates its tooltip every second (a meter) arrives.
- [ ] Control Center: held Space on Dark Mode switches once; Space on Power Mode does nothing (←/→ choose); the
  Wi‑Fi list scans after the radio is switched on there; a second click on a joining network doesn't restart it.
- [ ] Transparency effects off: menus and panels keep their whole shadow.
