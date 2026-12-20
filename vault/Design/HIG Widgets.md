---
tags: [design, hig]
date: 2026-12-19
---
# HIG Widgets

What Apple writes down about widgets, what macOS does with them on the desktop (Sonoma and later), and how
Aroot's desktop widgets follow it. Small to extra large sizes. Scope: `src/ui/desk/` (windows, `grid.rs`, drawing, the
gallery's previews, `edit.rs` = a widget's options), `src/app/desk_glue.rs` (settings, menu, saving),
`src/system/btbattery.rs` (Bluetooth levels), `src/system/weather.rs` + `http.rs`, `src/system/zones.rs` (cities),
`src/features/tasks.rs` (a note's tasks), Settings > Widgets (`src/ui/settings/gallery.rs`).

> [!important] Precedence
> [[Game and Anti-cheat Safety]] wins over every rule here: the widgets are our own top-level windows (nothing is
> put into Explorer's desktop), nothing polls, nothing is drawn while a widget is covered, everything hides in
> game mode.

Related: [[Design Guidelines]], [[HIG Visual System]], [[Rendering and Glass]], [[Event Model]], [[Configuration]]

> [!note] How sure the numbers are
> Apple publishes **no** widget dimensions for macOS: the HIG's size table is for iPhone/iPad and says "No
> additional considerations for macOS". Sizes, gap and radius below are measured on a Mac by others (one source,
> one machine) or inferred; they are marked. What Apple's own widgets look like inside (clock face, type sizes) is
> not written down anywhere: done in spirit and checked by eye against screenshots.

---

## (a) Rules that apply

### Size, grid, shape
| What | Value | Source |
|---|---|---|
| Small widget | **164 × 164 pt** | measured, macOS desktop [1] |
| Medium / large / extra large | 344 × 164 / 344 × 344 / 704 × 344 pt | measured [1] |
| Space between widgets | **16 pt** (344 = 2 × 164 + 16; 704 = 2 × 344 + 16) | inferred from [1] |
| Corner radius | about **28 pt** (27.88) under Liquid Glass, continuous curve; about 21 pt before | measured [1]; older value inferred [2] |
| Content margins | **16 pt** standard; **11 pt** for tight content (grids of circles, full-bleed shapes); "widgets use smaller margins on the desktop on Mac" | HIG Widgets [3], WWDC20 [4] |
| Shape inside the widget | concentric with the widget's corner (`ContainerRelativeShape`) | HIG Widgets [3] |

### Content and type
1. **A widget shows one idea at a glance.** The small size has a single tap target: the whole widget opens its
   app at the matching place. No scrolling, no controls in small. [3]
2. **System font, text styles, nothing under 11 pt.** [3] macOS ramp used here: Caption 2 = 10 pt, Subheadline =
   11 pt, Body = 13 pt, Title 1 = 22 pt, Large Title = 26 pt (HIG Typography).
3. **Few colours, the app's own accent.** Calendar is red: weekday in red capitals, the date large underneath
   (like the app's icon), then what is next. [4]
4. **Empty and loading states are designed**, not blank ("No events today"-style text in secondary colour). [3]
5. **Keep the content current without animation**: widgets are snapshots on a timeline, the clock included.
   Apple's clock widget has a sweeping second hand; third-party widgets may not update more often than a few
   times an hour. [3]

### On the desktop (macOS behaviour, Sonoma+)
6. **Stuck to the desktop**: under every window, never floating above; they scroll away with the desktop under
   Mission Control and Show Desktop puts the windows aside, not the widgets. [5]
7. **Full colour only while the desktop is in front.** With a window active the widgets fade to a translucent,
   one-colour look that takes its tint from the wallpaper; a click on the desktop brings the colour back. [6]
   WidgetKit calls the dimmed look the *vibrant* rendering mode: content is desaturated to one colour, hierarchy
   comes from opacity. [7]
8. **Settings** (Desktop & Dock > Widgets): Show Widgets "On Desktop" / "In Stage Manager"; widget style
   Automatic / Monochrome / Full-color (Sonoma); later "Dim widgets on desktop": Automatically / Always /
   Never. [8][9]
9. **Placing**: drag anywhere; near another widget an outline shows where it will snap so that widgets line up
   and keep the same distance. There is no grid over the whole desktop. Desktop icons move out of the way. [5][6]
10. **Menus**: right-click on the desktop → "Edit Widgets…" (opens the gallery). Right-click on a widget →
    Edit "<name>", the sizes (Small / Medium / Large / Extra Large, the current one ticked), "Remove Widget",
    "Edit Widgets…". [10]
11. **Tahoe**: "Icon & widget style" Default / Dark / Clear / Tinted; widgets are Liquid Glass plates, content
    can render *accented* (one tint over glass). [7][11]

### Apple's small widgets (look)
- **Clock**: round face filling the widget up to the tight margin, numerals 1–12, black hour and minute hands
  (thin stem at the hub, thick bar outside), orange second hand and hub pin; face white by day, black at night.
- **Calendar** (Up Next / Date): red weekday in capitals, large light date, events with a coloured bar at the
  left, title in emphasised body text, time underneath in secondary colour.
- **Calendar** (Month): red month name, single-letter weekdays, the days in a grid, today on a red disc.
- **Batteries**: 2 × 2 rings, one per device (this Mac, AirPods, …): green arc for the level from 12 o'clock,
  a bolt in a gap at the top while charging, red when low, device glyph in the middle; unused rings stay as
  empty tracks. Ring colours as described by a third party [12].

Sources: [1] github.com/salah-kit/Salah issue 28 + pull 51 (measured on macOS, one machine) · [2]
developer.apple.com/forums/thread/796917 · [3] developer.apple.com/design/human-interface-guidelines/widgets ·
[4] WWDC20 session 10103 "Design great widgets" · [5] sixcolors.com macOS Sonoma review · [6] macstories.net
macOS Sonoma preview · [7] developer.apple.com/documentation/widgetkit/preparing-widgets-for-additional-contexts-and-appearances ·
[8] macworld.com (Sonoma widget style) · [9] support.apple.com/guide/mac-help/mchl52be5da5 · [10]
support.apple.com/108996, idownloadblog.com · [11] macrumors.com 2025-06-13, eclecticlight.co · [12]
github.com/Zeldown/AppleWatchBattery

---

## (b) What Aroot does

| | |
|---|---|
| Size | small 164 DIP square; medium 344 × 164 DIP (two cells and the gap between); large 344 × 344 DIP (2 × 2 cells); extra large 704 × 344 DIP (4 × 2). Calendar: all four; Month: small, large, extra large; Batteries, Weather, Reminders: small to large; Now Playing: small, medium; Clock: small. 16 DIP between widgets and to the edges of the area, radius 28 DIP (continuous), at each monitor's own scale |
| Area | primary monitor: under the menu bar, above the Dock's place; other monitors: the whole screen |
| Grid | cells of 180 DIP, counted from the **top right** (column 0 = right edge, row 0 = top), like macOS fills the desktop. A medium or large widget's cell is its top right one; it covers the next column (large: the next row) too and is moved in from the left and bottom edges so it fits. A display with no room for a size shows the next smaller one (`config.ini` keeps the size asked for); a widget whose place is taken (or covered) takes the first free place that fits it, down the right-hand column, then the next. With no such place (a display went away) it is shown in a smaller size, then on another display; two lie on each other only when no cell is free anywhere |
| Default | Clock, Calendar, Batteries in the right-hand column of the primary monitor; the others are added by hand |
| Style | Settings > Widgets "Widget style" (`widget_style`). Every style is a clear Liquid Glass plate (the Dock's material, live, see Glass below); the plate over it makes the style. **Default** = clear glass (light in Light mode, dark in Dark mode) + a white (Dark mode: 0.11 grey) veil only as strong as the full-colour content needs for 4.5:1 over the wallpaper under it (0 … 0.62), full colour · **Dark** = clear dark glass + the 0.11 grey veil solved the same way and the dark palette's colours, in Light mode too · **Clear** = clear glass (the Dock's), a veil in a deep shade of the wallpaper's hue only as strong as white content needs (none over a dark wallpaper, at most 0.6), white content with a soft shadow · **Tinted** = clear glass + a plate in the wallpaper's colour (alpha 0.42 … 0.88, the least that keeps white content at 4.5:1; the glass and its lensed rim show through), content in a light tint of it. Dock and widgets share one material: the same lens (band 0.55 × corner radius), glow and clear rim (`gfx::clear_rim`) |
| Wallpaper colour | the average of 8 × 8 points of the wallpaper under the widget's cell, mapped by the fit mode (fill / fit / stretch / centre / tile; span as fill per monitor). The wallpaper is decoded once, at most 256 px, on a short-lived thread when its file, fit mode or the desktop colour changes (`WM_SETTINGCHANGE` and the appearance events the menu bar's tone already follows); a widget samples it again only when its cell changes. Not while hidden (game mode) |
| Tinted plate | the wallpaper's hue, chroma × 2.2 (at most 0.85), lightness chosen so its relative luminance is the wallpaper's × 0.55, at most **0.14** (white content ≥ 4.5:1, also dimmed with transparency off); solved against the style's glass under it |
| Margins | 16 DIP (Calendar, Month), 11 DIP (Clock face, Batteries rings) |
| Type | Segoe UI Variable: caps 11 bold, date 34 regular, event title 12 semibold, secondary 11, clock numerals 14 semibold, month days 11 medium; large: month days 15 medium, month name 13 bold, values 12; nothing under 10 |
| Full colour | the desktop is the front window (`Progman` / `WorkerW`) |
| When dimmed | Settings > Widgets "Dim widgets on desktop" (`widget_dim`): Automatically (while an app is in front), Always, Never |
| Dimmed | an app is in front (or Always): still the style's clear Liquid Glass, as see-through as Clear (macOS 27). Only a veil in a deep shade of the wallpaper's hue, as much as white content needs for 4.5:1 (none over a dark wallpaper, at most 0.75 for light glass over white), white content × 0.88 with its soft shadow; transparency off: the wallpaper-tinted plate, solid. Every plate lies under the glass's specular rim (drawn before the chrome), so the lens and rim look as when focused; a **150 ms** fade (none with Reduce Motion). The glass never switches: every frame of the fade, dimmed, dragged and each style is glass (Arfa: unfocused widgets "very ugly", not glass, 2026-12-13; the Tinted-strength plate 0.42 … 0.88 still read as a flat card, 2026-12-14) |
| Legibility | primary text against what is behind it (plate over the simulated glass over the wallpaper's colour), stand-in wallpapers light / dark / amber / white: Default 11–15:1, Dark 11–14:1, Clear ≥ 5.4:1, Tinted ≥ 4.8:1, dimmed ≥ 4.6:1 (`--desk-render` writes the table; a unit test holds ≥ 4.5:1 on eight wallpapers, white and black included) |
| Transparency off | Default and Clear: no plate, full colour on the opaque surface; Dark and Tinted / dimmed: their plate, solid |
| Contrast theme | opaque surface, one colour always |
| Click | Calendar and Month open the Calendar panel, Batteries the Battery panel, Now Playing the Control Center, Clock opens Windows Clock, Weather its options (without a connection: tries again), Reminders the note (none yet, or gone: the Open dialog). Now Playing's previous / play-pause / next act when let go over them (pressed: 0.55 and slightly smaller); no drag starts on them and the front app keeps the focus |
| Right-click | header (name, and its city) · the sizes it comes in, the current one ticked (Clock: Small ✓ disabled; a size there is no room for, or that its display is too small for: disabled) · Edit "<name>"… (its own options, see below) · Remove Widget · Weather: Weather Data by Open-Meteo.com (the source's page) · Edit Widgets… (the gallery). A new size keeps the cell; widgets in its way move to the nearest free place |
| Options | `widget=` line, after the size. **Clock**: a city (its time zone by Windows' own data, offline; this PC's time by default). **Calendar**, **Month**: the dates under one heading of the calendar note, or all. **Weather**: the city, and °C / °F / Auto (Windows' region). **Reminders**: the Markdown note. The window (`edit.rs`): 300 DIP wide, opaque, next to the widget; a search field and a list (Clock, Weather) or the list alone; arrows, Return, Tab with a focus ring; a choice counts at once; Done, Esc or a click elsewhere closes it, so does game mode. Reminders has one option, so its item opens Windows' Open dialog directly, in a helper process (`system/pick.rs`, as Get Info: [[ADR-030 Taskbar guard and helper processes]]) |
| More than one | any number of a kind (40 widgets in all), each with its own size and options |
| Gallery | Settings > Widgets, opened by "Edit Widgets…" of a widget's menu and of the desktop's (shell mode, companion mode): a card per widget with a preview of each size at half size, drawn by the widgets' own code with their data in the chosen style, on a flat plate in the colour the glass has over the wallpaper. Green + at the corner: a click adds one more of that size in the first free place; a size that is on the desktop has an accent outline, a bold name with how many there are, and a grey − at its right corner that removes the last one added. Extra large goes on a row of its own. Weather and Reminders show made-up content until one is set up. No room, or no display big enough: the card says so. Tab and Space work too. Nothing is subscribed to for the previews |
| Medium look | Calendar "Up Next": weekday, date and month on the left (128 DIP), the next three dates on the right · Batteries: the four rings in a row (62 DIP), each device's level under its ring · Now Playing: artwork 132 DIP on the left; app, title, artist and the buttons on the right |
| Large look | Calendar "Up Next": weekday and date, month and year at the right, then the next seven dates (more: six and "3 more") · Month: name and year, a 7-column grid with 15 pt days, today on a red disc, an accent dot under days with a date · Batteries: a list (44 DIP rows): device glyph, name, level, a small battery, a bolt while charging |
| Extra large look | two large halves: Calendar: this month and, next to it, today with the next dates · Month: this month and the next one |
| World clock | the city above the hub, the difference ("+9 h", "+5:30") and Today / Tomorrow / Yesterday under it, all under the hands |
| Weather | city, temperature, the sky as a word and a symbol, the day's high and low; medium: and the next six hours; large: and five days with their range, "Open-Meteo.com". Symbols are our own shapes (`sky.rs`), in the widget's one or two colours. No city: how to choose one; loading, no connection: said in words; weather older than 65 minutes: its age |
| Reminders | the note's name and how many tasks are open; small and medium four rows, large ten (more: the last row counts the rest). The circle ticks the task: filled at once, gone with the note's next reading, empty again if it could not be saved. The text opens the note. No note, a note that is gone or can't be read, all done, no tasks: said in words |
| Now Playing | small: artwork 56 DIP (radius 8), title, artist, the buttons. No artwork: a quiet tile with a note; no session: "Not Playing", the buttons dimmed and dead. One-colour looks desaturate the artwork (opacity 0.92), as WidgetKit's accented and vibrant modes do |
| Bluetooth batteries | after this PC, in the order Windows lists them: each connected device that reports a level, with its type's glyph (headphones, speaker, mouse, keyboard, gamepad, phone, computer, watch, other). Red at 20 % and below. Whether one is charging is not known to Windows. Small and medium show the first four, large the first seven |
| Drag | after 4 DIP of movement the widget turns see-through (its glass window at opacity 0.75, its plate × 0.75, content as is) and goes above the other widgets; an empty rounded outline (radius 28 DIP continuous, white 1.5 DIP at 0.6 inside the cell's edge, black 1 DIP at 0.22 just outside it, so it shows on light wallpapers too) marks the cell it would land in, in a click-through layered window of its own right under the widget, drawn again only when that cell changes. On release it is solid at once, the outline goes, and it settles (200 ms ease-out, cubic, no overshoot) into the nearest cell of the monitor under its middle; widgets already there move into the place this one left, lying there as they lay under it (two of a size swap), else to the nearest free place; with no room for them the drop doesn't happen (`grid::rearrange`); saved to `config.ini` |

### When a widget is drawn
| Widget | Data | Drawn again when |
|---|---|---|
| Clock | local time | the bar's minute timer (aligned to the minute); hour or minute changed |
| Calendar | date + the Calendar panel's upcoming dates | minute timer, only if the date or the list changed |
| Month | date (large: and the upcoming dates) | minute timer, only if the date or the list changed |
| Batteries | `GetSystemPowerStatus` | a power notification (level, adapter) changed it |
| Batteries, Bluetooth | `DEVPKEY_Bluetooth_Battery` ({104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2) of the device's nodes, through the Configuration Manager; a `DeviceWatcher` over the paired devices says which are connected | a device connected or disconnected (read then and once more 6 s later: headsets report late), a power notification or resume, and the minute timer, as the level has no change event; on a worker, and nothing is read with no device connected |
| Clock, another city | Windows' time zone data (`SystemTimeToTzSpecificLocalTimeEx`), with its summer time rules | as Clock |
| Weather | Open-Meteo, at most every 30 minutes, only while seen ([[ADR-034 Weather over the network]]) | an answer came; the minute timer, only if the age shown, the hours left or the day there changed |
| Reminders | `- [ ]` lines of the note | a change notification for the note's folder (one waiting thread per note shown; none in game mode); a resume, a drive or the network that came, a click on the widget |
| Now Playing | the media session (`controls::media_watch`, shared with the Control Center; ends with its last user) | the session's own events (track, play / pause, another app) |
| all | | theme / accent / contrast change, scale change, the fade's frames, the style, a new wallpaper colour under it (Clear, Tinted, dimmed) |

No timer of its own except the frames of a fade or a slide and one one-shot timer for the next weather (and, while dragging, nothing but the window move and,
on a new target cell, one outline draw). The media session and the Bluetooth watcher are subscribed only while a widget
that shows them is on screen, and let go in game mode (`desk::sources`), and so are the watched notes; the weather's timer ends with them. A widget that lies completely under the front
window is not drawn; it catches up at the next foreground change, minute tick or end of a window move. Hidden
(no drawing, nothing read) in game mode and while the interface is hidden.

---

## Decided adaptations
| Topic | Decision | Why |
|---|---|---|
| Where the windows live | Our own top-level windows at the bottom of the window order, not children of the desktop | Putting a window into Explorer's desktop is injection into another process's window tree (safety) |
| Show Desktop (Win+D) | While the desktop window is raised over the windows, the widgets sit at the bottom of the topmost band; back to the bottom when an app comes to the front | Windows raises the desktop over everything that is not topmost |
| Desktop icons | Do not move out of the way; the default column is at the right edge, icons start at the left | Moving icons means driving Explorer's list view from outside |
| "Edit Widgets…" | Opens the gallery in Settings > Widgets, not a strip over the desktop; Explorer's own desktop menu has no entry (Aroot's desktop menu has) | One window for every setting; Explorer's context menu can only be extended by a shell extension loaded into Explorer |
| Edit Widget | A small window beside the widget, not the widget turning over | A widget's window never takes the focus, and a text field needs it |
| Ticking in Reminders | Writes the note at once (no delay to undo): the note is opened so that nobody else writes meanwhile and read again, the task must still be the same one (two that say the same are ticked only while the note is as it was shown), and one byte is written in place: no temporary or backup file, the note is never gone or half written, links, encoding and line endings stay | Two programs may have the note open; nothing else of it may change |
| Weather | A typed city, no location service; the source's link is in the menu and the options, named on the large size only | Nothing is sent that wasn't asked for; a small widget has one tap target and no room for a link |
| Placement | A cell grid per monitor from the top right, not free placement; while dragging, an empty rounded outline marks the target cell and the widget turns see-through (Arfa, 2026-12-13) | Same visible result (aligned, even gaps), survives scale and resolution changes; the outline is macOS 27's |
| Sizes | Only those with a layout of their own: no medium or large Clock, no medium Month, no large Now Playing; extra large for Calendar and Month only | A second size of the same picture adds nothing; macOS's larger clocks are world clocks |
| Glass | Live Liquid Glass on every widget, all styles and sizes (each widget's glass window is a liquid surface with its rounded-rect shape: refraction at the rim, bevel light, the face matrix; content drawn above it as before). It renders only while no other app's window lies over the whole of it (the capture would show that window), at the display's refresh (≤ 60) for changes behind it (an animated wallpaper follows frame for frame), never for a still wallpaper (Arfa: the glass's copy "has a much lower frame rate than the real one", 2026-12-13). A dragged widget bends the wallpaper under its rim, not the other widgets (they are kept out of the capture like all our glass). DWM's glass where Liquid Glass is off or unavailable (Arfa: "widgets aren't Liquid Glass at all", 2026-12-13) | macOS 27 widgets are Liquid Glass plates; the capture can't see what lies under a covering window, so a covered widget keeps its last picture ([[ADR-012 Live refraction via screen capture]] amendment) |
| Dimmed look | Widget style Default / Dark / Clear / Tinted (Settings > Widgets); Clear and Tinted take the wallpaper's colour like macOS 27; full colour → dimmed in ≈150 ms (Arfa, 2026-12-13) | macOS 27 "Icon & widget style"; measured ≤67 ms switch on macOS 27 recordings |
| Clock | No second hand; redrawn once a minute | 0% CPU idle: no per-second work |
| Batteries | Only devices whose level Windows keeps as a device property (hands-free headsets, Bluetooth LE devices with the Battery Service); nothing is asked of a device itself | Reading it from the device would open a connection and wake it; 2.4 GHz dongles and vendor protocols need the vendor's software |
| Low Power ring | Green / red only, no yellow | No palette token for it; Windows battery saver is shown in the Battery panel |
| Calendar | "Upcoming dates" of Aroot's Calendar panel, not a calendar account | The data source Aroot has |
| Month | Monday first | As the Calendar panel |
| Font | Segoe UI Variable | No SF on Windows ([[HIG Visual System]]) |
| Clicks | The body takes clicks without becoming the active window; a click on the soft shadow around it does nothing | The front app keeps the focus (`WS_EX_NOACTIVATE`); the shadow is part of the layered window |

## Gaps (not done)
- Bluetooth batteries have not been seen with a real device yet (no paired device on the development PC); the matching of
  devices and levels is unit-tested.
- Reminders shows open tasks only: no due dates, no adding a task. Network drives that send no change notifications
  are read again after a resume, a network change, a click, or when the widget is shown again.
- With Liquid Glass on, the widgets are excluded from other apps' screen captures (like the Dock and the bar; use
  `aroot --screenshot`), and a dragged widget does not bend the other widgets under its rim (macOS 27 does).
- A widget partly covered by a window keeps its last glass picture until the window leaves (an animated wallpaper
  stands still under it meanwhile).
- Show Desktop handling and the live look over real wallpapers still have to be checked on screen.

## Checking by eye
`aroot --desk-render [dir]` (dev builds) writes PNGs without showing a window: every widget in full colour,
dimmed and halfway, at scale 2 and 1, other states (no dates, long titles, a six-week and a four-week month,
charging / low / full / no battery), light and dark, plus Settings > Widgets; every style full colour and dimmed
over four stand-in wallpapers (`desk-styles-<theme>-<light|dark|amber|white>`), Clear and Tinted close up, a widget
being dragged with the outline (`desk-drag-*`), the medium and large widgets in every style, dimmed and in other states
(`desk-medium-<theme>`, `desk-large-<theme>`), the extra large ones (`desk-xlarge-*`), clocks elsewhere, Weather and
Reminders in every state and size (`desk-clock-*`, `desk-weather-*`, `desk-reminders-*`), the options' window
(`desk-edit-*`), and the contrast table in `desk-render.txt`.
These simulate the glass over a flat colour. `aroot --desk-liquid [dir] [image...]` runs the real Liquid Glass
shader over still pictures (a light and a dark stand-in wallpaper with soft shapes, and each image given; default a
Windows wallpaper photo): every style, dimmed and a drag, light and dark (`desk-liquid-<theme>-<bg>-<what>.png`).
