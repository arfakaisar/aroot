---
tags: [design, hig]
---
# HIG Motion, Input and Accessibility

This note compares Aroot (dock, menu bar, menus, panels, previews, genie) with Apple's Human Interface Guidelines
(crawled Dec 2026). It covers design principles, motion, accessibility, pointer and keyboard input, drag and drop,
full screen, attention requests, privacy and games.
**Precedence:** [[Game and Anti-cheat Safety]] always wins over the HIG. That means no injection, no global hooks and
0 % CPU while idle. Where a HIG rule would need one of those, section (b) adapts it.
Related: [[Smart Dock]], [[Event Model]], [[ADR-006 Genie via DWM thumbnail strips]], [[HIG Panels and Controls]].

Some lines are marked *(macOS behaviour)*. They describe how the real Dock and menu bar behave and are **not** HIG
text. They are the reference to match, but they are not Apple rules.

---

## (a) Rules that apply

### Design principles applied to a dock and menu bar
1. **Purpose / stay out of the way.** The dock and menu bar are tools for getting somewhere else. They should appear when
   wanted, stay unobtrusive the rest of the time, and never be the thing people look at (design-principles).
2. **Hierarchy.** The menu bar is a persistent, predictable top strip. The dock is the app launcher and switcher, and
   its order belongs to the user. The Trash and folders sit after a separator. Keep controls in "consistent, predictable
   positions" (design-principles: Simplicity, Flexibility).
3. **Harmony and consistency.** Once a behaviour exists, apply it everywhere. Menus, panels and previews should share
   one glass, one fade, one hover highlight and one keyboard model. People also expect feedback whenever state changes
   (design-principles: Familiarity, "Provide clear feedback").
4. **Agency and forgiveness.** Let people act their own way, keep them informed and make mistakes reversible. Drag-off
   unpinning, Quit and Empty Trash all need to be recoverable or confirmed (design-principles: Agency).
5. **Responsibility.** Be transparent and protect privacy. A shell replacement that hides the taskbar takes on the
   taskbar's privacy duties too (design-principles: Responsibility; privacy).
6. **Delight is not decoration.** Genie, bounce and magnification must serve the task. Delight should not slow it down
   (design-principles: Delight; motion "purposefully").
7. **Design for everyone and every input.** Support keyboard, pointer, touch, voice (Voice Access) and screen reader.
   Treat accessibility as a priority from the start (design-principles: Flexibility; accessibility).

### Motion
8. **Purposeful.** Motion supports the experience and never overshadows it. Gratuitous animation distracts and can cause
   discomfort (motion).
9. **Optional.** Motion must never be the only carrier of important information. Pair it with another cue such as
   shape, text, sound or a screen-reader announcement (motion "Make motion optional"; accessibility "Perceivable").
10. **Realistic and consistent with the gesture.** Something that slides up from the bottom edge should slide back down
    the same way. Feedback must follow the pointer or gesture that caused it (motion "realistic feedback").
