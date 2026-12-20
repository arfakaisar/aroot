---
tags: [design, hig]
---
# HIG: Menu Bar and Menus

How Aroot's menu bar, bar menus, dock menus, menu bar extras and menu wording should follow Apple's
Human Interface Guidelines (HIG crawl, Dec 2026). Pages used: The menu bar, Menus, Context menus, Dock menus,
Edit menus, Pull-down buttons, Pop-up buttons, Toolbars (macOS), Undo and redo, Keyboards, Writing,
Offering help, Searching.

> [!important] Precedence
> [[Game and Anti-cheat Safety]] beats the HIG. No injection, no global hooks, 0 % idle CPU. Where a HIG rule
> cannot be met without breaking one of those rules, we adapt it (section B) or write an ADR first.

Code references are `file:line` as of commit `b1f4f90`.

---

## A. Rules that apply

### A1. Menu bar layout

1. **Order, left to right:** logo menu (Apple menu), **app name in bold** (app menu), File, Edit, Format,
   View, app-specific menus, Window, Help. Then on the right side: menu bar extras, system status items,
   Control Center, clock. *(The menu bar: Anatomy; macOS)*
   - macOS right side in practice: third-party extras, then system items (Battery, Wi-Fi, ...), Spotlight,
     Control Center, clock. Aroot already matches this: extras, Battery, Wi-Fi, Search, Control Center, Clock.
2. **The Apple menu is always first and is system-owned.** Its items are always available and it never changes per
   app. *(The menu bar: macOS)*
3. **Keep the standard menus and their order.** Do not rename or reorder File, Edit, View, Window or Help.
   *(The menu bar: Best practices)*
4. **Menu titles are short, preferably one word.** Multi-word titles use title case. *(The menu bar)*
5. **App-specific menus go between View and Window.** Order them from general to specific, and mirror the
   app's hierarchy (Mail uses Mailbox, then Message, then Format). *(The menu bar: App-specific menus)*
6. **When space is tight, the menus win.** The system first narrows the spacing between titles, then truncates
   titles, and hides menu bar extras before it crowds the app menus. *(The menu bar: macOS, Menu bar extras)*
7. **The menu bar is 24 pt tall.** *(The menu bar: Menu bar extras)*
8. **Full screen:** the menu bar hides and comes back when the pointer reaches the top edge. *(The menu bar: macOS)* Aroot:
   [[ADR-032 Menu bar over fullscreen apps]].
9. **Every command must be reachable from the menu bar**, including commands in toolbars, context menus and the
   Dock menu. People look in the menu bar first, and it is how keyboard-only users reach commands.
   *(The menu bar: App-specific menus; Toolbars: macOS; Context menus; Dock menus)*

### A2. What each standard menu contains, in order

10. **App menu** *(The menu bar: App menu)*:
    About *App* | separator | Settings… (Cmd+,) | app-specific config items | separator | Services ▸ |
    separator | Hide *App* (Cmd+H), Hide Others (Opt+Cmd+H), Show All | separator | Quit *App* (Cmd+Q;
    with Option held it becomes Quit and Keep Windows).
    - About comes first and sits alone in its group.
    - Use the same short app name (16 characters or fewer, no version number) in About, Hide and Quit.
11. **File** *(The menu bar: File menu)*: New *Item*, Open…, Open Recent ▸ (newest first, names not paths,
    ends with Clear Menu), Close (Option: Close All), Close Tab, Close File, Save, Save All, Duplicate (Option:
    Save As), Rename…, Move To…, Export As…, Revert To ▸, Page Setup…, Print…
    **Close lives in File, not in Window.**
12. **Edit** *(The menu bar: Edit menu; Undo and redo; Edit menus)*: Undo, Redo | Cut, Copy, Paste, Paste and
    Match Style, Delete, Select All | Find ▸ (Find…, Find and Replace…, Find Next, Find Previous, Use
    Selection for Find, Jump to Selection) | Spelling and Grammar ▸ | Substitutions ▸ | Transformations ▸ |
    Speech ▸ | Start Dictation | Emoji & Symbols (the last two are always at the bottom).
    - Undo and Redo are at the top. Where possible, name what will be undone ("Undo Typing").
    - Name it Delete, not Erase or Clear.
13. **Format**: Font ▸, Text ▸. Leave it out if the app has no formatted text. *(The menu bar: Format menu)*
14. **View** *(The menu bar: View menu)*: Show/Hide Tab Bar, Show All Tabs, Show/Hide Toolbar, Customize
    Toolbar, Show/Hide Sidebar, Enter/Exit Full Screen.
    - Always provide a View menu, even if it only has Enter Full Screen.
    - **Show/hide labels must match the current state** (Show Toolbar when it is hidden). The same goes for
      Enter/Exit Full Screen.
    - View changes how things look. It does not move between or manage windows.
15. **Window** *(The menu bar: Window menu)*: Minimize (Cmd+M; Option: Minimize All), Zoom (Option: Zoom All) |
    tab items (Show Previous/Next Tab, Move Tab to New Window, Merge All Windows) | Bring All to Front (Option:
    Arrange in Front) | the app's open windows, **in alphabetical order**, no panels.
    - Always provide it, even for a single-window app (so keyboard users can Minimize and Zoom).
    - Do not use Zoom for full screen. The Window menu does not close windows.
