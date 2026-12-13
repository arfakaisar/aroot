---
tags: [design, hig, moc]
date: 2026-12-01
---
# Design Guidelines (Apple HIG for Aroot)

**Rule (Arfa, 2026-12-01): Aroot follows Apple's Human Interface Guidelines as closely as Windows allows, and every
detail is polished.** The full HIG (173 pages, crawled 2026-12-01 from developer.apple.com) was read and turned into
four working notes (a fifth, on widgets, came with the desktop widgets). Each one gives the rules in our words, the
Windows adaptations, and a gap audit with file:line:

| Note | Covers |
|---|---|
| [[HIG Visual System]] | Liquid Glass + materials, colour tokens, dark mode, contrast, typography, symbols, radii, spacing |
| [[HIG Menu Bar and Menus]] | Menu bar order, every standard menu, dock menus, menu bar extras (tray), writing, shortcuts, exact menu specs |
| [[HIG Panels and Controls]] | Popovers/panels, switches, sliders, segments, loading/empty/error states, Settings window spec, Control Center spec |
| [[HIG Motion, Input and Accessibility]] | Design principles, motion + Reduce Motion, keyboard access, focus, UI Automation, drag and drop, attention, privacy, games |
| [[HIG Widgets]] | Desktop widgets: sizes, grid, margins, full colour vs. dimmed, menus, the built-in small widgets, what differs on Windows |

