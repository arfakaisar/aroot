---
tags: [design, hig]
---
# HIG Panels and Controls

What Apple's Human Interface Guidelines (crawled Dec 2026) say about Aroot's status panels, popovers,
controls, settings and feedback. It also lists where Aroot already follows them and what to change.
Scope: `src/ui/panel.rs`, `src/ui/preview.rs`, `src/features/capture.rs`, the panel and menu glue in
`src/app.rs`, the settings files (`src/config.rs`, `src/features/settings.rs`).

> [!important] Precedence
> [[Game and Anti-cheat Safety]] wins over every HIG rule here: no injection, no global hooks, no polling,
> 0 FPS when idle. Section (b) and "Conflicts" at the end show where a rule is changed for this.

Related: [[Status Panels]], [[System Controls]], [[Rendering and Glass]], [[Event Model]], [[Configuration]]

---

## (a) Rules that apply

### Popovers and menu-bar panels
1. **One popover at a time, and never one popover opened from another.** Close the open popover before
   showing a new one. Only an alert may cover a popover. (popovers)
2. **Switch popovers in a single click.** When several bar buttons each open a popover, one click should close
   the current popover and open the next. (popovers)
3. **Dismiss on a click outside or on choosing an item.** Add Close, Cancel or Done only when it adds clarity,
   for example to choose between saving and discarding. When people can pick several items, keep the popover
   open until they dismiss it. (popovers)
4. **Save work when a nonmodal popover closes on its own.** A click outside can dismiss it by accident. Discard
   input only after an explicit Cancel. (popovers)
5. **Point to the control that opened the popover.** Don't cover that control or content people still need.
   macOS menu-bar extras such as Control Center, Wi-Fi and Battery have no arrow. They attach directly under
   their bar icon, so the arrow rule is met by where the panel sits, not by drawing an arrow. (popovers)
6. **Size the popover to its content and animate size changes.** Otherwise it looks as if a new popover
   replaced the old one. (popovers)
7. **Show warnings in an alert, not a popover.** People can miss a popover or close it by accident. (popovers)
8. **Choose between a transient popover and a persistent panel.** A popover is transient and covers a few
   related tasks. A panel (NSPanel) floats, has a short noun title, holds simple adjustment controls
   (sliders, steppers) and as little typing as possible. Panels hide when the app is inactive and have no
   minimize button. A detached popover becomes a panel that looks almost the same. (popovers, panels)
9. **Use a HUD panel only for media or immersive content.** HUDs stay small and use very little color.
   Otherwise use the standard panel style. (panels)
10. **Keep modal tasks short and give each a title.** Show one modal view at a time and give it an obvious way
    to close. Ask for confirmation before closing only if user content would be lost. (modality, sheets)

### Toggles and switches (macOS)
11. **Make the on and off states differ by more than color.** Use fill or no fill, knob position, or a
    checkmark. (toggles)
12. **Use a switch for an emphasized setting** or for one that controls a group. Use a **mini switch** for one
    row in a grouped form so all rows have the same height. A regular switch can lead its mini subordinates.
    (toggles)
13. **Use a checkbox for a hierarchy of settings, and keep a checkbox you already use.** Don't swap it for a
    switch. A single on/off option can be a checkbox. For 2–5 mutually exclusive choices use radio buttons;
    for more than about 5 use a pop-up button. (toggles)
14. **Put switches, checkboxes and radio buttons in the window body, never in a toolbar or status bar.**
    (toggles)
15. **Toggle buttons** such as Control Center's round tiles use an icon and change their background with
    state. They need no label explaining the button. (toggles, buttons)

### Sliders
16. **Minimum on the leading side, maximum on the trailing side.** Optional icons at the ends show what the
    minimum and maximum mean, for example a small speaker and a large one. (sliders)
17. **Give live feedback while dragging.** For example, the Dock resizes while the Size slider moves.
    (sliders, macOS)
18. **On a slider with a wide range, consider a text field or stepper next to it**, plus a tooltip that shows
    the value. Label ticks only where it helps. A label introducing a slider uses sentence case and a colon.
    (sliders)
19. **Don't use a plain slider as a volume control.** Use the system volume view: a slider *plus an output-route
    control*. (sliders, playing-audio)

### Segmented controls
20. **Use segments for closely related choices.** Keep to about 5–7 segments, all the same width, and use either
    text or icons, never both. Labels are nouns in title case. Never mix action segments with selection
    segments. On macOS, give each segment a tooltip, and switch views with a tab view, not a segmented control,
    except in a toolbar or inspector. (segmented-controls)