16. **Help** (always the last menu) *(The menu bar: Help menu; Offering help)*: a search field (added
    automatically for Help Book content), *App* Help | separator | a few extra items (release notes and so on).
    Keep it short.

### A3. Labels and writing

17. **Title case for every menu item and title.** Capitalize every word except articles, coordinating
    conjunctions and short prepositions, and always capitalize the last word. *(Menus: Labels)*
    Examples: "Show in File Explorer", "Clear Finished Sessions", "Move Tab to New Window".
18. **Start actions with a verb** (Open, Close, Show). No articles ("View Settings", not "View the Settings").
    *(Menus: Labels; Writing: Be action oriented)*
19. **Ellipsis (…, the single character U+2026) only when the command needs more input before it can finish**:
    a dialog, a picker, a confirmation. No ellipsis for commands that act right away, and none for items that
    open a submenu (those get a chevron). *(Menus: Labels; The menu bar: File menu)*
20. **Consistent vocabulary.** Keep one list of terms and use it everywhere (Settings, Dock, Trash, File
    Explorer, Quit). Use few possessives ("Favorites", not "Your Favorites"). Never write "we". Blank states
    tell people what to do next. *(Writing)*
21. **Tooltips** (help tags): sentence case, start with a verb, 60 to 75 characters at most, don't repeat the
    control's name. *(Offering help: macOS)*
22. **Help text matches the platform**: say "click", not "tap". *(Offering help; Writing)*

### A4. Structure and state

23. **Show the same items every time. Dim items that can't be used, don't hide them** (menu bar menus). A menu
    whose items are all unavailable still opens. *(The menu bar: Best practices; Menus: Labels)*
24. **Context menus are the exception: hide items that don't apply, don't dim them.** (macOS still shows Cut,
    Copy and Paste dimmed.) *(Context menus)*
25. **Order by importance and group related items with separators.** Keep related commands in the same group,
    even rarely used ones (Paste and Match Style stays next to Paste). Context menus have about 3 groups at
    most. *(Menus: Organization; Context menus)*
26. **Use submenus sparingly, and only one level deep.** Consider one when a term repeats in more than two items
    of a group ("Sort by ▸ Date, Score, Time"). Submenus longer than about 5 items should become a menu. A
    submenu stays enabled even when all its items are disabled. Use a submenu instead of indenting items.
    *(Menus: Submenus; Context menus)*
27. **Long menus**: split them, except for user-made or dynamic content (history, bookmarks, window lists),
    which may be long and may scroll. *(Menus: Organization)*
28. **Toggled items**: either a label that changes with the state (Show Map / Hide Map; add a verb if a state
    label is unclear, like "Turn HDR On"), or a **checkmark** for an attribute that is on. Offer a "Plain"-style
    item when several toggles can stack. *(Menus: Toggled items)*
29. **Icons in menus**: use them sparingly. Use the standard icons for standard actions. In a group, give every
    item an icon or none of them. *(Menus: Icons; The menu bar)*
30. **Dynamic (alternate) items** appear while a modifier is held (Minimize becomes Minimize All with Option).
    Never the only way to do something. Mainly in menu bar menus, rarely in context or Dock menus. **One
    modifier only.** The menu is as wide as its widest alternate. *(The menu bar: Dynamic menu items)*
31. **Destructive items** go last and are marked. In pull-down menus, ask people to confirm.
    *(Context menus; Pull-down buttons)*
32. **Pull-down vs pop-up**: a pull-down button lists actions (3 or more items, title only if it adds meaning).
    A pop-up button lists mutually exclusive choices and shows the current one. *(Pull-down buttons; Pop-up buttons)*

### A5. Keyboard

33. **Show shortcuts in menu bar menus, not in context menus.** *(Context menus)*
34. **Keep the standard shortcuts** (Cmd+Z/Shift+Cmd+Z, C/V/X/A, F, N, O, S, P, W, M, H, Q, comma for
    Settings, question mark for Help). Never give a standard shortcut a different job. Add custom shortcuts only
    for the most frequent commands. *(Keyboards)*
35. **Modifier order: Control, Option, Shift, Command.** Prefer Command as the main modifier and Shift as the
    second. Use Option sparingly and avoid Control. Don't add Shift to a key's upper character (show Cmd+?, not
    Shift+Cmd+/). *(Keyboards: Custom keyboard shortcuts)*
36. **Full keyboard access**: every control and menu can be reached with the keyboard. On macOS, Ctrl+F2 moves
    focus to the menu bar. Menus support arrow keys, Return, Esc and typing a name to jump to an item.
    *(Keyboards; The menu bar: Window menu)*

### A6. Dock menus