## Precedence
1. [[Game and Anti-cheat Safety]]: always wins. No HIG rule may add injection, hooks, idle work, or GPU rendering in
   our process (the genie's short GPU path is the only exception, [[ADR-006 Genie via DWM thumbnail strips]]).
2. Arfa's decisions in this vault (Decisions, Dev Log).
3. This note and the four HIG notes.
4. macOS behaviour that the HIG does not write down (marked *(macOS behaviour)* in the notes).

## The eight HIG principles, applied to Aroot
- **Purpose**: the dock and menu bar exist to switch, launch and glance. Everything else is secondary.
- **Agency**: stay out of the way; every action can be undone (unpin → drag back, toggles revert on failure).
- **Responsibility**: no data loss, no silent failures, privacy indicators stay visible when the taskbar is hidden.
- **Familiarity**: macOS layout and wording first; Windows names where the user presses Windows keys.
- **Flexibility**: keyboard, Narrator, contrast themes, Reduce Motion / Transparency, text size, multi-monitor.
- **Simplicity**: one item = one job; context-menu commands also live in the menu bar.
- **Craft**: ellipsis on every truncation, nested radii, one palette, no inline colours.
- **Delight**: the genie, magnification and spring motion, but always interruptible and brief.

## Decided adaptations (binding)
| Topic | Decision | Why |
|---|---|---|
| Shortcut labels | Windows names: `Ctrl+Shift+S`, `Win+L`; order Win, Ctrl, Alt, Shift, key; arrows as glyphs; right-aligned in secondary colour | The keys on the keyboard say Ctrl/Alt/Win; ⌘ would point to a key that doesn't exist |
| Alternate items | Alt plays Option (Hide → Hide Others, Quit → Force Quit…) | Same role, read only while our own menu has focus |
| Menu bar height | 24 DIP (HIG), was 26 | HIG states 24 pt |
| Wired network | When the route to the internet goes over Ethernet, the Wi‑Fi status item shows the classic macOS Ethernet glyph ‹•••› (dots dimmed without internet), and the Wi‑Fi panel lists the wired link above the networks | Current macOS has no wired status item; Arfa works on a cable and the Wi‑Fi arcs told him the wrong link. Windows shows the wired icon in the same place |
| Second screen off | A screen other than the primary that nobody used for `screen_off_min` (5) turns black (OLED pixels off); the pointer or a window there wakes it at once | Windows only turns all displays off together; Arfa works on the monitor with the laptop OLED beside it. macOS display sleep is global too |
| Dock on other displays | The Dock visits the display whose bottom edge the pointer rests on, then returns to the primary once it slid away | macOS moves it and keeps it there; Aroot keeps one home (AppBar, smart hide, genie target) so the primary stays as it was |
| Full screen | A fullscreen app (not a game) hides the menu bar and the Dock; the Dock comes up from the bottom edge, the menu bar does not come down from the top ([[ADR-017 Dock over fullscreen apps]]) | macOS shows both on demand; the bar is still to come. Games hide everything (safety) |
| Spotlight's display | Opens on the display in use: the Dock's while it visits one, otherwise the pointer's | macOS opens it on the active display; Arfa works across the monitor and the laptop |
| Menu bar over full-size windows | The bar takes the top-edge colour of a maximized/snapped window under it, per column, text per segment; a title bar dropped under the bar is moved below it ([[ADR-015 Unibody menu bar]]) | On Windows maximized windows are the normal way of working and their title areas are coloured; a wallpaper strip above them looked broken. macOS keeps windows out from under the bar the same way |
| Menu bar title weight | Medium, not Regular | Segoe renders thinner than SF on a transparent bar (exception) |
| Light secondary text | black 0.56, not Apple's 0.50 | Reaches 4.5:1 over glass (exception) |
| Glass on text surfaces | `glass_tint` (Clear ↔ Tinted) drives every glass surface: Dock, bar, menus, panels, Spotlight, widgets; Settings shows a live preview card above the slider (Arfa, 2026-12-13) | macOS 27 applies the Liquid Glass slider system-wide; Tinted still raises contrast for text |
| Accent colour | Follow the Windows accent; fallback macOS blue | HIG: respect the user's accent choice |
| Dock show | Slides up in ≈200 ms ease-out with no overshoot (was 340 ms, 5% overshoot) (Arfa, 2026-12-13) | Measured on macOS 27 recordings: 170–200 ms, ≤1 px overshoot |
| Mission Control | Aroot's own full-screen overlay of live DWM thumbnails of the non-game windows on the display; no Spaces switching ([[ADR-019 Mission Control overlay]]) | Windows' Task View can't be restyled; switching virtual desktops needs an undocumented Explorer interface |
| Windows look | "macOS look" in Settings applies the Windows-wide parts Aroot can reach without touching other processes: dark/light, accent, our own macOS-style cursor set and wallpaper, with Restore ([[ADR-020 Windows-wide macOS look]]) | Arfa wants the whole system to look like macOS; title bars, Explorer, Start and other apps' chrome would need injection (safety rule 1) |
| Other apps' windows | "Window style" (Settings > Appearance > Windows, off by default): round corners, neutral title bars that follow Light/Dark (never the accent), a hairline border, optional Mica/Acrylic, set with DWM attributes on the window handle only; games never touched ([[ADR-021 Window style via DWM attributes]]) | Closest to macOS window chrome without touching other processes; caption buttons stay Windows' |
| Shell modes | Companion (beside Explorer) is the only mode in the UI; the experimental Shell mode is a developer flag (`--shell`), no longer a switch in System Settings ([[ADR-022 Two shell modes]], [[ADR-023 One Aroot over a hidden Explorer]], [[Shell Mode]]) | Shell mode loses the Settings app, Store apps and toasts; one Aroot over a hidden Explorer keeps them |
| Symbols | Segoe Fluent Icons or our own vector drawing; never text glyphs that fall back to another font | No SF Symbols on Windows |
| Keyboard entry points | `RegisterHotKey` only (unregistered in game mode): Ctrl+Alt+F2 menu bar, Ctrl+Alt+F3 dock | Win+B/T/Alt-tap need a low-level hook (forbidden) |
| Tray icons | Shown as menu bar extras, original colours; the rest fold away **inside the bar** behind a « / » chevron (macOS 27), collapsing in ≈250 ms ease-out; the old ⌄ strip under the bar is gone (Arfa, 2026-12-13). Shown by default: what Windows shows on its taskbar (`IsPromoted`) ([[ADR-009 Tray host]]) | Windows tray icons are coloured, and their apps expect real single/double/right clicks, which a menu row can't give; macOS 27 folds extras in the bar |
| Stacks | A pinned folder opens as a list of its 14 newest items (macOS stack "List" view). No Downloads item by default (Arfa) | A list reuses the menu engine (keyboard, icons, scrolling) |
| App menus | After the bold app name: the front app's real Win32 menu bar (mirrored, picks post `WM_COMMAND`), else a curated profile with that app's real titles and shortcuts (browsers, File Explorer as Finder, VS Code, Terminal, Discord, Spotify, Studio, OBS, Blender, Steam, Obsidian, Office…), else a short fallback with **no View menu**. Window and Help are always last; Help starts with a menu-search field | Generic File/Edit/View stand-ins confused Arfa ("I don't know what they do") and often did nothing |
| Spotlight | Aroot's own window (`src/ui/spotlight/`), macOS 27 "Search or Ask" layout (Arfa, 2026-12-13): a dark capsule field (dark in light mode too) with its top at 30% of the screen, results in a separate glass panel 14 DIP below it; the empty field lists the four categories (Ctrl+1–4); the top hit completes inline in the field; Applications shows an icon grid; category switch is instant. Sources: apps, open windows, System Settings, files (Windows Search index), projects, commands, calculator, units, dev helpers, paths/URLs/`>` commands, clipboard history; Ctrl+K action list; Ctrl+Space (`spotlight_hotkey`). Replaces PowerToys Command Palette (uninstalled) | Moving the Windows Search flyout was fragile and sat too high; macOS 27 layout per Brian Solid, "10 Fitur Terbaik macOS 27" (youtu.be/gfifdPmlOPY) |
| Control Center | macOS grid: Wi‑Fi / Bluetooth / Mobile Hotspot, Focus, Dark Mode, Screen Mirroring, Display, Sound, Now Playing; label or right-click opens a detail view (device lists). Output switch via `IPolicyConfig`, BT audio connect via KS one-shot | Arfa needs to pick devices in place; Nearby Sharing has no reliable toggle; the hotspot API is public. Energy Mode was tried and dropped (Arfa: the Battery panel already has the power modes) |
| System Settings | macOS Tahoe layout (`src/ui/settings/`): a floating sidebar (215 DIP) with a search field and grouped rows with coloured glyph tiles, a content pane with a toolbar title and back button, inset cards (radius 10, rows 36 / 50 DIP with a note). Merges Aroot's settings with Windows': live values through documented per-user APIs; rows with no API open the Windows page and carry ↗; rows that need an administrator are padlock rows (below). `ms-settings:` links anywhere in Aroot open the matching pane. Windows caption (close only), opaque background in the theme | No traffic lights (would feel broken on Windows); software D2D, no Mica (needs DWM-composited GPU content); admin actions go through the padlock ([[One Aroot]]) |
| Padlock rows | A setting that needs an administrator carries a small lock (Segoe Fluent `E72E`, tertiary colour) just left of its control; changing it shows Windows' UAC prompt once (one fixed `aroot --admin` operation), the control turns into a still spinner (with “Syncing…” / “Installing…” where it takes long) until the helper exits, then the pane reads the value again. A declined prompt or a failure is a quiet note in the row (“Not changed: administrator permission was declined”), never an alert; while one padlock action runs, the other padlock controls are disabled. Used in Network (DNS), Date & Time, Privacy & Security (This PC), Mouse (Natural scrolling), General (Install Updates; the ↗ Software Update row stays) | macOS asks for an administrator's password in a sheet for such settings (the old padlock); Windows' equivalent is the UAC prompt, which only Windows can draw. No elevated process stays around (safety) |
| Recent Items | Windows' Recent folder, URI activations (`ms-…`) filtered out | Those entries are protocol launches, not documents |
| Desktop widgets | Small widgets (Clock, Calendar, Month, Batteries) as our own windows at the bottom of the window order, on a cell grid from the top right; no second hand; "Edit Widgets…" opens Settings > Widgets; desktop icons stay where they are ([[HIG Widgets]]) | Nothing may be put into Explorer's desktop (safety), nothing may tick every second (0% idle); a grid survives scale and resolution changes |
| Dangerous actions | Aroot's own alert with a verb button (Shut Down / Cancel) and a 60 s countdown, never OK/Cancel; task dialog only as fallback | HIG alerts; Arfa: no Windows UI from the menu bar |
| System windows | About This PC and Force Quit Applications are Aroot windows (`ui/dialog.rs`); "More Info…" opens Windows Settings like macOS opens System Settings | [[ADR-010 Force Quit]] |
| App switcher | Aroot's own Cmd+Tab-style switcher on Alt+` (Alt+Tab stays Windows': no setting frees it while Explorer runs); icons in one glass row, names under the selected one, release Alt to switch | macOS uses ⌘Tab; Windows reserves Alt+Tab ([[ADR-023 One Aroot over a hidden Explorer]]) |
| Notification Center | Banners top right and Aroot's Notification Center (from the clock); with the notification takeover on, every app's toasts arrive there and Windows' own banners are off per app. A click opens the app (a toast's own buttons and inline reply can't be pressed from Aroot) | Windows keeps toasts in its own center; Aroot reads them through the listener ([[Notification Takeover]]) |
| Liquid Glass refraction | Live refraction from a screen capture under visible glass ([[ADR-012 Live refraction via screen capture]]) | Replaced the earlier "static lens edge only" decision |
| Desktop keys (shell mode) | Return and double-click open an item, F2 renames, Delete moves it to the Recycle Bin, Ctrl+A / Ctrl+Shift+N; the Finder's Return-renames and ⌘⌫ are not used | Windows users' muscle memory on a desktop; ⌘ keys do not exist ([[Shell Mode]] › Desktop) |
| Desktop context menu (shell mode) | Aroot's own short menu (Open, Move to Trash, Get Info, Rename, Show in File Explorer; New Folder, Get Info, Change Wallpaper…, Edit Widgets…, Clean Up), no Open With, Quick Look, Tags or Services | Hosting shell context-menu extensions loads third-party DLLs into Aroot (safety) |

## Build order (deep first, then wide)
Each area is finished, checked by eye and shown to Arfa before the next one starts.
1. **Foundation**: game-safety and data-loss bugs from the 2026-12-01 code audit, then the visual tokens
   (contrast, accent, contrast themes, reduced transparency, Reduce Motion, ellipsis, 24 DIP bar).
2. **Menus**: submenu engine, then the menu specs D1–D6 in [[HIG Menu Bar and Menus]].
3. **Menu bar extras**: tray host ([[ADR-009 Tray host]]), overflow menu, privacy indicator.
4. **Panels**: Control Center layout, Wi-Fi/Battery/Calendar polish, System Settings.
5. **Keyboard and accessibility**: hotkeys, focus rings, panel keys, UI Automation providers.
6. **Dock behaviour**: drop target, Downloads stack, attention levels, Bring All to Front, multi-monitor.

## How to check a change
- Screenshot before and after, side by side, on a light and a dark wallpaper.
- Toggle Windows dark/light, transparency effects, animation effects and a contrast theme.
- Idle CPU stays 0.000 s / 10 s with everything closed ([[Testing Checklist]]).