### Buttons
21. **Every custom button needs a press state.** A press state looks different from hover. Hit regions are
    about 44×44 pt as a general rule. (buttons)
22. **Use at most one or two prominent (accent) buttons per view.** Show the preferred choice by style, not by
    size. (buttons)
23. **Add a trailing ellipsis when the button opens another window, view or app**, for example
    "Battery Settings…". (buttons, macOS)
24. **Button titles are short verbs in title case.** Don't give a destructive action the primary role.
    (buttons)

### Progress and loading
25. **Show something at once.** Use placeholder content instead of a blank panel, and let people keep working
    while the rest loads. (loading)
26. **Prefer a determinate indicator; otherwise use a spinner.** On macOS a spinner is the choice for background
    work and tight spaces. Don't label a spinner, and avoid vague words like "Loading". (progress-indicators)
27. **Keep indicators moving.** If something stalls, say what happened and what to do next. Don't switch a
    spinner into a bar. (progress-indicators)
28. **Refresh content automatically.** Don't make people trigger every update. (progress-indicators)

### Labels, lists, truncation, empty states
29. **Use the four label levels.** Label for primary text, secondary for supporting text, tertiary for
    *unavailable* items, quaternary for watermarks. Make useful text, such as an error, an IP address or a
    path, selectable. (labels)
30. **Keep row text short.** When text must be cut, use an ellipsis. **A middle ellipsis keeps both the start
    and the end**, which helps for names that share a prefix or suffix. An expansion tooltip can show the full
    text. (lists-and-tables, text-fields)
31. **Selection feedback.** A navigation row stays highlighted. An option row flashes briefly and then shows a
    checkmark. (lists-and-tables)
32. **Show that content scrolls**, for example by letting a partial row show at the edge. Use small scroll bars
    in panels. Never nest two scroll views that scroll the same way. (scroll-views)
33. **An empty state says what is missing and how to fill it.** Show the problem in a calm label rather than
    an alert, especially at startup. (alerts, feedback)

### Text fields (Quick Capture, Settings)
34. **Placeholder text shows the field's purpose.** Size the field to the expected text, validate at the right
    moment, and let Tab move through fields in order. (text-fields)
35. **Search fields start searching as people type and show suggestions or recent entries.** Tokens and scope
    help people pick a target. (search-fields)

### Feedback, alerts, errors
36. **Match the interruption to how much the information matters.** Show status passively next to its item.
    Use an alert only for critical information people can act on. (feedback, alerts)
37. **Confirm that a significant task finished**, such as a save to a file people can't see. Explain why a
    command couldn't run. (feedback)
38. **Alert copy is direct and neutral, never accusatory.** The title says what happened, in no more than 2
    lines. Buttons are specific verbs ("Shut Down", "Restart"); use OK only for an alert that just informs;
    "Cancel" is always "Cancel". The default button goes on the trailing side, and Esc cancels. Use the caution
    symbol rarely. (alerts)
39. **Don't alert for common actions people can undo, or at launch.** (alerts)
40. **Make feedback accessible.** Use more than one channel: color, text, sound, and screen readers.
    (feedback)

### Settings (macOS)
41. **Open the settings window from Settings… in the app menu.** Use **toolbar buttons for panes**, with the
    active pane always shown and the toolbar not customizable. The **window title is the current pane name**.
    The window **reopens on the last pane used**. Minimize and zoom are dimmed, and the window size follows the
    pane. (settings)
42. **Use good defaults and few settings.** Don't ask for what the app can detect, and don't duplicate system
    settings. Put task-specific options where the task happens. (settings)
43. **Apply changes immediately.** There is no OK, Apply or Cancel, because macOS settings windows have no
    commit step. This follows from rule 41 and the system's own panes. (settings, sheets)
44. **General comes first.** Put at most one help button in the lower corner. (settings convention, buttons)

### Now Playing, Share, onboarding
45. **Respond to media controls only when something is playing.** Don't redefine what a control does. Disable
    the controls a source doesn't support. (playing-audio)
46. **Let people reroute audio.** Include output selection with volume. (playing-audio)
47. **Show the source's own metadata**: artwork, title and artist. Space plays and pauses where focus allows.
    (playing-video)