37. **Content** *(Dock menus; macOS)*: the app's open windows first (a handy way to jump to one), then a few
    high-value custom actions useful when the app is not frontmost or has no windows (Mail: Get New Mail,
    New Message). Then the system items. On current macOS:
    - running app: window list (✓ on the current window), app's custom items, **Options ▸** (Keep in Dock /
      Remove from Dock, Open at Login, Show in Finder, Assign To ▸ All Desktops / This Desktop / None),
      **Show All Windows**, **Hide**, **Quit**. Holding **Option** turns Hide into Hide Others and Quit into
      **Force Quit**.
    - app that is not running: recent documents (if any), Options ▸, Open.
38. **Every custom Dock menu item must also be somewhere else** (menu bar or the app's UI). *(Dock menus)*
39. **Dock divider (empty dock) menu** on macOS: Turn Hiding On/Off, Turn Magnification On/Off, Position on
    Screen ▸, Minimize Using ▸, separator, Dock Settings… (macOS behavior, not HIG text)

### A7. Menu bar extras

40. **Use a symbol, not a picture**: a template (black + clear) icon the system can tint for light or dark bars
    and for the selected state. It sits on a 24 pt bar. *(The menu bar: Menu bar extras)*
41. **A click opens a menu, not a popover**, unless the feature is too complex for a menu. *(Menu bar extras)*
42. **People decide whether an extra is in the menu bar** (normally a setting, optionally offered during
    setup). *(Menu bar extras)*
43. **The system may hide extras** when space is short or there are too many. Don't depend on an extra being
    visible or on its position. *(Menu bar extras)*
44. **Offer the same features somewhere else too**, for example a Dock menu. *(Menu bar extras)*
45. **macOS behavior:** people reorder or remove extras by Cmd-dragging them. Current macOS also lists every
    extra in System Settings > Menu Bar with an on/off switch. Extras sit on the side opposite the app menus.

### A8. Search and help in menus

46. A Help menu with Help Book content gets a **menu search field** that finds menu commands. Search should have
    one clear location, a visible scope, and recent searches that people can clear. *(The menu bar: Help menu; Searching)*

---

## B. Rules adapted for Windows, and why

| # | HIG rule | Aroot adaptation | Why |
|---|---|---|---|
| B1 | Shortcuts shown with ⌃⌥⇧⌘ glyphs | **Show Windows key names: `Ctrl+Shift+S`, `Win+L`, `Alt+F4`.** Modifier order **Win, Ctrl, Alt, Shift, then the key**, which is how Windows writes them (Win+Shift+S, Ctrl+Alt+Del, Ctrl+Shift+Esc). Arrows as glyphs (←→↑↓); other keys as words (Esc, Tab, Enter, Del, F11). Polish it the macOS way: right-aligned in the secondary label color, with the key aligned in its own column so the modifiers line up. | The keys are labeled Ctrl/Alt/Win, and the shortcut is carried out by a Windows app. ⌘ would teach a key that doesn't exist. HIG's real goal (A5) is to show the shortcut people already know, which on Windows is the Ctrl form. |
| B2 | Option key reveals alternate items | **Alt** is our Option. The menu window handles `WM_SYSKEYDOWN/UP` for `VK_MENU` while it has focus, and reads `GetKeyState(VK_MENU)` when it opens. No hooks, no polling. | Alt is the closest modifier. Reading key state only while our own menu has focus follows Safety rule 2. |
| B3 | Standard File/Edit/View items are wired to the front app | Our File/Edit/View/Window/Help items are **stand-ins**: they replay the standard keystroke into the front app (`SendInput`, app.rs:2523-2528). We can't tell whether the app supports a command, so items stay enabled while a real app window is in front and are dimmed when it's the desktop or nothing, or when the window is elevated (input there is blocked by UIPI). Undo/Redo can't name their target. | We have no access to the other app's command state without injection, which is forbidden. |
| B4 | App menu: Settings…, Services | **Left out.** | Windows has no shared Settings shortcut (Ctrl+, only works in some apps) and no Services. A dead item would mislead people. |
| B5 | Hide *App* hides | **Hide = minimize all of the app's windows**, Show All = restore. | Windows has no "hidden app" state. Minimize is the closest thing that can be undone. |
| B6 | About *App* opens the app's About window | **About *App* opens the exe's Properties dialog on the Details tab** (product name, version, copyright) through `SHObjectProperties`. | That dialog holds exactly the information an About window would show. |
| B7 | Apple menu is system-only | The logo menu mirrors the Apple menu, **plus one last group for Aroot itself** (Dock ▸, Aroot Settings…, Open Aroot at Login, Quit Aroot). | macOS has System Settings > Desktop & Dock. Windows has no such place for Aroot, and because Aroot hides the taskbar, a Quit that is always visible matters for Safety rule 8. |
| B8 | Force Quit (Apple menu, Option on a Dock item) | **Force Quit… opens Aroot's Force Quit Applications window** (list of dock apps, "not responding" in red, confirm, then terminate). Alt shows Task Manager as the alternate. The Dock's Alt item is still left out. | [[ADR-010 Force Quit]]: non-game dock apps only, handle opened after confirmation. |
| B9 | Options ▸ Assign To ▸ Desktop | **Left out.** | The public `IVirtualDesktopManager` can only move the caller's own windows. The undocumented APIs break between Windows builds. |
| B10 | Show in Finder | **Show in File Explorer** | It's the platform's file manager, and the bar already calls the shell "File Explorer" (app.rs:1372). |
| B11 | Template (monochrome) extra icons | Aroot's own extras are monochrome text or glyphs. **Tray icons from other apps are drawn in full color by default**, with an opt-in "Monochrome Icons" setting (luminance turned into alpha, tinted with the bar's text color). | On Windows the color often carries the state (a red badge, a green "connected" dot). Removing it would lose information. |
| B12 | A click on an extra opens a menu | Aroot's own extras: **left click = glass menu** (already the case). **Tray icons**: left click = the app's own main action, right click = the app's own Win32 menu. | Windows users expect that split, and tray menus belong to the other process. Restyling them would mean injection. |
| B13 | Menu bar 24 pt | 24 DIP by default, configurable (`menubar_height`). | As the HIG; it was 26 before. |
| B14 | Quit (macOS) vs Close/Exit (Windows) | **Use "Quit" for whole apps and "Close Window" for one window**, everywhere in Aroot. | One vocabulary (A3). The Mac wording is the product's identity. |
| B15 | Ctrl+F2 focuses the menu bar | A **`RegisterHotKey` hotkey** (default to be chosen, for example Win+Alt+M), unregistered in game mode exactly like the capture hotkey (features/mod.rs:183-191). | F10 and Alt belong to the front app. `RegisterHotKey` is not a hook. |
| B16 | Menu bar hides in full screen | An app in full screen: hidden, and down over it after a rest on the top edge ([[ADR-032 Menu bar over fullscreen apps]]). A game: everything hidden. | Safety rule 4 is stricter for games. |