11. **Brief and precise feedback.** Avoid extra motion on interactions people repeat constantly. Magnification and hover
    effects are therefore candidates for being opt-in (motion "avoid adding motion to UI interactions that occur
    frequently").
12. **Interruptible.** Never make people wait for an animation before they can act. This matters most for animations
    people see many times a day (motion "Let people cancel motion").
13. **Reduce Motion** (accessibility, Cognitive). When it is on:
    - reduce automatic and repetitive animation, including zooming, scaling and peripheral motion;
    - tighten springs so they bounce less;
    - track animations directly to gestures;
    - replace x/y/z transitions with fades;
    - avoid animating into or out of blur;
    - avoid animating depth.
14. **Spring-like, not linear.** Liquid Glass motion responds to the input method. Trackpad and mouse input gets a more
    subdued effect than touch (motion intro). Springs that keep their velocity when retargeted feel the most
    natural.
15. **Durations.** The HIG gives no numbers. The working targets for Aroot are:
    - feedback 100–200 ms;
    - transitions 200–350 ms;
    - the signature minimize effect 400–500 ms;
    - nothing that blocks input.
    *(macOS behaviour: the Genie takes roughly 0.5 s, and holding Shift slows it down.)*
    - Built: the hidden Dock shows in 200 ms with a cubic ease-out and no overshoot (macOS 27 measured
      170–200 ms), hides in 240 ms ease-in-out; Reduce Motion uses the ease-in-out both ways. The tray overflow
      folds in ≈250 ms (a critically damped 0.28 s spring).

### Accessibility
16. **Keyboard access to everything.** Full Keyboard Access lets people reach and activate windows, menus, controls and
    system features without a pointer. Do not override system shortcuts (keyboards; accessibility, Speech).
    - *(macOS behaviour: Control‑F2 moves focus to the menu bar and Control‑F3 to the Dock. Inside the Dock, arrows
      move, Return opens, Up arrow opens the Dock menu and Esc leaves. Option‑Command‑D toggles Dock hiding. Command‑M
      minimizes and Option‑Command‑H hides other apps.)*
17. **Focus indication.** Use the platform's focus visual: a ring on a single item, a full-row highlight in a list or
    menu. Don't move focus unless the person asked for it. When a focused item disappears during directional keyboard
    navigation, move focus to a neighbour (focus-and-selection).
18. **Screen reader.** Label every key element. Hide decoration such as glass, shadows and the pill. Describe grouping and
    order. Announce layout changes such as an icon appearing or disappearing, and give titles and headings (voiceover).
19. **Hit targets.** macOS controls default to 28×28 pt with a 20×20 pt minimum. Spacing matters as much as size: about
    12 pt of padding around bezelled elements and 24 pt around bezel-less ones. Hit regions in a bar should be contiguous
    so the highlight doesn't flicker between buttons (accessibility, Mobility; pointing-devices).
20. **Text.** macOS defaults to 13 pt with a 10 pt minimum. Support enlarging text, ideally to 200 % (accessibility,
    Vision).
21. **Contrast.** Meet WCAG AA: 4.5:1 for text up to 17 pt, 3:1 for 18 pt and for bold. When Increase Contrast is on,
    offer a higher-contrast scheme, and check both light and dark appearances (accessibility, Vision).
22. **Never use colour alone.** Add a shape or icon to every status colour, including attention, status and privacy dots
    (accessibility, Vision).
23. **Reduce Transparency.** Translucent material falls back to an opaque one (accessibility via Color/Materials; system
    setting).
24. **Avoid time-boxed UI.** Prefer explicit dismissal and give generous time to people who use assistive technology
    (accessibility, Cognitive).
25. **Alternatives to gestures and drags.** Every drag or hover action needs a click, keyboard or menu path as well
    (accessibility, Mobility; drag-and-drop "Offer alternative ways").
26. **Voice control.** Accurate labels are what let people say "click Firefox" (accessibility, Mobility).

### Pointer and hover
27. **Reveal by hovering.** Let the pointer reveal controls that hide themselves, and hide them again when it leaves.
    This is the auto-hide dock pattern (pointing-devices).
28. **Touch on a Mac-style UI.** Controls that only appear on hover need a touch path. A tap near where the control
    lives should reveal it, and the hidden control should be reachable from a context menu too (pointing-devices,
    "Touch support for hidden controls").
29. **System pointers.** Use the standard pointers: the arrow for controls (no pointing hand on buttons), and the
    drag-copy, not-allowed and disappearing-item pointers for drag outcomes. Avoid gratuitous pointer effects
    (pointing-devices).
30. **Hover effects.** Scale only elements that have room to grow, which suits dock icons. Use tint, not scale, for
    crowded rows. Never use a shadow without scale (pointing-devices).

### Drag and drop
31. **Drag start.** Show the drag image after about 3 pt of movement. Make the dragged copy translucent so destinations
    stay visible (drag-and-drop).
32. **Drop feedback.** Show whether a destination accepts the drop, and only while the item is over it. Highlight one
    destination at a time. On an invalid drop or failure, the item flies back or evaporates (drag-and-drop).
33. **Spring loading.** Holding a dragged item over a control activates it (drag-and-drop).
    *(macOS behaviour: holding a file over a Dock app opens its windows in App Exposé, and a hidden Dock reveals when a
    drag reaches the screen edge.)*
34. **Undo and a single motion.** Prefer undoable drops. Let people select and drag in one motion. Holding Option at drop
    time makes a copy (drag-and-drop).

### Full screen, multitasking and games
35. **The Dock in full screen.** Except in games, people must be able to reveal the Dock while an app is full screen.
    Games may hide it entirely (going-full-screen; macOS `hideDock`).
36. **Restoring hidden UI.** Bring hidden toolbars back with a familiar action, such as moving the pointer to the edge.
    Keep essential navigation reachable (going-full-screen).
37. **Games come first.** Don't change the display mode, pause properly when people switch away, and use sensible
    defaults (designing-for-games; going-full-screen, macOS).
38. **Multitasking.** On a Mac it is the default. People switch constantly and expect smooth active and inactive
    transitions (designing-for-macos; multitasking).

### Attention, notifications and badges
39. **Honest urgency.** Represent urgency accurately, don't repeat an alert for the same thing, and respect Focus (Do Not
    Disturb) (managing-notifications; notifications).
    *(macOS behaviour, AppKit `requestUserAttention`: an informational request bounces the icon for about 1 s. A critical
    request bounces until the app becomes active or cancels it.)*
