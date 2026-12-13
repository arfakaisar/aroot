---
tags: [design, hig]
date: 2026-12-12
---
# HIG Widgets

What Apple writes down about widgets, what macOS does with them on the desktop (Sonoma and later), and how
Aroot's desktop widgets follow it. Small size, and medium for Calendar and Batteries. Scope: `src/ui/desk/` (windows, grid, drawing),
`src/app/desk_glue.rs` (settings, menu, saving), Settings > Widgets.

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
| Size | small 164 DIP square; medium 344 × 164 DIP (two cells and the gap between) for Calendar and Batteries; 16 DIP between widgets and to the edges of the area, radius 28 DIP (continuous), at each monitor's own scale |
| Area | primary monitor: under the menu bar, above the Dock's place; other monitors: the whole screen |
| Grid | cells of 180 DIP, counted from the **top right** (column 0 = right edge, row 0 = top), like macOS fills the desktop. A medium widget's cell is its right-hand one and it covers the next column too; it is moved in from the left edge so both fit; a widget whose place is taken (or covered) takes the first free place that fits it, down the right-hand column, then the next |
| Default | Clock, Calendar, Batteries in the right-hand column of the primary monitor; Month is off |
| Style | Settings > Widgets "Widget style" (`widget_style`): **Default** = regular glass + a plate of white 0.62 (Dark mode: 0.11 grey 0.62), full colour · **Dark** = the dark plate and the dark palette's colours, in Light mode too · **Clear** = clear glass (the Dock's), a veil in a deep shade of the wallpaper's hue only as strong as white content needs (none over a dark wallpaper, at most 0.6), white content with a soft shadow · **Tinted** = clear glass + a plate in the wallpaper's colour (alpha 0.85), content in a light tint of it |
| Wallpaper colour | the average of 8 × 8 points of the wallpaper under the widget's cell, mapped by the fit mode (fill / fit / stretch / centre / tile; span as fill per monitor). The wallpaper is decoded once, at most 256 px, on a short-lived thread when its file, fit mode or the desktop colour changes (`WM_SETTINGCHANGE` and the appearance events the menu bar's tone already follows); a widget samples it again only when its cell changes. Not while hidden (game mode) |
| Tinted plate | the wallpaper's hue, chroma × 2.2 (at most 0.85), lightness chosen so its relative luminance is the wallpaper's × 0.55, at most **0.14** (white content ≥ 4.5:1, also dimmed); solved against the clear glass under it |
| Margins | 16 DIP (Calendar, Month), 11 DIP (Clock face, Batteries rings) |
| Type | Segoe UI Variable: caps 11 bold, date 34 regular, event title 12 semibold, secondary 11, clock numerals 14 semibold, month days 11 medium; nothing under 10 |
| Full colour | the desktop is the front window (`Progman` / `WorkerW`) |
| Dimmed | an app is in front: the wallpaper-tinted plate (as Tinted) with white content, everything × 0.88 (Clear stays see-through, white × 0.88); a **150 ms** fade (none with Reduce Motion). The glass switches to clear when a fade arrives at the dimmed look and back when one leaves it, under the strong plate |
| Legibility | primary text against what is behind it (plate over the simulated glass over the wallpaper's colour), stand-in wallpapers light / dark / amber / white: Default 11–15:1, Dark 11–14:1, Clear ≥ 5.4:1, Tinted ≥ 4.8:1, dimmed ≥ 4.6:1 (`--desk-render` writes the table; a unit test holds ≥ 4.5:1 on eight wallpapers, white and black included) |
| Transparency off | Default and Clear: no plate, full colour on the opaque surface; Dark and Tinted / dimmed: their plate, solid |
| Contrast theme | opaque surface, one colour always |
| Click | Calendar and Month open the Calendar panel, Batteries the Battery panel, Clock opens Windows Clock |
| Right-click | header (name) · the sizes it comes in, the current one ticked (Clock, Month: Small ✓ disabled; Calendar, Batteries: Small / Medium) · Remove Widget · Edit Widgets… (Settings > Widgets). A new size keeps the cell if it fits, else the first free place |
| Medium look | Calendar "Up Next": weekday, date and month on the left (128 DIP), the next three dates on the right · Batteries: the four rings in a row (62 DIP), this PC's level under its ring |
| Drag | after 4 DIP of movement the widget turns see-through (its glass window at opacity 0.75, its plate × 0.75, content as is) and goes above the other widgets; an empty rounded outline (radius 28 DIP continuous, white 1.5 DIP at 0.6 inside the cell's edge, black 1 DIP at 0.22 just outside it, so it shows on light wallpapers too) marks the cell it would land in, in a click-through layered window of its own right under the widget, drawn again only when that cell changes. On release it is solid at once, the outline goes, and it settles (200 ms ease-out, cubic, no overshoot) into the nearest cell of the monitor under its middle; a widget already there takes the cell this one left; saved to `config.ini` |

### When a widget is drawn
| Widget | Data | Drawn again when |
|---|---|---|
| Clock | local time | the bar's minute timer (aligned to the minute); hour or minute changed |
| Calendar | date + the Calendar panel's upcoming dates | minute timer, only if the date or the list changed |
| Month | date | minute timer, only if the date changed |
| Batteries | `GetSystemPowerStatus` | a power notification (level, adapter) changed it |
| all | | theme / accent / contrast change, scale change, the fade's frames, the style, a new wallpaper colour under it (Clear, Tinted, dimmed) |

No timer of its own except the frames of a fade or a slide (and, while dragging, nothing but the window move and,
on a new target cell, one outline draw). On a drop onto a taken place, the widget there takes the place the dropped one
left if it fits there (same size), else the first free place. A widget that lies completely under the front
window is not drawn; it catches up at the next foreground change, minute tick or end of a window move. Hidden
(no drawing, nothing read) in game mode and while the interface is hidden.

---

## Decided adaptations
| Topic | Decision | Why |
|---|---|---|
| Where the windows live | Our own top-level windows at the bottom of the window order, not children of the desktop | Putting a window into Explorer's desktop is injection into another process's window tree (safety) |
| Show Desktop (Win+D) | While the desktop window is raised over the windows, the widgets sit at the bottom of the topmost band; back to the bottom when an app comes to the front | Windows raises the desktop over everything that is not topmost |
| Desktop icons | Do not move out of the way; the default column is at the right edge, icons start at the left | Moving icons means driving Explorer's list view from outside |
| "Edit Widgets…" | Opens Settings > Widgets (a switch per widget); the desktop's own right-click menu has no entry | No gallery yet; Explorer's context menu can only be extended by a shell extension loaded into Explorer |
| Placement | A cell grid per monitor from the top right, not free placement; while dragging, an empty rounded outline marks the target cell and the widget turns see-through (Arfa, 2026-12-13) | Same visible result (aligned, even gaps), survives scale and resolution changes; the outline is macOS 27's |
| Sizes | Small; Medium (2:1) for Calendar and Batteries, chosen in the widget's menu (ticked) (Arfa, 2026-12-13) | Large and the other widgets later |
| Glass | DWM's blur under the plate, never the live refraction | Under other windows the capture would show those windows and work on every change above the widget |
| Dimmed look | Widget style Default / Dark / Clear / Tinted (Settings > Widgets); Clear and Tinted take the wallpaper's colour like macOS 27; full colour → dimmed in ≈150 ms (Arfa, 2026-12-13) | macOS 27 "Icon & widget style"; measured ≤67 ms switch on macOS 27 recordings |
| Clock | No second hand; redrawn once a minute | 0% CPU idle: no per-second work |
| Batteries | This PC only; three empty rings | No event-driven source for Bluetooth levels in Aroot yet |
| Low Power ring | Green / red only, no yellow | No palette token for it; Windows battery saver is shown in the Battery panel |
| Calendar | "Upcoming dates" of Aroot's Calendar panel, not a calendar account | The data source Aroot has |
| Month | Monday first | As the Calendar panel |
| Font | Segoe UI Variable | No SF on Windows ([[HIG Visual System]]) |
| Clicks | The body takes clicks without becoming the active window; a click on the soft shadow around it does nothing | The front app keeps the focus (`WS_EX_NOACTIVATE`); the shadow is part of the layered window |

## Gaps (not done)
- Large / extra large sizes, medium Clock and Month, a widget gallery, per-widget options (clock city, calendar selection).
- Bluetooth device batteries, Weather, Reminders, Now Playing (no event-driven data source yet).
- Settings for the dimming (Automatically / Always / Never).
- Rim refraction under a dragged widget (macOS 27 bends the widgets under its edge): needs the live glass.
- Show Desktop handling and the live look over real wallpapers still have to be checked on screen.

## Checking by eye
`aroot --desk-render [dir]` (dev builds) writes PNGs without showing a window: every widget in full colour,
dimmed and halfway, at scale 2 and 1, other states (no dates, long titles, a six-week and a four-week month,
charging / low / full / no battery), light and dark, plus Settings > Widgets; every style full colour and dimmed
over four stand-in wallpapers (`desk-styles-<theme>-<light|dark|amber|white>`), Clear and Tinted close up, a widget
being dragged with the outline (`desk-drag-*`), the medium widgets in every style (`desk-medium-<theme>`), and the
contrast table in `desk-render.txt`.