---

## C. Gap audit (current Aroot vs the rules)

Priority: **P1** = visible HIG break or blocker for other fixes; **P2** = clear improvement; **P3** = polish.
Checked against the code on 2026-12-20: **Done**, **Decided** (kept different on purpose) or **Open** stands in front of each
change. The *Where* column is the code of the first audit.

### C1. Menu engine (`src/ui/menu.rs`)

| Pri | Gap | Where | Change |
|---|---|---|---|
| P1 | **No submenus.** Blocks Options ▸, Find ▸, Glass ▸, Recent Items ▸ and the Projects drill-down fix. (rule 26) | menu.rs:27-37 (no child list), render 250-301, app.rs:2459-2491 | **Done**. Add `sub: Vec<MenuItem>` and draw a trailing chevron. A second `Popup` instance opens at the row's right edge, flipping left at the monitor edge. Right arrow enters the submenu, Left arrow or Esc leaves it. Open on hover after about 200 ms, with a forgiving pointer path toward the submenu. One level only. |
| P2 | **The shortcut column holds details** (git branch, session state, file names, status id). It reads like keystrokes. (rule 33/A3) | menu.rs:291-295; features/mod.rs:240, 256, 276, 292, 298, 302 | **Done** (`detail`). Add a `detail` field drawn as a second, smaller line in the secondary color (macOS 14 style subtitles), or as trailing text in a different style from shortcuts. Keep `shortcut` for real keys only. |
| P2 | **No section headers.** Disabled rows stand in for them and look like dimmed commands. | features/mod.rs:252, 254 | **Done** (`header`). Add a `header` kind: small, semibold, secondary color, not focusable. |
| P2 | **No type-select, Home/End or PageUp/Down** in menus. (rule 36) | app.rs:2459-2491 | **Done**. On `WM_CHAR`, jump to the next item whose label starts with the typed prefix (reset after 1 s). Home/End go to the first/last actionable row. |
| P2 | **No keyboard way into the menu bar.** (rule 36, B15) | (none) | **Done** (Ctrl+Alt+F2). Hotkey via `RegisterHotKey` that opens the logo menu with focus. Unregister it in game mode. |
| P2 | **No alternate (Alt) items.** (rule 30, B2) | menu.rs:27-37 | **Done** (`alt`). Add `alt: Option<Box<MenuItem>>`. Swap on `WM_SYSKEYDOWN/UP VK_MENU` while the menu has focus. Size the menu for the wider label. |
| P2 | **No screen-reader exposure** (UIA). Hurts full keyboard access and VoiceOver-equivalent use. | menu.rs (whole file) | **Not wanted (owner's decision, 2026-12-01)**. Answer `WM_GETOBJECT` with a small UIA fragment (MenuItem roles, enabled/checked state). This runs in our own process only. |
| P3 | Menus taller than the screen are clamped, not scrolled. (rule 27) | menu.rs:159-162; features/mod.rs:275 (project list has no limit) | **Done**. Cap the height at the monitor's work area. Add scroll arrows top and bottom, plus the mouse wheel. |
| P3 | Menus fade in. macOS shows them instantly, then on selection the chosen row blinks and the menu fades out. (macOS behavior) | menu.rs:178-181, 200-212 | **Done**. Optional: open instantly; after an item is chosen, blink the row once (about 60 ms) and fade out over about 150 ms. |
| P3 | A bar menu's left edge is at the title's left edge. On macOS the item labels line up with the title text. | app.rs:2330; menu.rs:290 (labels inset by 24) | **Done** (`bar_menu_x`). Shift x left by (24 - hpad) DIP so the label column sits under the title text. |

### C2. Menu bar (`src/ui/bar.rs`, `bar_menu_items`)

| Pri | Gap | Where | Change |
|---|---|---|---|
| P1 | **Window menu has commands that don't belong and misses its own.** Close Window belongs in File. Show All Windows and Show Desktop are system-wide (Mission Control), not this app's windows. Bring All to Front and the window list are missing. (rule 15) | app.rs:2236-2247 | **Done**. Use the Window spec in D4. Move Close Window to File. Remove Show All Windows and Show Desktop (Win+Tab and Win+D still work; Show All Windows comes back per app in the Dock menu). |
| P1 | **File menu order and labels.** Close is last and named "Close Tab/Window". (rule 11, 17) | app.rs:2203-2213 | **Done**: app profiles and mirrored menus; an unknown app gets only Close Window. Order: New, Open… \| Close (Ctrl+W), Close Window (Alt+F4) \| Save, Save As… \| Print… |
| P1 | **Quit *App* shows Alt+F4.** Alt+F4 closes one window, while this item closes every window of the app, so the shortcut is wrong. | app.rs:2201 | **Done**. Remove the shortcut. Show Alt+F4 only on File > Close Window. |
| P1 | **Stand-in items are never dimmed.** File, Edit, View and Help send keystrokes even when the desktop or nothing is in front, or when the window is elevated (`SendInput` is silently blocked). (rule 23, B3) | app.rs:2203-2235, 2248 (no `.enabled(win)`) | **Done** (`keys_reach_front`). Apply `.enabled(win && !elevated)`, where `elevated` comes from `TokenElevation` through a `PROCESS_QUERY_LIMITED_INFORMATION` handle. That is the access level we already use for non-game processes. Leave Help > Search on. |
| P1 | **Dock settings only exist in a hidden context menu.** (rule 9, Context menus: also in main UI) | app.rs:2383-2399 vs 2174-2193 | **Done**. Add **Dock ▸** to the logo menu's Aroot group with the same items as the divider menu (precedent: the Apple menu had a Dock submenu up to macOS 12). |
| P2 | **About *App* opens Explorer with the exe selected.** The label promises an About window. (B6) | app.rs:2195, 2566-2570 | **Done** (`properties.rs`). Call `SHObjectProperties(hwnd, SHOP_FILEPATH, exe, "Details")`. |
| P2 | **View > Enter Full Screen never changes.** (rule 14) | app.rs:2234 | **Done** (`appmenus::in_full_screen`). When `covers_monitor(last_fg)` (app.rs:2955) is true, show "Exit Full Screen". |
| P2 | **Edit menu is incomplete.** No Delete, Dictation or Paste from history. Find is flat. (rule 12) | app.rs:2214-2226 | **Done**, except Delete and Find for an unknown app: their keys don't mean the same everywhere. Use the Edit spec in D4: add Delete (Del), Paste from History… (Win+V) in the clipboard group, Find ▸ (Find… Ctrl+F, Find Next F3, Find Previous Shift+F3, Replace… Ctrl+H), Start Dictation (Win+H) above Emoji & Symbols. |
| P2 | **Logo menu shows Aroot's items as loose rows.** "Open at Login" reads as if it applied to the front app. "Reload Aroot" is a developer action. (B7) | app.rs:2189-2192 | **Done**. Group: Dock ▸, Aroot Settings… (Alt: Reload Aroot), **Open Aroot at Login** ✓, Quit Aroot. |
| P2 | **Workflow labels aren't in title case** and use the ellipsis wrongly. (rules 17, 19) | features/mod.rs: "Clear status items", "Workflow settings…", "Terminal here", "Open vault in Obsidian"; a submenu row must not end in "…" | **Done**. Clear Status Items, Workflow Settings…, Open Terminal Here, Open Vault in Obsidian. |
| P2 | **Projects drill-down replaces the menu in place** with a back row. HIG has no back-navigation in menus. (rule 26) | features/mod.rs; app.rs:2500-2506 | **Done** (one-level submenu, Alt = terminal). The projects become a one-level submenu. Choosing one opens the project; holding Alt on a row gives "Open Terminal Here". Per-project extras (vault, Studio, File Explorer, profile picker) don't fit in one level, so move them to a **Projects panel** (popover is allowed when "too complex for a menu", rule 41) or a second extra. |
| P3 | **Titles are dropped from the end before spacing is reduced.** (rule 6) | bar.rs:220-240 | **Done**. First shrink `hpad` from 9 to about 5 DIP, then shorten the app name, then drop titles. |
| P3 | **Bar is 26 px; HIG says 24 pt.** (rule 7, B13) | config.rs:155 | **Done** (24). Ship 24 as the "macOS" preset (or the default once checked on 100 % and 150 % screens). |
| P3 | **Menu titles use Medium weight.** macOS titles are Regular and only the app name is Bold. | bar.rs:116 | **Decided**: Medium stays ([[Design Guidelines]]). Use `DWRITE_FONT_WEIGHT_NORMAL` for titles (compare screenshots first). |
| P3 | **Shortcut labels are written separately from the keys actually sent**, so the two can drift apart. | app.rs:147-177 vs 2204-2248 | **Done**: the keys are read from the label (`appmenus::key_item`). Generate the label from `key_combo(cmd)` with one formatter that follows B1. |
| P3 | **Help** item "Search Windows" is unclear and has no separator. | app.rs:2248 | **Done**, with a search field over the menu items. *App* Help (F1) \| separator \| Search… (Win+S). Later: a search field that also finds our own menu items (rule 46). |
| P3 | **Logo menu**: no Recent Items ▸; "Log Out…" doesn't name the user. | app.rs:2176-2187 | **Done**. Add Recent Items ▸ (read `shell:recent` when the menu opens; 10 items, newest first, names only, Clear Menu). Use "Log Out *UserName*…". |
| P3 | **Vocabulary drift**: "Show in Explorer" vs "File Explorer"; "Dock Settings…" and "Aroot Settings…" open the same file. (rule 20) | app.rs:1372, 2189, 2365, 2397; features/mod.rs:304 | **Done**. Use "Show in File Explorer". Keep one name per target ("Aroot Settings…" everywhere, or open different sections). |

### C3. Dock menus (`dock_menu`, app.rs:2338-2406)

| Pri | Gap | Where | Change |
|---|---|---|---|
| P1 | **No Options ▸, Show All Windows or Hide. Keep in Dock and Show in Explorer are loose rows.** (rule 37) | app.rs:2360-2372 | **Done**. Use the spec in D5. Show All Windows opens our existing preview card for this app (`open_preview`, app.rs:1032). Hide minimizes the app's windows. Open at Login adds or removes a shortcut in `shell:startup`. |
| P1 | **Unavailable items are dimmed instead of hidden** (Open/New Window when it can't launch; Show in Explorer for Store apps). (rule 24) | app.rs:2363, 2365 | **Done**. Only add these rows when they apply. |
| P2 | **The window list doesn't mark the current window**, has a 10-item cap with no hint, and may show empty titles. | app.rs:2346-2352 | **Done**. ✓ on the window that is `last_fg`, ◆ on minimized ones (macOS Window menu convention). Use the app name when the title is empty. Truncate long titles in the middle. A long list may scroll (rule 27) once the menu engine scrolls. |
| P2 | **Divider menu**: three items repeat "Glass:", the 3-way mode is a flat list of checks, and "Squircle Square Icons" is jargon. (rules 26, 28, 18) | app.rs:2383-2399 | **Done**. Use the spec in D6 (Turn Magnification On/Off, Hiding ▸, Minimize Using ▸, Glass ▸, Icon Shape ▸). |
| ✓ | Jump List: at most 5 recent documents under the window list (`src/system/jumplist.rs`, [[Smart Dock]]), done 2026-12-19. Custom tasks have no documented way to read them. (rule 37) | menus.rs | (done) |
| P3 | **Divider menu has Quit Aroot** (macOS has none there). | app.rs:2398 | **Done**. Optional: remove it once the logo menu's Aroot group exists (it's always reachable there). |

### C4. Menu bar extras (`features/mod.rs`, bar.rs:195-208)

| Pri | Gap | Where | Change |
|---|---|---|---|
| OK | Extras give way before app menus (cut off at 42 % of the width). (rule 43) | bar.rs:199-208 | Keep it. |
| OK | Extras can be turned off. (rule 42) | features/mod.rs | Keep it. Also add a switch for the status extra. |
| P1 (feature) | **No tray hosting**, so with the taskbar hidden, tray apps can't be reached at all. | (new) | **Done** ([[ADR-009 Tray host]]). See the spec in D7 and the safety notes below. ADR needed. |
| P2 | **No user-defined order for extras, and no overflow.** (rules 42, 45) | features/mod.rs:219-232; bar.rs:199-208 | **Done**: `extras_order`, Alt + drag also for tray icons, the chevron. Aroot's own text extras keep their place left of the tray icons: their width changes all the time and they give way first. Add an `extras_order=` list in config, Alt-drag to reorder (mouse capture only while dragging), and a chevron overflow extra for whatever doesn't fit (D7). |
| P3 | The status extra joins any number of script texts into one long label. | features/mod.rs:224 | **Done** (24 characters; tip and menu have all). Cap it at about 24 characters with an ellipsis and list the full items in its menu. Consider one icon plus a count. |
| P3 | Extras have no tooltips. (rule 21) | bar.rs | **Done** (`app/bar_tips.rs`). A hover tooltip after about 600 ms (one-shot timer, no polling), in sentence case. For tray icons, use `szTip`. |

### C5. Safety conflicts (read before building)

- **Tray hosting (D7)** puts no code into other processes and installs no hooks, but it **does intercept other
  processes' messages**. The usual method (as in ManagedShell/RetroBar) creates our own `Shell_TrayWnd`-class
  window that `Shell_NotifyIcon` finds first, then **forwards every `WM_COPYDATA` to Explorer's tray**. Risks:
  - Every app's tray traffic passes through Aroot, including anti-cheat and launcher tray apps (vgtray, EAC,
    Steam). We only read and forward data, and only send their callback messages after **a click by the user**,
    never on our own. Still, it is new contact with game-adjacent processes. **An ADR is required**, and it
    needs a real Vanguard test.
  - **AppBar messages** (`SHAppBarMessage`) also go to whichever `Shell_TrayWnd` is found first. Ours would
    receive every appbar client's traffic, Aroot's own included. Forwarding must be complete and synchronous,
    or full-screen detection (`ABN_FULLSCREENAPP`, Safety rule 4) breaks. Aroot's own
    `FindWindowW("Shell_TrayWnd")` (shell.rs:97) would find its own window. Locate Explorer's window by
    process instead.
  - Being found first requires staying above Explorer's window in z-order. ManagedShell re-asserts this **on a
    timer, which breaks Safety rule 6** (no idle work). Re-assert only on `TaskbarCreated`,
    `WM_WINDOWPOSCHANGING` and display changes.
  - If Aroot crashes, the window disappears and `Shell_NotifyIcon` goes back to Explorer. That's only safe if
    we forwarded **everything**, not just the icons we show.
  - Tray icons that animate (CPU meters) cause redraws. Combine them into at most one redraw per frame period,
    draw nothing in game mode, but **keep forwarding in game mode**.
  - Clicking an icon needs `AllowSetForegroundWindow(owner_pid)`. The pid comes from
    `GetWindowThreadProcessId`, with no process handle, which is fine.
  - Alternative with no interception: read Explorer's tray through UI Automation (out of process, using
    events rather than polling). It's fragile on Windows 11's XAML tray and its click fidelity is worse, but
    it needs no ADR. Weigh it in the ADR.