40. **Launch feedback.** *(macOS behaviour: the icon bounces until the app finishes launching. A Dock setting, "Animate
    opening applications", turns this off.)*
41. **Badges are for unread counts only.** Keep them current, and never draw something that looks like a badge for other
    data (notifications, Badging).

### Privacy
42. **Transparency about capture.** Be transparent whenever the camera, microphone or location is in use.
    *(macOS behaviour: an orange dot (microphone) or green dot (camera) appears in the menu bar, and Control Center names
    the app.)* (privacy; design-principles Responsibility).

### Dock and menu-bar reference details *(macOS behaviour)*
43. **Magnification.** Off by default and set with a slider. Icons scale smoothly with distance from the pointer over a
    few neighbours, and the dock grows outward.
44. **Running indicators.** A small dot under running apps ("Show indicators for open applications", on by default).
45. **Minimize.** Genie or Scale. "Minimize windows into application icon" is off by default, so minimized windows get
    their own tiles beside the Trash. Clicking the icon of the active app does nothing. Clicking an inactive app brings
    all its windows forward ("Bring All to Front").
46. **Auto-hide.** The dock slides off the screen edge. It returns after a short dwell at the edge and hides again when
    the pointer leaves. A drag reaching the edge also reveals it. While hidden, a bouncing icon peeks up over the edge.
47. **Recent apps.** An optional section showing a few recent apps, set off by separators.
48. **Trash and Downloads.**
    - The Trash sits after the separator and shows an empty or full icon. Files dropped on it are moved to the Trash.
    - The Downloads stack sits next to it and opens as a fan, grid or list. It bounces when a download finishes.
49. **Labels and removal.** The name label appears above a hovered icon at once. Dragging an icon off shows "Remove" and
    a poof.
    - *Built (macOS 27):* a glass capsule 0.40 × the resting icon tall (20 DIP at least) with a small tail under its
      middle, 0.07 × the magnified icon, whose tip stops 0.19 × the resting icon above the icon (`dock.rs`
      `set_label_geo`, `bake_label`).
50. **Dock menu.** It lists the app's windows, Options (Keep in Dock, Open at Login, Show in Finder), Hide/Show and Quit
    (dock-menus: "list all currently or recently open windows").

---

## (b) Adapted rules for Windows and why

| HIG / macOS | Windows mapping in Aroot | Why |
|---|---|---|
| Reduce Motion | `SPI_GETCLIENTAREAANIMATION` = Settings › Accessibility › Visual effects › Animation effects, the same value as `UISettings.AnimationsEnabled`. Also treat the user's original `SPI_GETANIMATION.iMinAnimate == 0` ("Animate windows when minimizing") as no genie. Watch `WM_SETTINGCHANGE` with wParam `SPI_SETCLIENTAREAANIMATION` (0x1043). Plain Win32: no WinRT needed. | This is the only system-wide motion switch Windows has, and Windows' own min/max animation obeys it. |
| Reduce Transparency | `EnableTransparency` (already read) plus battery saver, which goes solid. | Already done: `backdrop.rs:60-78`. |
| Increase Contrast | Contrast themes: `SPI_GETHIGHCONTRAST` (`HCF_HIGHCONTRASTON`) gives system colours (`GetSysColor` COLOR_WINDOW / WINDOWTEXT / HIGHLIGHT / HOTLIGHT / GRAYTEXT), 1–2 px borders, no sheen. Windows has no mild "increase contrast", so Aroot's own **Tinted** glass plays that role. | Contrast themes are a forced-colours mode, and custom-drawn UI has to opt in by hand. |
| Larger Text / Dynamic Type | Settings › Accessibility › Text size: `HKCU\Software\Microsoft\Accessibility\TextScaleFactor` (100–225) or `UISettings.TextScaleFactor`. Multiply text sizes, not icon sizes. | This is the Windows equivalent of larger text. |
| VoiceOver | Narrator, Voice Access and other assistive tools through a **UI Automation provider** (`WM_GETOBJECT` → `UiaReturnRawElementProvider`). | UIA is the only screen-reader channel for custom-drawn windows. It is passive and in-process (see Safety). |
| Full Keyboard Access, Control‑F2 / Control‑F3 | Hotkeys registered with `RegisterHotKey`: menu bar `ctrl+alt+f2`, dock `ctrl+alt+f3` (configurable). They grant foreground rights, so the dock can then take keys even though it is `WS_EX_NOACTIVATE`. Show focus visuals only after keyboard use (the Windows keyboard-cues convention). | `Win+T` and `Win+B` belong to Explorer. Intercepting them would need a low-level hook, which is forbidden. Ctrl+Alt+D/F/L/M/R/I belong to Magnifier, so avoid them. |
| Option‑Command‑D | Optional `dock_toggle_hotkey`, unbound by default. | No free, mnemonic chord exists. |
| macOS focus ring | The Fluent double-stroke focus visual (2 px outer in the accent or HC foreground colour, 1 px inner contrasting), following the item's corner radius. | Matches what Windows users recognise and stays visible on glass. |
| Hover dwell | Use `SPI_GETMOUSEHOVERTIME` (default 400 ms) instead of fixed constants. | People with tremor raise this setting. |
| Drag threshold of about 3 pt | `GetSystemMetrics(SM_CXDRAG/SM_CYDRAG)` (default 4 px). | System-consistent, and user/AT-tunable. |
| `requestUserAttention` | `FlashWindowEx` arrives as `HSHELL_FLASH` (0x8006), repeated while the window flashes. First flash = informational (one hop). Still flashing after about 3 s = critical (hop again until answered or until flashing stops). | Aroot can't see the FLASHW flags, only the repetition. |
| Badges | Only what an app itself sends the taskbar, opt-in (`dock_badges`, [[ADR-027 Badges and progress on Dock icons]]): a red badge for a count, the app's own picture for anything else. Never invent badge-like marks. | HIG Badging plus the safety rules. |
| Camera/mic dot | Windows shows privacy indicators in the **taskbar tray**, which Aroot hides. Rebuilt in the menu bar: camera from Media Foundation's sensor activity monitor, microphone from Core Audio's capture sessions, location from the consent store (`LastUsedTimeStop == 0`, `RegNotifyChangeKeyValue`); see [[Menu Bar over Windows]]. | Responsibility: hiding the taskbar must not hide capture from people. |
| Full-screen Dock reveal (non-games) | Keep principle #4: every window stays hidden. The **dock hotkey** may reveal the dock and menu bar over a fullscreen window that is not a game (not in the game list, not D3D-exclusive, not presentation mode). There is **no** permanent trigger strip. | A topmost window over a borderless fullscreen app costs independent flip/MPO (latency, power), and it would also sit over unlisted games. |
| Clicking the active app's icon | Keep the Windows taskbar behaviour (minimize; cycle when there are several windows). | It's what Windows users know (Familiarity). macOS does nothing here. |
| Middle-click opens a new instance | Keep (Windows taskbar convention). | Familiarity. Add `Ctrl+Enter` as the keyboard equivalent. |
| Pointer shapes | Arrow everywhere, as macOS does, with no hand on buttons. Use `IDC_NO` only for an invalid drop. | Matches both platforms. |
| Hit targets | Dock tiles of 48 DIP or more and a 26 DIP menu bar are fine. Bring sub-controls up to a 20 DIP minimum and 24–28 DIP hit areas. Touch needs 40 DIP or more. | macOS minimums; Windows touch guidance is larger. |
| Do Not Disturb (Focus) | `SHQueryUserNotificationState` already runs in `evaluate_game_mode`. `QUNS_QUIET_TIME`/`QUNS_BUSY` could tone attention hops down to the static cue. | Respect Focus (managing-notifications). |
| Downloads stack / Trash | `FOLDERID_Downloads` watched with `ReadDirectoryChangesW` (overlapped). Recycle Bin through `IFileOperation` with `FOFX_RECYCLEONDELETE` (undoable in Explorer). | Event-driven, no polling. |

---

## (c) Gap audit vs Aroot

Already conforming (keep these):
- **Genie is interruptible and reversible.** A click while the window pours in turns it around ([[Smart Dock]]).
- **Dock hide/show retargets from its current value**: `dock.rs:380-387`.
- **One shared 160 ms fade** for menus, panels and previews: `gfx.rs:473-480`.
- **Transparency setting and battery saver are honoured**: `backdrop.rs:60-78`.
- **Hit testing**:
  - icon hit regions are contiguous, including half the spacing on each side: `dock.rs:733-741`;
  - the dock hit area runs to the screen edge (Fitts): `dock.rs:730`.
- **Menus**:
  - Up/Down/Enter/Space/Esc work, Left/Right move across bar menus, and disabled rows are skipped: `app.rs:2459-2491`;
  - hovering across menu titles switches menus, like macOS: `app.rs:1980-1985`.
- **Dock menu**:
  - it lists the app's windows, which gives the hover previews a non-hover path: `app.rs:2338-2371`;
  - Empty Trash asks for confirmation.
- **Removal and attention**:
  - dragging an icon off shows a "Remove" label and makes it translucent: `dock.rs:1407-1408, 1498-1500`;
  - an attention request bounces at most once per request and stops on activation: `dock.rs:849-897`, `app.rs:1399-1421`.
- **Games**: game mode hides everything, which follows the HIG's games exception: `app.rs:1222-1271`.
- **Text and bar size**: 13 DIP text in the bar and menus and a 26 DIP menu bar fit the macOS 13/10 pt defaults.

### P1 — accessibility blockers and HIG "must"
1. **Reduce Motion is ignored.**
   - Where:
     - no `SPI_GETCLIENTAREAANIMATION` is read anywhere;
     - the `WM_SETTINGCHANGE` handler only reacts to wallpaper and `ImmersiveColorSet` (`app.rs:2827-2842`);
     - the genie is gated only by `cfg.genie` (`app.rs:385-386, 895, 944, 986`);
     - `shell.rs:381-387` skips a user who had already turned the minimize animation off (`cur == 0`) but still plays
       the genie.
   - Change: add `motion_reduced()`, which is true when the system animation setting is off, when the original
     `iMinAnimate` was 0, or when the config sets `reduce_motion=on` (`auto|on|off`). When it is true:
     - **genie** becomes a 180 ms fade+scale into the icon (see #13), or an instant minimize;
     - **dock slide** (`dock.rs:370-377, 411-413`) becomes a 150 ms opacity fade with no `ease_out_back` overshoot
       (`dock.rs:294-299`);
     - **intro** (`dock.rs:686-694`) becomes a fade;
     - **launch bounce** (`app.rs:1919`) is replaced by a static "launching" state: the icon at 70 % opacity until a
       window appears;
     - **attention hops** are replaced by the static cue from #10;
     - **magnification** stays, because it tracks the pointer and is the user's choice, but its smoothing is tightened;
     - **reorder slides** are kept, because they track the gesture.
2. **No keyboard path into the dock.**
   - Where: dock windows are `WS_EX_NOACTIVATE` (`app.rs:280-282`), and keys are handled only for menus and panels
     (`app.rs:2865-2870`).
   - Change: add a `dock_focus_hotkey` (default `ctrl+alt+f3`).
     - Reuse `capture.rs:98` (`RegisterHotKey | MOD_NOREPEAT`) and the game-mode unregister in `features/mod.rs:182-189`.
     - On the hotkey: reveal the dock (`revealed=true`), call `SetForegroundWindow(dock.fg)` and focus the first item.
     - Keys:

       | Key | Action |
       |---|---|
       | ←/→, Home/End | Move focus |
       | Enter/Space | `click_item` |
       | Ctrl+Enter | New instance |
       | ↑, Shift+F10, Apps key | `dock_menu` at `item_anchor` |
       | Ctrl+←/→ | Move the item (keyboard reorder, the drag alternative) |
       | Delete | "Remove from Dock" |
       | Esc | Restore the previous foreground window and conceal the dock |

     - Show the name label for the focused item, the same as on hover.
3. **No keyboard path into the menu bar.**
   - Where: menus are fully keyboard-navigable once open (`app.rs:2459-2491`), but nothing opens them from the keyboard.
   - Change:
     - add a `menubar_focus_hotkey` (default `ctrl+alt+f2`) that calls `open_bar_menu(Seg::Logo)` (`app.rs:2321`) with
       the first row highlighted;
     - extend Left/Right past the menus to the status items (Battery, Wi‑Fi, Control, Clock → `open_panel`);
     - add Home/End and type-to-select to `popup_key`.
4. **Panels respond only to Esc.**
   - Where: `app.rs:2866-2870`.
   - Change:

     | Key | Action |
     |---|---|
     | Tab/Shift+Tab | Move through controls in reading order |
     | Space/Enter | Toggle or activate |
     | ←/→ (↑/↓) on sliders | ±5 % |
     | PageUp/PageDown | ±10 % |
     | Home/End | 0 % / 100 % |

     Focus starts on the first control when the panel was opened from the keyboard. Coordinate with
     [[HIG Panels and Controls]].
5. **No focus visual anywhere.**
   - Change: draw the Fluent double ring (rule (b)) around the focused dock tile, the bar title or status item, and the
     panel control. Use the accent colour (`DWM\AccentColor`), or `COLOR_HIGHLIGHT` in a contrast theme. Show it only
     after keyboard input, and hide it on the next mouse move inside Aroot.
   - Menus keep their row highlight (focus-and-selection: highlight in lists).
6. **Invisible to Narrator, Voice Access and other assistive tools.**
   - Where: `handle()` has no `WM_GETOBJECT` (`app.rs:2705-2885`).
   - Change: add UIA fragment providers.

     | Surface | UIA structure |
     |---|---|
     | Dock | `List` "Dock" → `ListItem` per app. Name = app name. ItemStatus = "running, 2 windows, needs attention, minimized". Patterns: Invoke, ExpandCollapse (dock menu), ScrollItem. The Trash's status says empty or full. |
     | Menu bar | `MenuBar` → `MenuItem` |
     | Menus | `Menu` → `MenuItem`, with Toggle for checked rows and IsEnabled for disabled ones |
     | Panels | Button / Toggle / RangeValue |
     | Preview card | `List` of windows, each with an Invoke and a "Close" button |

     - Events:
       - `StructureChanged` when items appear or leave;
       - `MenuOpened`/`MenuClosed`;
       - `AutomationFocusChanged` for #2–#4;
       - `UiaRaiseNotificationEvent` ("Discord needs attention", "Microphone in use by Zoom").
     - Every event is behind `UiaClientsAreListening()` and is never raised in game mode.
7. **Hiding the taskbar removes Windows' camera, microphone and location indicators.**
   - Where: `hide_taskbar=true` by default (`config.rs:157`).
   - Change: add a menu-bar privacy indicator.
     - The glyph carries the meaning, not the colour alone: an orange mic dot and a green camera dot, as on macOS, plus a
       location arrow.
     - Clicking it opens a small glass list of which app is using what.
     - Source: the ConsentStore registry, watched with `RegNotifyChangeKeyValue` (re-armed after each change and
       event-driven). This is read-only, needs no process handles, and is announced through UIA.
     - Hidden in game mode; the watch stops and reads everything again afterwards.
     - Built (`system/inuse.rs`, [[Menu Bar over Windows]]), except the UIA announcement. The registry has no usage times
       on build 26300, so it only serves the location.

### P2 — noticeable fidelity and polish
8. **Contrast themes are ignored.**
   - Where: only transparency is handled (`backdrop.rs:60-78`), and `SPI_GETHIGHCONTRAST` is never read.
   - Change:
     - when a contrast theme is on, draw solid system colours with 1–2 px borders on the dock, bar, menus, panels and
       previews;
     - drop the sheen and shadows;
     - outline the running dots;
     - drop the pill halo;
     - re-evaluate on `SPI_SETHIGHCONTRAST`/`WM_THEMECHANGED`.
9. **Windows text size is ignored.** Done 2026-12-19 for menus, panels, Settings, dialogs and banners
   ([[Rendering and Glass]] › Text size); Spotlight is open; the menu bar and the Dock keep their size on purpose.
   - Where: fixed `13*s` text in `bar.rs:116`, `menu.rs:132-140` and `dock.rs:339`, and `12*s` in `preview.rs:108`.
   - Change: multiply by `TextScaleFactor/100`. Row heights (`menu.rs:140`, 24 DIP), the label height and
     `menubar_height` grow with it. Re-read on `WM_SETTINGCHANGE`/`WM_DPICHANGED`, and check which broadcast Windows
     actually sends.
10. **The attention cue is colour-only, and urgency isn't graded.**
    - Where:
      - the dot is orange (`dock.rs:1523`);
      - the hidden-dock pill is only tinted orange (`dock.rs:1453`);
      - every request gets three hops (`dock.rs:32`).
    - Change:
      - **First flash:** one hop, close to macOS's informational 1 s bounce.
      - **Still flashing after about 3 s (critical):** a hop every ~1.5 s until the app is activated or the flashing
        stops. Track the time of the last `HSHELL_FLASH`.
      - **Non-colour cue:** make the dot larger and give it a contrasting outline ring. This is a shape cue and doesn't
        imitate a badge.
      - **While the dock is hidden:** the icon peeks about 40 % above the edge instead of only tinting the pill
        (macOS behaviour). This uses only the foreground layer, with no blur.
      - Add the UIA notification from #6.
      - Under Reduce Motion or Do Not Disturb (#28), use the static cue only.
11. **No Dock reveal in non-game full screen.**
    - Where: `covers_monitor(fg)` counts as a game (`app.rs:1195-1197`), so a fullscreen browser, video or document
      hides the dock with no way back.
    - Change:
      - when the window is not a game (not in the game list, not `QUNS_RUNNING_D3D_FULL_SCREEN`, not presentation
        mode), the dock hotkey (#2) temporarily reveals the dock and bar;
      - they conceal again on Esc or focus loss;
      - there is never a resident edge strip.
    - Needs an ADR, because it refines principle #4.
12. **No drop target.**
    - Where: there is no `RegisterDragDrop`. Files can't be dropped on app icons, the Trash or the dock (to pin), there
      is no spring loading, and a hidden dock doesn't reveal during a drag.
    - Change: an OLE `IDropTarget` on `dock.fg` (`OleInitialize` on the UI thread):
      - `DragEnter` on the hot zone reveals the dock;
      - `DragOver` feeds `on_move`, so magnification and hit testing work;
      - highlight only the icon under the item;
      - the Trash label reads "Move to Recycle Bin";
      - dropping on an app launches it with the files (`ShellExecuteEx` args, or `IApplicationActivationManager::ActivateForFile` for AUMIDs);
      - dropping on the Trash recycles through `IFileOperation`;
      - dropping an `.exe`/`.lnk` on the dock pins it;
      - holding about 700 ms over a running app spring-loads it, bringing its top window or opening its preview card;
      - outside a target, show `IDC_NO` / `DROPEFFECT_NONE`.
13. **Only one minimize effect.**
    - Where: the dock menu offers "Genie Effect" on/off only (`app.rs:2386`).
    - Change: add **Scale**, a DWM thumbnail that scales and fades into the icon in about 250 ms with no snapshot. Use
      it as the Reduce Motion fallback too. The menu becomes Genie / Scale.
14. **No Downloads stack or folder items.**
    - Where: only Pinned, Running and Trash exist (`dock.rs:39-43`).
    - Change: add `Kind::Stack` after the separator, with Downloads by default.
      - It opens a glass fan or grid that lists the newest files first.
      - Its icon is the newest file.
      - It bounces once when a download finishes (a `.crdownload`/`.part` file is renamed), watched with
        `ReadDirectoryChangesW`.
      - The full popover is reachable by keyboard and UIA.
15. **"Bring All to Front" is missing.**
    - Where: clicking an inactive app with several windows activates only one (`app.rs:1953-1954`).
    - Change: first `DeferWindowPos` the app's other non-minimized windows behind the target (`SWP_NOACTIVATE`, keeping
      their relative order), then activate the target.
16. **The preview card is reachable only by hover, and its close button is small.**
    - Where: it opens only on hover (`app.rs:101`, 380 ms), and the close button is 18 DIP (`preview.rs:180`), below
      the 20 pt minimum.
    - Change:
      - Down from a focused dock item opens the card with arrow navigation, Enter, and Delete to close a window;
      - the close hit area becomes 24–28 DIP (the drawing can stay 18);
      - the hover delay comes from `SPI_GETMOUSEHOVERTIME` (#22).

### P3 — refinements
17. **Magnification is on by default** (`config.rs:152`, 1.75).
    - macOS ships it off, and the HIG discourages motion on interactions people repeat constantly.
    - Change: default off. Alternatively, default 1.5 and offer it once in the dock menu.
18. **The drag threshold is 6 DIP** (`dock.rs:974`).
    - Change: use `SM_CXDRAG`/`SM_CYDRAG`.
19. **Esc doesn't cancel a reorder drag.** Keys don't reach the dock during a capture drag.
    - Change:
      - register a temporary hotkey for `VK_ESCAPE` (no modifiers, `MOD_NOREPEAT`) while dragging, and unregister it
        on drop;
      - store the original index in `Press` (`dock.rs:226-237`);
      - `cancel_drag` restores the original order.
20. **The name label is hidden while the icon bounces** (`dock.rs:1406`).
    - macOS still shows it, so show it.
21. **Springs lose velocity when retargeted.** `ease_out_back`/`ease_in_out` restart from zero velocity
    (`dock.rs:380-387`, `tick` at `dock.rs:1151-1218`).
    - Change: integrate a velocity-keeping spring in `tick`:
      - show: ζ≈0.8, about 0.35 s;
      - hide: ζ=1;
      - Reduce Motion: ζ=1.
    - It stays within the existing frame loop.
22. **The hover delays are constants** (`PREVIEW_DELAY_MS` at `app.rs:101`; `reveal_delay_ms` at `config.rs:159`).
    - Change: derive the preview delay from `SPI_GETMOUSEHOVERTIME`. Keep the reveal delay separate, since it is the
      edge dwell.
23. **No touch reveal.** The hidden dock reacts only to the 3 px strip or the pill (`dock.rs:417-451`).
    - Change: for touch input (pointer type or the `GetMessageExtraInfo` touch signature), a tap in the bottom ~12 DIP
      band reveals the dock.
24. **Missing macOS dock options:**
    - Show indicators for open apps (`dock.rs:1521-1528` always draws them);
    - Animate opening applications (launch bounce);
    - Minimize windows into application icon (off would mean separate minimized tiles after the separator);
    - Show recent apps (opt-in, built only from Aroot's own launch history for privacy).
25. **Copy and localization.**
    - Rename "Squircle Square Icons" to "Uniform Icon Shape" (plain language, `app.rs:2384`).
    - Strings are hard-coded English, for example "Remove" at `dock.rs:1408`; move them into a string table.
    - For an RTL UI language: mirror the dock order and menu-bar sides, and truncate titles at the correct end in
      `fit_text`.
26. **Status and clock dots are colour-only.**
    - Where: coloured status dots in the menu bar extras and the orange clock dot (`bar.rs:322-361`).
    - Change: add a glyph for each state (for example "!" for needs permission and "✓" for your turn), plus UIA names.
27. **Launch bounce length.** Up to 16 hops ≈ 10 s (`dock.rs:34`). macOS bounces until the app is ready.
    - Change: keep the timeout, but stop as soon as `HSHELL_WINDOWCREATED` arrives for that app instead of waiting for
      the next rescan.
28. **Do Not Disturb.** With `QUNS_QUIET_TIME` or `QUNS_BUSY` (`app.rs:1201` already queries the state), attention
    requests use the static cue only, without hops.

---

## Safety check ([[Game and Anti-cheat Safety]])
- **`RegisterHotKey`** (#2, #3, #11, #19). This is not a hook, so it is allowed.
  - Unregister all hotkeys in game mode, as Quick Capture already does.
  - Never try to take Win+ chords: Explorer owns them, and only a forbidden `WH_KEYBOARD_LL` hook could override them.
  - The Esc hotkey exists only during a drag.
- **Low-level hooks stay forbidden.** That rules out four things:
  - tapping Alt or F10 to focus the menu bar;
  - taking over Win+T or Win+B;
  - "push through the edge" pressure detection;
  - global Esc listening.
- **UIA provider** (#6). It runs in-process and is passive: no DLL loads into other processes, and clients come to
  Aroot.
  - Its cost is zero when no client is connected.
  - Gate events with `UiaClientsAreListening()` and disconnect providers in game mode, when the windows are hidden
    anyway.
  - Provider calls must be cheap: answer from cached geometry and never rescan.
- **Privacy watcher** (#7). An `RegNotifyChangeKeyValue` event under HKCU only, with no process handles, so principle
  #3 holds. In game mode it records state and doesn't render.
- **Drop target** (#12). OLE `IDropTarget` is in-process. Frames run only during a drag.
- **Downloads watcher** (#14). Overlapped `ReadDirectoryChangesW` keeps idle at 0 %.
- **Non-game full-screen reveal** (#11). It only ever shows on an explicit hotkey, never over a detected game, and
  never as a resident strip. A resident strip would break independent flip/MPO for video and could sit over unlisted
  borderless games. It needs an ADR because it refines principle #4.
- **Critical bounce** (#10). It adds frames only while an app is actually flashing and is never used in game mode.
- **Reduce Motion** (#1). It lowers CPU and GPU work, which is in line with the principles.