48. **Share uses the system share or AirDrop interface** and a familiar share icon. (collaboration-and-sharing)
49. **Launch instantly and restore the previous state.** Give tips in context rather than a tutorial. Make any
    onboarding optional and leave it out of later launches. (launching, onboarding)

---

## (b) Adapted rules for Windows, and why

| HIG rule | Windows / Aroot adaptation | Why |
|---|---|---|
| Popover arrow (5) | No arrow; the panel attaches 4 DIP below the bar icon, like macOS menu-bar extras. | That is how macOS menu-bar extras look. An arrow would look like iPad. |
| Dismiss on outside click (3) | `WM_ACTIVATE` (inactive), plus a focus-watch timer that only runs while an open panel could not be activated (`GetForegroundWindow` / `GetAsyncKeyState`). | Safety rule 2: no mouse hook, so the panel can't see clicks elsewhere directly. |
| Detachable popover → panel (8) | Not offered. | A persistent topmost window would have to follow game-mode hiding. That adds risk for little gain. |
| Panels hide when the app is inactive (8) | Aroot is a shell, always "inactive", so every panel stays transient. | Shell surfaces have no app activation cycle. |
| Switch tint (12) | Use the Windows accent color (`pal.accent`), not macOS blue or green. | People pick an accent in Windows Personalization, and every Windows control follows it. |
| 44 pt hit region (21) | ≥ 28 DIP visual size, ≥ 32 DIP hit rect, padded invisibly. | This matches macOS control sizes and Fluent mouse targets. 44 pt is the touch rule. |
| System window frame (windows: "avoid custom window UI") | The Settings window uses the **Windows** caption (close button only, plus a Mica backdrop), not drawn traffic lights. | On Windows the system frame is the familiar one. Fake macOS buttons would "feel broken". |
| Cmd-, opens Settings (41) | Settings opens from the logo menu, the Dock menu and the Workflow menu. Inside the window, Ctrl+W and Esc close it. No global Ctrl+, hotkey. | A global hotkey would take Ctrl+, from every app. Aroot has no focused app menu. |
| Volume view with route (19, 46) | Sound slider plus a chevron that opens the Windows output picker (**Win+Ctrl+V**) or `ms-settings:sound`. | Changing the default endpoint needs the undocumented `IPolicyConfig`. |
| AirDrop / Share (48) | Nearby Sharing has no public toggle, so the tile opens `ms-settings:crossdevice` and is labelled as a link. | No documented API. |
| Focus (Control Center) | "Do Not Disturb" tile opens the notification center (**Win+N**), which has the DND bell. | No public DND API; the WNF route is undocumented. |
| Night Shift | Display view: a real Night Shift toggle ("On until 07:00"), written to the CloudStore blob after strict validation; if the blob isn't recognised the row becomes "Night Shift…" and opens `ms-settings:nightlight`. No warmth slider. | The blob is undocumented (format from the open-source sem-reg project); a bad write could break Night light. |
| Spinner (26–27) | A spinner may animate **only while the panel is visible and a request is pending**, with a time limit (≤ 10 s, then static text). | Safety rule 6: 0 FPS when idle. |
| Alerts (38) | Aroot's own glass alert (`ui/dialog.rs`) with icon, bold question, live countdown, Cancel + verb button. `TaskDialogIndirect` only as a fallback if the window can't be created. | Arfa: no Windows UI from the menu bar. |
| Screen Mirroring | Its own view: Mirror / Extend / Built-in only / External only (`SetDisplayConfig` topology, = Win+P), plus wireless displays listed while the view is open. Connecting to a wireless display still opens the Cast flyout (Win+K). | Win32 apps have no public API to start a Miracast session. |
| Wi‑Fi join | Password sheet, enterprise (PEAP‑MSCHAPv2) sheet and Join Other Network inside the panel (temporary profile, deleted again when the join fails); right-click a saved network: Auto‑Join, Forget. Only WPA3‑Enterprise 192‑bit / vendor security still open `ms-availablenetworks:`. | macOS joins in place. |
| Bluetooth pairing | Nearby Devices (watcher only while the view is open), pairing with confirm-code / display-PIN / PIN keypad sheets, Forget This Device with an inline confirm. Non-audio devices can't be connected from the PC (no public API): "Turn it on to connect". | macOS pairs in place. |
| About / Force Quit windows | Small glass windows with drawn traffic lights (close only), unlike the Settings window. | They imitate macOS utility windows; [[ADR-010 Force Quit]]. |
| Middle/tail truncation (30) | DirectWrite trimming with an **ellipsis trimming sign** for the tail. Middle ellipsis needs a small helper next to `gfx::fit_text`. | DirectWrite has no built-in middle truncation. |
| Placeholder in text field (34) | `EM_SETCUEBANNER` needs comctl32 v6 (no manifest today). Otherwise paint the hint text when the EDIT control is empty. | Aroot ships without an app manifest. |
| Apply immediately (43) | Write `config.ini` / `workflow.ini` at once, using the existing `write_atomic`. Apply live through the same paths as `reload_config` / `save_and_apply`. Write once on slider release, but preview live while dragging. | Safe file writes, and no disk churn during a drag. |
| Space for play/pause (47) | Only when the panel has focus. No global media hotkey. | Hardware media keys already work, and a global hook is forbidden. |

