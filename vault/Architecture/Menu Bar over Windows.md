---
tags: [architecture, menubar]
date: 2026-12-02
status: built (2026-12-02)
---
# Menu Bar over Windows

How the menu bar behaves when windows are maximized, snapped or dragged against it ("unibody" bar,
[[ADR-015 Unibody menu bar]]). Built from a frame analysis of `references/dockrefpc.mp4` (MyDockFinder on this PC,
1080p60), its developer's issue tracker, and Aroot's code.

## MyDockFinder, measured (frame by frame)
| Moment | What the bar does | Measured |
|---|---|---|
| Only wallpaper under it | Not fully clear: the wallpaper is darkened by roughly 25 % (sky `0,94,209` → `0,65,164`) | bar 24 px at 1080p |
| A window is maximized | Bar becomes a **solid fill of the window's top-edge colour**: OBS `45,45,45` (its caption), Opera GX `8,7,12` (its tab row) | exact pixel match |
| Transition clear → solid | Cross-fade | ≈ 200 ms (18.13 → 18.33 s) |
| Minimize (genie starts) | Fades back to clear as the genie starts | ≈ 150 ms |
| Restore down | Fades back to clear | ≈ 150 ms |
| Restore from minimized | **Glitch**: one clear frame, then fades to the window colour | 29.42 s and 34.27 s |
| Maximized window | Stops below the bar (reserved space) | — |