- **Force Quit for one app** (the macOS Dock with Option, or "Force Quit *App*") needs `PROCESS_TERMINATE`,
  which breaks Safety rule 3 as written. Keep "Force Quit…" opening Task Manager unless an ADR allows
  terminating **non-game, dock-owned** processes after a confirmation.
- **Keyboard into the menu bar** (B15): `RegisterHotKey` is fine. Unregister it in game mode. Never use
  `SetWindowsHookEx` or global polling of Alt or modifier keys. Read modifiers only while our menu has focus.
  The existing 50 ms fallback watcher (menu.rs:304-340) only runs while a menu is open, which is acceptable.
- **Stand-in keystrokes** (`SendInput`) are not a hook and only go to the window that was in front before the
  menu opened. The UI is hidden in game mode, so a game is never the target. Keep it that way.
- **Jump Lists and Recent Items**: read only when the menu opens. No file watchers or timers.

---

## D. Proposed menu specs

Notation: `|` = separator, `▸` = submenu, `(Alt: X)` = alternate item while Alt is held, `[✓]` = checkmark
state, keys at the right follow B1. *App* = the front app's short name.

### D1. Logo menu (Apple menu)
```
About This PC
─────────────
System Settings…
Microsoft Store
─────────────
Recent Items              ▸   (10 newest from shell:recent, names only · ─ · Clear Menu)
─────────────
Force Quit…          (Alt: Task Manager  Ctrl+Shift+Esc)
─────────────
Sleep
Restart…
Shut Down…
─────────────
Lock Screen          Win+L
Log Out <UserName>…
─────────────
Dock                      ▸   (same items as D6, minus Dock Settings…)
About Aroot                   (icon, version, Check for Updates)
aroot Settings…               (Alt: Reload aroot)
Open aroot at Login     [✓]
Quit aroot
```