---

## (c) Gap audit vs Aroot

Already aligned (keep these):
- One surface at a time. Opening a panel closes the menu, and a single click or hover moves to another icon
  (`app.rs:1986-1990`, `2009-2016`).
- Ellipsis on buttons that leave the panel ("Battery Settings…", "Wi-Fi Settings…", "Windows Quick
  Settings…").
- The panel shows at once with fast data. Slow data arrives later (`panel.rs:455-482`, `app.rs:2073`), so
  there is no blank panel.
- Optimistic toggles show a "pending" look at half strength (`panel.rs:1561-1563`). That is good status
  feedback.
- Brightness updates live (throttled to 60 ms, `app.rs:2120-2123`). Volume updates live while dragging
  (`panel.rs:1292-1298`).
- Joining a secured network without a profile hands over to the Windows list (`panel.rs:1424-1426`). This
  follows the panels rule of no typing in panels.
- The battery icon uses tiered color: green while charging, red at ≤ 20 %, yellow with Battery Saver (`bar.rs::charge_colour`).
- The Dock context menu holds task-specific settings in context (`app.rs:2383-2397`), as the settings rule asks.
- Preview cards use a tail ellipsis via `fit_text` (`preview.rs:185`) and never show an empty card
  (`preview.rs:143-146`).

### Gaps

| # | Pri | Where | HIG rule | Change |
|---|---|---|---|---|
| 1 | P1 | `panel.rs:1461-1462` | 30 | **Done**. Trimming is set with `None` as the sign, so long SSIDs, track titles and "Connecting to …" (`1016`) are **cut off mid-letter with no "…"**. Create one `IDWriteFactory::CreateEllipsisTrimmingSign` per format and pass it in. For SSIDs and window titles, add a `fit_text_middle` helper. |
| 2 | P1 | `capture.rs:206`, `303-306`, `290-292` | 4 | **Done**. A click outside hides Quick Capture, and the next `show()` **clears the text, so the draft is lost**. Keep the draft whenever the window closes. Clear it only after a successful save, or on Esc when it is already empty (Esc with text = first Esc clears, second closes, like Spotlight). |
| 3 | P1 | `app.rs:3007-3010`, `2189`, `2397`; `features/mod.rs:265`, `357-360`; `config.rs:349` | 41-43 | **Done** (System Settings; config.ini changes are picked up). Settings means **Notepad plus a manual "Reload Aroot"**. Build the Settings window spec'd below. Until then, reload automatically when `config.ini` changes: check its mtime as `workflow.ini` already does (`settings.rs` `changed_on_disk`), on the next menu open. No polling. |
| 4 | P1 | `panel.rs:575-578`, `586-589` | 37, 36 | **Done 2026-12-20** (note under the switch, also in System Settings; an "Open Settings…" row). When a radio switch is refused, the panel **closes and Settings opens with no explanation**. Revert the tile and show a secondary-label note in the row, such as "Turned off by Airplane mode" or "Couldn't turn on Bluetooth", with an "Open Settings…" row. Let the user choose. |
| 5 | P2 | `app.rs:2866-2870`, `2101-2124` | 21, 32, 40 | **Done 2026-12-20** (calendar months by key and the wheel over sliders were the last two). Panels handle **only Esc**. Add Tab and Shift+Tab focus with a visible focus ring, Space and Return to activate, ←/→ to step sliders by 1/16 (macOS volume step), ←/→ to move between segments, ←/→ or PageUp/PageDown for calendar months, and the mouse wheel over sliders. |
| 6 | P2 | `panel.rs:1099-1122`, `1384-1396`; `controls.rs:938-944` | 45, 47 | **Done 2026-12-20** (each button follows the player's `Is*Enabled`, `MediaInfo::can`; a click on the artwork or title brings the player to the front, `app/player.rs`, never a game). Now Playing buttons **stay live with nothing playing**, and there is no artwork. Disable prev, play and next (tertiary color, no hit) when `media` is `None` or when GSMTC `PlaybackInfo.Controls.Is*Enabled` is false. Add a 40 DIP artwork tile (thumbnail stream, read on the worker). A click on the art or title brings the source app to the front. |
| 7 | P2 | `panel.rs:1538`, `1543-1546`, `1587-1640`; `preview.rs:342-346` | 21 | **Done 2026-12-20** (rows in panels and cells in the window preview: pressed = twice the hover fill; the preview's close button gets a darker red, and a click needs press and release on the same thing). **Hover and press look the same**, and Switch and Seg have neither. Pressed = about twice the hover alpha. On press, the switch knob stretches about 20 % and the segment darkens. In the preview, press darkens the cell. |
| 8 | P2 | `panel.rs:803` ("Loading…"), `824`, `1010`/`1023`/`1112` ("…") | 25-27 | **Done 2026-12-20**. Vague or stuck placeholders. Show cached values where they exist. Otherwise show an unlabeled small spinner that only runs while the panel is visible, for at most 10 s; then show "Couldn't load Wi-Fi status" with a Retry row. Wi-Fi search: a spinner next to "Other Networks", no text. |
| 9 | P2 | `panel.rs:92`, `932`, `940` | pickers ("order depends on locale") | **Done**. **Monday first and English month names are hard-coded.** Use `GetLocaleInfoEx(LOCALE_IFIRSTDAYOFWEEK)` and `LOCALE_SMONTHNAME*` / `SABBREVDAYNAME*`, or `GetDateFormatEx`. |
| 10 | P2 | `panel.rs:1076-1091` | 19, 46 | **Done**. The Sound slider has no output route. Add a trailing chevron (›) on the Sound and Display modules. Sound → output picker (Win+Ctrl+V) or "Sound Settings…". Display → Dark Mode, "Night Light…", "Display Settings…". Expand in place with an animated height. |
| 11 | P2 | `panel.rs:1029`, `1376` | 23, 48 | **Done**. The "Share / Nearby devices" tile looks like a toggle but **opens Settings**. Rename it "Nearby Sharing", subtitle "Settings…", and use a flat (link) style, or replace it with Cast (Win+K = Screen Mirroring). |
| 12 | P2 | `shell.rs:625-634`; `app.rs:2991-3005` | 38 | **Done** (Aroot's own alerts). Restart, Shut Down and Log Out use **MessageBox OK/Cancel** with a question icon. Use `TaskDialogIndirect`: title "Are you sure you want to shut down your computer now?", buttons **Shut Down** (default, trailing) / **Cancel**, no caution icon. Add a comctl32 v6 manifest. |
| 13 | P2 | `capture.rs:81-86`, `237-251`, `270-273`, `101` | 34, 37 | **Done 2026-12-20** (a taken or unusable shortcut: "Shortcut unavailable" under "Quick Capture…"; opening the menu tries to register it again). No placeholder, no live routing, **no confirmation after a save**, and a taken hotkey only goes to the log. Show "Capture to Ideas…" as the placeholder. Update the hint live ("→ Konten") once a prefix matches. After saving, show "Saved to Konten" for about 600 ms, then hide. If the hotkey is taken, show "Shortcut unavailable" next to "Quick Capture…" in the Workflow menu. |
| 14 | P2 | `capture.rs:25`, `233-236`, `311`, `188-189` | panels / Dark Mode | **Done**. Always dark and always on the primary monitor. Follow `pal.dark`, or better, host it in the same Liquid Glass as the panels (a HUD-like panel). Open it on the monitor with the foreground window or the cursor. |
| 15 | P2 | `panel.rs:961-963` | 33 | **Done 2026-12-19** (no note set: a "Workflow Settings…" row). "No upcoming dates" gives no next step. If `today_file` is empty: "Add a dates note in Workflow Settings…" (a row). Otherwise: "Nothing in the next N days". |
| 16 | P2 | `config.rs:251-252` | 33, 39 | **Done 2026-12-20** (the logo menu's two rows, `config_notice`; `Config::save` never writes over a file it couldn't read). When `config.ini` is unreadable, **nothing tells the user** that defaults are running. Add a disabled item in the logo menu, "config.ini couldn't be read; using defaults", plus "Show in Explorer". No alert. |
| 17 | P3 | `panel.rs:384-409`, `712-713`; `preview.rs:222-235` | 6 | **Done**. No fade-out on close (macOS uses about 0.2 s), and height changes jump: networks arrive, "Not supported" appears. Animate the height for about 150 ms and fade out for 120 ms. Both are bounded animations. |
| 18 | P3 | `panel.rs:796-799` vs `893-895` | 12, scroll-views ("same size controls in a panel") | **Done**. Two switch sizes (38×22 and 34×20). Use one mini size, 32×18, everywhere in panels. |
| 19 | P3 | `panel.rs:813` | 32 | **Done 2026-12-20** (`panel/scroll.rs`: more than 8 networks scroll, always expanded, no disclosure; the Bluetooth lists use the same). The Wi-Fi list is cut at 8 with no hint. Add a macOS-style collapsed "Other Networks ›" disclosure. Expanded, it scrolls with a partial last row and a small overlay scroll bar. Add "Other…" for hidden networks (opens the Windows list). |
| 20 | P3 | `panel.rs:703-706` | 5 | **Done 2026-12-20** (`panel_x`, `Bar::seg_screen_span`; on every bar). Panels are right-aligned to the icon. macOS status-item windows align their **left edge to the icon's left edge** and are shifted to fit the screen. Use that for Battery, Wi-Fi and Calendar. Keep Control Center right-aligned (its icon sits at the right edge). |
| 21 | P3 | `panel.rs:1083-1088` | 29 | **Done**. "Not supported" and the disabled brightness slider use the secondary label color. Add a **tertiary** color to `Palette`, and use it for disabled tracks, glyphs and labels. |
| 22 | P3 | `features/mod.rs:265`; `app.rs:2384` | 24, menus title case | **Done**. "Workflow settings…" → "Workflow Settings…". "Squircle Square Icons" → "Uniform Icon Shape". |
| 23 | P3 | `preview.rs:180`, `288-291`, `369-373` | 21, 30 | **Done 2026-12-20** (29 DIP hit area, `without_app`). The close button is 18 DIP (26 DIP hit). The title keeps the redundant " – AppName" suffix. "+N more" opens the app's window list (done). Hit ≥ 28 DIP. Strip the app-name suffix before truncating. |
| 24 | P3 | `panel.rs:759-761`; `bar.rs:380-386` | gauges (tiered color) | **Done 2026-12-20** (`bar.rs::charge_colour`, menu bar and Battery panel). With Battery saver on, fill the battery glyph yellow, like macOS Low Power Mode. |
| 25 | P3 | all custom surfaces | 40 | **Not wanted (owner's decision, 2026-12-01)**. Custom-drawn panels can't be read by Narrator. Add a minimal UIA provider: roles, names, toggle state, range value. It runs in-process and needs no hooks. |
| 26 | P3 | `panel.rs:784` | 13 | **Done**. "Show Percentage" uses a full switch. In a menu-like panel, macOS uses a checkmark row or a mini switch. If Settings gets the master copy (Menu Bar pane), drop it here. |

---

## Proposed spec: Aroot Settings window

**Shell.** A normal top-level window with the Windows caption and the close button only (no minimize or
maximize, not resizable). It has a Mica (`DWMWA_SYSTEMBACKDROP_TYPE`) or Liquid Glass body. It is rendered with
the same software Direct2D as the panels. The window is **created on open and destroyed on close**, so there is
no idle cost, and it is **hidden in game mode** (safety rule 4). Only one window exists: opening it again
focuses it.

**Toolbar.** A row of icon-plus-label buttons, centered and not customizable. The active pane has a
selected-capsule background. The window title is the pane name. The window height animates to the pane's height
(about 150 ms). The last pane is remembered in a new key, `settings_pane=`. Ctrl+Tab and Ctrl+Shift+Tab switch
panes, and Esc or Ctrl+W close the window.

**Behavior.** Every control writes at once. Sliders preview live while dragging and save on release. There is
no OK, Apply or Cancel. Keys that need a restart (`menubar`) say so in a footnote ("Aroot restarts to apply
this"), and the restart happens automatically, as `reload_config` already does. Each row's trailing "Reset"
appears only when the value differs from the default.

**Entry points.** Logo menu "Aroot Settings…" opens General. Dock menu "Dock Settings…" opens Dock. Workflow
menu "Workflow Settings…" opens Workflow. The Battery panel's percentage switch syncs with Menu Bar. A
footer link "Edit config files…" keeps the ini files as a power-user escape hatch.

| Pane (icon) | Control | Key → file |
|---|---|---|
| **General** (gear) | Appearance: segmented **Auto / Light / Dark** | `theme` → config.ini |
| | Liquid Glass: slider *Clear ◐ Tinted* (live) | `glass_tint` 0.0–1.0 |
| | ☐ Open at login | `shell::autostart` (registry Run key, not ini) |
| | ☐ Hide the Windows taskbar | `hide_taskbar` |
| | Menu logo: image well + "Choose…" (IFileOpenDialog, PNG) + "Use Default" | `logo_image` |
| **Dock** (dock) | Size: slider *small ▫ ▢ large*, live (Dock resizes as you drag) | `icon_size` 24–128 |
| | Magnification: mini switch + slider *Off … Max* (disabled when off) | `magnification` 1.0–2.5 (1.0 = off) |
| | Show the Dock: pop-up **Smart / Always / Auto-hide** + one-line description | `dock_mode` |
| | Reveal delay: slider 0–2000 ms (enabled for Smart and Auto-hide) | `reveal_delay_ms` |
| | ☐ Animate minimizing (Genie) | `genie` |
| | ☐ Show window previews | `window_previews` |
| | ☐ Show badges and progress (dimmed without `tray_host` / `hide_taskbar`) | `dock_badges` |
| | ☐ Uniform icon shape | `squircle_icons` |
| | Pins: *not here*. Changed in the Dock (drag, "Keep in Dock"), per the task-specific rule. | `pin=` |
| **Menu Bar** (menu bar) | Mini switch: Show the menu bar (footnote: restarts Aroot) | `menubar` |
| | Size: pop-up **Small (22) / Medium (26) / Large (32)**, Custom if another value | `menubar_height` 20–48 |
| | Show the menu bar on: pop-up **Main Display / All Displays** | `menubar_displays` |
| | ☐ Glass background | `menubar_glass` |
| | ☐ Show battery percentage | `battery_percent` |
| | Show next date beside clock: stepper *0–30 days* ("0 = never") | `today_days` → workflow.ini |
| **Workflow** (folder) | Project folders: list + / – square buttons (folder picker) | `project_root=` (repeat) |
| | Single projects: list + / – | `project=` |
| | Hidden projects: list + / – | `project_skip=` |
| | Dates note: path field + "Choose…" | `today_file` |
| **Quick Capture** (bolt) | Shortcut: recorder field (captures keys **from its own focused window**, no hook; requires a modifier, as `parse_hotkey` does; shows "In use by another app" if `RegisterHotKey` fails) | `capture_hotkey` |
| | Targets: table *Prefix · Name · File* with + / –, drag to reorder; the first row is marked "Default" | `capture=prefix\|name\|file` |
| **Games** (game controller) | Explainer: "While one of these is in front, Aroot hides completely and never opens the process." | — |
| | Game list: table + / – ; "Add Running App…" pull-down (names from the Toolhelp snapshot, never `OpenProcess` on a game) | `game=` |
| | ☐ Efficiency mode (EcoQoS) | `eco_mode` |
| | Animation frame rate: pop-up **60 / 120 / 144 / Display max** | `max_fps` 30–360 |

Implementation notes:
- `Config::save` already rewrites the whole file atomically, so it is safe to call per change.
- `workflow.ini` has **no writer** (`settings.rs` only loads it). Add a writer that keeps the user's comments
  and changes only the key lines.
- Validation happens on blur: paths must exist (show a tertiary-label warning, don't block), and hotkeys must
  parse.
- A help button "?" in the lower-right corner opens `vault/Guides/Configuration.md` online or the README
  section.

## Proposed spec: Control Center matched to macOS

macOS Control Center (Sequoia and Tahoe) is a grid of glass modules: a Wi-Fi / Bluetooth / AirDrop block
(left), Focus (wide, right), Stage Manager + Screen Mirroring (small), then Display, Sound and Now Playing at
full width, and "Edit Controls" at the bottom. A module's chevron or title expands it **in place**, and the
height animates.

Width 324 DIP, a 4-column grid with 10 DIP gaps (module unit about 70 DIP), card radius 14 DIP.

| Row | macOS module | Aroot module | Action (Windows) |
|---|---|---|---|
| 1–2, left 2×2 | Wi-Fi / Bluetooth / AirDrop | **Wi-Fi**, **Bluetooth**, **Nearby Sharing** (circle + title + subtitle) | The circle toggles the radio. The title or chevron expands the network list or the paired-device list in place (reuse `build_wifi` rows). Nearby Sharing is a link (`ms-settings:crossdevice`), labelled as such. |
| 1, right 2×1 | Focus | **Do Not Disturb** | Opens the notification center (Win+N, which has the DND bell). The subtitle is "Notifications". |
| 2, right 1×1 + 1×1 | Stage Manager / Screen Mirroring | **Dark Mode** (toggle) and **Screen Mirroring** (Cast, Win+K) | Dark Mode stays one click, as it is today. Project (Win+P) and Screenshot (Win+Shift+S) move to an optional third row or to Display's expansion. |
| 3 | Display slider (› Dark Mode, Night Shift, True Tone) | **Display** slider (sun icon) › | Expansion: Dark Mode, "Night Light…", "Project…", "Display Settings…". The slider stays live, with ←/→ steps. "Not supported" disables it with tertiary color. |
| 4 | Sound slider (› outputs) | **Sound** slider (speaker icon, a click mutes) › | Expansion: "Output Device…" (Win+Ctrl+V picker), "Sound Settings…". Wheel and ←/→ step 1/16. |
| 5 | Now Playing (art, title, artist, ⏯ ⏭) | **Now Playing** | 40 DIP artwork, title and artist with a tail ellipsis, ⏮ ⏯ ⏭ disabled per GSMTC controls. With nothing playing, show "Not Playing" and dim the controls. A click on the art or title brings the source app to the front. |
| 6 | Edit Controls… | **Control Center Settings…** (in Settings, later) + **Windows Quick Settings…** | Keep one secondary row group. Drop the "System Settings…" row (it is already in the logo menu). |

Async rules stay as they are: `refresh_fast` happens before the panel shows, workers report through
`on_async`, and watches register only while the panel is open. Expanding a module starts its watch (for
example the Bluetooth device list) and collapsing it stops the watch.

---

## Conflicts with the safety principles

- **Spinners and animated size changes vs. 0 FPS idle (rule 6).** Allowed only as *bounded* animations while a
  panel is visible: 10 s at most for a spinner, then static text. A fade or height change lasts ≤ 200 ms.
  Nothing animates while closed or while waiting with no request pending.
- **Keyboard navigation vs. no hooks (rule 2).** Keys work only when the panel really has focus. On the
  focus-watch path (activation refused) the panel stays mouse-only plus Esc (`GetAsyncKeyState` while open).
  No `WH_KEYBOARD_LL` to "fix" this.
- **Settings shortcut and hotkey recorder (rule 2).** No global Ctrl+,. The recorder reads `WM_KEYDOWN` and
  `WM_SYSKEYDOWN` from its own focused window only. The only global key stays `RegisterHotKey` for Quick
  Capture, which is already unregistered in game mode.
- **Audio route, Focus/DND, Night Light, Nearby Sharing.** Night Light and Nearby Sharing stay links (registry
  blobs / undocumented values). **Changed 2026-12-01 (Arfa: "how do I pick a Bluetooth device?")**: the Sound
  detail switches the output with `IPolicyConfig::SetDefaultEndpoint` (undocumented COM in our own process, the
  method SoundSwitch/EarTrumpet use; no injection), Focus uses the public `Windows.UI.Shell.FocusSessionManager`,
  and Bluetooth audio devices connect with the KS one-shot reconnect (ToothTray's method). See the Decided
  adaptations row in [[Design Guidelines]].
- **"Add Running App…" in Games (rule 3).** Use process names from the Toolhelp snapshot only, never
  `OpenProcess` on a candidate.
- **Settings window and Quick Capture in game mode (rule 4).** Both must hide when game mode starts. Quick
  Capture already unregisters its hotkey; the window itself must also be hidden.
- **Detachable or persistent panels.** Not adopted. A floating topmost panel is one more surface to hide in
  games, for little gain.
- **Artwork for Now Playing.** The GSMTC thumbnail stream is read on the controls worker, only while the panel
  is open. No GPU work (rule 5): decode with WIC into a software bitmap.