Documented by its developer and users (2026-12-02):
- "Window boundary" reserves the space; it is off in its Auto-hide / Smart-hide bar modes
  ([Steam guide](https://steamcommunity.com/sharedfiles/filedetails/?id=3419428413)).
- "Maximized-window immersive mode" follows the **foreground window only**; following other maximized windows was
  declined ([#221](https://github.com/mydockfinder/mydockfinder-for-Win10-Win11/issues/221)).
- 2021: colour from the DWM accent colour, not pixels (wrong colours: [#145](https://github.com/mydockfinder/mydockfinder-for-Win10-Win11/issues/145)),
  checked once per second, flicker ([#147](https://github.com/mydockfinder/mydockfinder-for-Win10-Win11/issues/147)).
  The recording shows today's version matches real pixels.
- No multi-monitor support for immersive mode ([#400](https://github.com/mydockfinder/mydockfinder-for-Win10-Win11/issues/400)).
- macOS Tahoe: fully transparent bar, optional "Show menu bar background"; windows never go under it.

## What Aroot does
| Situation | Bar |
|---|---|
| Only wallpaper | Clear (Tahoe). Text tone from the wallpaper file; no sampling at all |
| Maximized / snapped / monitor-wide window touching the bar (any window that is physically there, not only the focused one) | Filled per column with that window's top edge; text black or white **per segment** (WCAG Y 0.18), no shadow over a fill |
| That window's colour is the other appearance (white Roblox Studio in Dark Mode) | No fill: the bar stays clear, as macOS does |
| Desktop switch (swipe / Win+Ctrl+arrow) | Each desktop slides with its own bar (travel copy: logo + status, in the colour of the desktop being left); on arrival the app's name and menus fade in and the new desktop's colour fades in |
| Top edge mostly one colour | That exact colour (seamless: OBS-like `8,7,12`, light `243,243,243`, tinted `32,80,140` all matched to the pixel in tests) |
| Top edge not one colour (tabs, artwork) | Edge extension: the window's top row, blurred sideways (24 DIP) |
| Minimize | Fades out when the minimize starts; a window coming back gets its cached colour at once (no clear flash) |
| A title bar dropped under the bar | Moved down to the bar's edge 250 ms after the drop (after Windows' own snap) |
| App in full screen | Hidden; resting on the display's top edge brings it down over the app on a solid face of its own, without fill or glass ([[ADR-032 Menu bar over fullscreen apps]]) |
| Game | Hidden (game mode); the fill is cleared |
| Contrast theme | No fill |

Motion: 200 ms cross-fade, instant with Reduce Motion. Setting: Settings → Menu Bar → *Blend with full-size windows*
(`menubar_match`).

## On every display
With `menubar_displays = all` ([[ADR-028 Menu bar on every display]]) every other display has a bar of its own: own
scale, reserved space, fill, tone and app menus, the same status items. The bars of displays not in use are dimmed. An
app in full screen takes only its own display's bar away, and a game's display has none. `app/bars.rs` holds them and
swaps one in for the length of a call (`with_bar`), so the code below works on one bar at a time.

## Status items (right side)
Right to left: date and time, privacy indicator, Control Center, Spotlight, Wi-Fi or Ethernet, battery, input menu,
Focus, then tray icons and Aroot's extras. Alt + drag moves an item among its own kind: the status items from Spotlight
to Focus (`extras_order`), and the tray icons (the order of the `tray_pin` lines; an icon that Windows showed becomes
pinned). The clock, the privacy indicator and Control Center stay, as on macOS. The order is the same on every bar.
Watchers behind them run only while the bar shows: they stop in game mode,
under a fullscreen app and with the bar off (`app/status_glue.rs`).

| Item | Shows | Source |
|---|---|---|
| Wi-Fi | 1–3 arcs for the strength (steps 34 and 67 % as in the Wi-Fi panel; an arc changes only 5 points past its step), faded arcs with an exclamation mark when joined without internet, all faded when off | `system/wifisignal.rs` on top of `system/netlink.rs` |
| Battery | the charge: green while charging, red at 20 % or less, yellow while Battery Saver is on (all other states give way to it) | `GetSystemPowerStatus`, on power events only |
| Privacy indicator | green dot = camera (also camera and microphone), orange dot = microphone (a square in a contrast theme), arrow = location; gone 1 s after the last use. Click: the apps per device and a link to Privacy & Security | `system/inuse.rs` |
| Input menu | the code of the front app's keyboard layout on a small plate, only with more than one layout installed: the language (`EN`), its country when a language is there for two (`US`, `GB`), else a number. Click: the layouts (✓ = in use) and Keyboard Settings | `system/inputlang.rs` |

**Tooltips.** Resting 0.6 s on a status item or tray icon shows what it stands for (`app/bar_tips.rs`, `ui/tip.rs`): the
state in words, or the tray icon's own tip (4 lines at most). One one-shot timer; gone with a click, an open menu or panel,
the pointer leaving and in game mode. The tip is solid, follows the theme and Windows' text size, and never takes the mouse.
The text of the status extra is cut at 24 characters; its tip and its menu have all of it.

- **Wi-Fi strength needs location consent.** Windows 11 24H2 and later count these WLAN notifications as Wi-Fi access
  and may ask for it. Aroot looks first (`AppCapability "wiFiControl"`) and registers only when it is allowed; without
  it the icon keeps all its arcs. The first reading is the RSSI alone, which names no network.
- **Camera and microphone don't come from the registry.** The consent store's `LastUsedTimeStart/Stop` were the usual
  source, but recent builds no longer write them (26300: no entry has any), so the camera comes from
  `IMFSensorActivityMonitor` and the microphone from active capture sessions. Location still depends on those values:
  on such builds no arrow appears.
- No device is opened and no process handle either; games and protected programs are named from their file name only. A
  web view is named after the app that started it.
- The input menu asks the app to switch (`WM_INPUTLANGCHANGEREQUEST`, as Windows does). Its rows are off while a game,
  a protected program or an elevated app is in front, and consoles don't report their layout (the item keeps the last).

## The AppBar bug (fixed 2026-12-02)
The bar had stopped reserving its space: the work area was the whole screen, so maximized windows went under the bar.
Cause: with the tray host ([[ADR-009 Tray host]]) our own `Shell_TrayWnd` is the first one, so Aroot's own
`SHAppBarMessage` calls stay inside the process, and shell32 then passes the answer block as an in-process value
instead of a shared-memory handle. Explorer can't open it and ignored `ABM_QUERYPOS`/`ABM_SETPOS` (only `ABM_NEW`
worked). Fix (`tray.rs forward_own_appbar`): for Aroot's own AppBar messages, re-share the block into Explorer
(`SHAllocShared`), forward, copy the answer back. Other apps' AppBars were never affected. Verified: work area
`0,48,2560,1600`; a test AppBar from another process still works and stacks under ours.

## Efficiency
Event-driven only, measured idle 0.000 s CPU / 10 s. A sample is one BitBlt of one row (no process handles). See
[[ADR-015 Unibody menu bar]] for the event list and safety review.

## Limits
- A see-through (acrylic) window over a live wallpaper drifts slightly between samples.
- During a desktop slide both desktops show the same travel copy (one window), so it carries no app menus, and the
  arriving desktop shows the leaving desktop's colour until it has arrived.
- A copy per desktop (each in its own colour) is not possible on Windows 11 26200 without an extra "Aroot" entry per
  desktop in Alt-Tab and Task View (tested 2026-12-03): Windows ties a window to one desktop only if it has an
  application view; views are made only for windows that show in the switchers (unowned, not tool, not
  `WS_EX_NOACTIVATE`; adding NOACTIVATE later drops the view); `ITaskbarList::DeleteTab` and `DWMWA_CLOAK` don't hide
  it from Alt-Tab (and the switcher stops drawing a cloaked one); `IVirtualDesktopManager::MoveWindowToDesktop`
  returns S_OK but does nothing for a window without a view; the undocumented `IApplicationView::SetShowInSwitchers`
  (IID 372E1D3B…, slot 28, reached and validated through `ImmersiveShell` → `IApplicationViewCollection`) returns
  `E_NOTIMPL`.

## Windows' desktop switcher (measured 2026-12-03)
Win+Ctrl+arrow and the 4-finger swipe show a full-screen window (`VirtualDesktopHotkeySwitcher` /
`VirtualDesktopGestureSwitcher`, created already visible; the hotkey one never sends HIDE) in a band above every app
window. It draws each desktop's windows as they slide, plus windows that are on every desktop. Measured with own
test windows and screen captures every ~50 ms:
- tool windows (`WS_EX_TOOLWINDOW`) are never drawn; neither are windows with `DWMWA_EXCLUDED_FROM_PEEK`;
- owned windows are drawn (any owner, tool or not, hidden or not) and are not in Alt-Tab or Task View;
- only windows that already show when it starts are included: a window given alpha 255 or moved after that is
  ignored; an already-shown window with an all-transparent face is included, and its new pixels show live;
- whether capture exclusion (`WDA_EXCLUDEFROMCAPTURE`) also hides a window from it can't be measured with captures,
  so the travel copy is simply not excluded.
- An app that changes its own title colour without any window event keeps the old colour until the next event.

## Code
`src/ui/barfill.rs` (layout walk, `sample_row`, `span_colors`), `src/ui/bar.rs` (`set_fill`, fill drawing, `Tone`),
`src/app/unibody.rs` (`bar_fill`, `on_move_end`), `src/app/bars.rs` (the other displays' bars), `src/app/bar_reveal.rs` (over fullscreen apps),
`src/ui/barorder.rs` + `src/app/bar_drag.rs` (order), `src/app/bar_tips.rs` + `src/ui/tip.rs` (tooltips), `src/system/tray.rs` (`forward_own_appbar`).

Related: [[Smart Dock]], [[HIG Menu Bar and Menus]], [[Liquid Glass Analysis]], [[Game and Anti-cheat Safety]]