### D2. App menu (front app *App*)
```
About <App>                   → Properties ▸ Details (dimmed if no exe path)
─────────────
Hide <App>                    (Alt: Hide Others)
Hide Others
Show All
─────────────
Quit <App>                    (no shortcut; dimmed if no app window)
```

### D3. File
```
New                  Ctrl+N
Open…                Ctrl+O
─────────────
Close                Ctrl+W
Close Window         Alt+F4
Save                 Ctrl+S
Save As…             Ctrl+Shift+S
─────────────
Print…               Ctrl+P
```
For File Explorer / desktop (Finder-like), later: New Window (Ctrl+N), New Folder (Ctrl+Shift+N),
Open, Close Window, Get Info (Alt+Enter), Rename (F2), Move to Trash (Del).

### D4. Edit, View, Window, Help
```
EDIT
Undo                 Ctrl+Z
Redo                 Ctrl+Y
─────────────
Cut                  Ctrl+X
Copy                 Ctrl+C
Paste                Ctrl+V
Paste from History…  Win+V
Delete               Del
Select All           Ctrl+A
─────────────
Find                      ▸   Find… Ctrl+F · Find Next F3 · Find Previous Shift+F3 · Replace… Ctrl+H
─────────────
Start Dictation      Win+H
Emoji & Symbols      Win+.

VIEW
Actual Size          Ctrl+0
Zoom In              Ctrl+=
Zoom Out             Ctrl+-
─────────────
Reload               F5
─────────────
Enter Full Screen    F11      (“Exit Full Screen” when covers_monitor)

WINDOW
Minimize             Win+↓    (Alt: Minimize All, for every window of <App>)
Zoom                          (toggle maximize)
Move & Resize             ▸   Left Win+← · Right Win+→ · Fill Win+↑ · Center · Snap Layouts… Win+Z
─────────────
Bring All to Front            (raise all windows of <App>, keeping their order)
─────────────
<window title A>        [✓ active, ◆ minimized]   (alphabetical, front app only)
<window title B>

HELP
<App> Help           F1
─────────────
Search…              Win+S
```
Format: leave it out (we can't know whether the app has rich text). App-specific menus: only for File
Explorer later (Go ▸ Recents, Documents, Desktop, Downloads, Home, This PC, Network | Go to Folder… Ctrl+L).

### D5. Dock icon menu
```
RUNNING                                   NOT RUNNING
<window titles>   [✓ active, ◆ min]       <recent docs from Jump List, ≤5>
─────────────                             ─────────────
<Jump List tasks, if any>                 Options ▸
─────────────                               Keep in Dock        [✓]
New Window                                  Open at Login       [✓]
Options ▸                                   Show in File Explorer
  Keep in Dock        [✓]                 ─────────────
  Open at Login       [✓]                 Open
  Show in File Explorer
─────────────
Show All Windows      → preview card for this app
Hide                  (Alt: Hide Others)
Quit                  (Alt: Force Quit…, after an ADR; until then no alternate)

TRASH:  Open | Empty Trash…
```
Items that don't apply are **left out**, not dimmed (context-menu rule). For example, no Show in File Explorer
for Store apps and no Open at Login without a launch target. No shortcuts are shown.

### D6. Empty-dock (divider) menu
```
Turn Hiding On / Off          (Hiding ▸ instead, since aroot has three modes:)
Hiding                    ▸   Smart (Hide When Windows Overlap) · Never · Always   [✓ current]
Turn Magnification On / Off
Turn Window Previews On / Off
Minimize Using            ▸   Genie Effect · Scale Effect   [✓ current]
Glass                     ▸   Ultra Clear · Clear · Tinted   [✓ current]
Icon Shape                ▸   Original · Squircle   [✓ current]
─────────────
Dock Settings…
```
(At most 3 groups, no shortcuts. Use the "Turn X On/Off" labels that macOS uses here, instead of checkmarks.)

### D7. Menu bar extras: tray icons and overflow
- **Layout, right to left** before the status icons: pinned tray icons in the user's order, then Aroot's own
  extras (Status), then the **overflow chevron** (`›`, a template glyph). Draw icons at 16 px
  (at 100 %), vertically centered on the bar, with the same pressed/open capsule as the other extras.
- **Who is shown**: only icons the user pinned (`tray_pins=` in config, keyed by exe path + GUID or uID). New
  icons go to the overflow until pinned (rule 42). When space is short, pinned icons move into the overflow
  before any app menu is touched (rule 43).
- **Click**: left = the owner's main action (`NIN_SELECT` / `WM_LBUTTONUP`, version 4 coordinates set to the
  icon's lower-left corner so the owner's menu drops down from the bar). Right = `WM_CONTEXTMENU`. Hover = `szTip`
  tooltip. Balloon notifications go to Windows notifications (we don't draw them).
- **Overflow menu** (an Aroot glass menu, not a popover):
```
<icon> <tooltip name, ≤40 chars>          (click = left-click action; Alt+click = its own context menu)
<icon> <tooltip name>
…                                          (scrolls if long; user content, rule 27)
─────────────
Customize Menu Bar…                        → config (later: a small settings panel with on/off switches)
```
  Each overflow row gets a submenu with **Show in Menu Bar** [✓] once submenus exist, so people can pin and
  unpin without editing config. Reordering is Alt-drag on the bar (Cmd-drag on macOS).
- **Monochrome Icons** [✓] (off by default, B11) under Customize.
- **Game mode**: nothing is drawn and the overflow is closed. Forwarding to Explorer continues (C5).
- *Built (2026-12-13), macOS 27 style:* no overflow menu; a « / » chevron leftmost of the extras lays the hidden
  icons out **in the bar** left of it and folds them back into it (critically damped spring, ≈250 ms, no
  overshoot, fade in the second half; Reduce Motion: they fade in place). App menu titles give way while they are
  out (spacing, then the app name, then titles); the logo and a shortened app name always stay. Right click on the
  chevron = *Show in Menu Bar* checklist. The open-menu highlight on light bars is a neutral grey (0.40 at 30 %)
  that darkens and desaturates what is under it, as macOS 27 does (black 10 % before); dark bars keep white 24 %.
  The battery glyph is 23.5 × 12 DIP: solid charge, translucent empty track, the bolt cut out of the charge.

### D8. Aroot's own extras (workflow)
```
STATUS (left click)
  <status text>                       detail: <id>
  ─────────────
  Clear Status Items
```

---

Related: [[Game and Anti-cheat Safety]] · [[Event Model]] · [[ADR-007 Workflow features and IPC]] · [[Status Panels]]
