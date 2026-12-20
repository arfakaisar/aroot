---
tags: [design, audit]
date: 2026-12-13
---
# macOS 27 gap analysis (2026-12-13)

Arfa: "the look still doesn't look like macOS 27 at all". Compared a screenshot of his main display (AOC 1920×1080,
Windows Terminal in front) and Aroot's off-screen renders with macOS 27 reference footage. What the eye sees first
decides the order: the Dock icons, the windows of other apps, the type and the empty desktop, not the details already
built (label tail, Dock timing, Spotlight capsule).

## What the screen shows today
| Surface | Today | macOS 27 |
|---|---|---|
| Dock icons | Windows' own icons as they are (folder, Opera, terminal, gear): mixed shapes and sizes | Every icon the same rounded-square (squircle) with Liquid Glass light; icons that don't fit are placed on a neutral squircle; style Default / Dark / Clear / Tinted |
| Dock glass | 48 DIP icons, glass barely visible on a dark wallpaper, `glass_tint=0.26` | Larger, more opaque glass ("more contrast"), clear edge highlight |
| Other apps' windows | Windows caption buttons on the right, Windows title bars and tab bars, 8 px corners | Traffic lights on the left, uniform larger corners, toolbars in glass |
| Type | Segoe UI Variable | SF Pro (not licensed for Windows) |
| Menu bar | Text items fine; a grid glyph as the main menu; tray icons as Windows draws them | Logo menu, SF Symbols-like status icons in one weight |
| Desktop | No icons (Explorer's hidden by `HideIcons=1`; Aroot's own desktop runs in shell mode only) and **no widgets on the main display**: the three widgets are placed on display 1 (the laptop panel, 1280×800 at its scale), not on the AOC | Icons on the desktop, widgets on the main display |
| Wallpaper | Arfa's own pixel art | The look is built around its wallpaper; Apple's can't be shipped |

Already built (wave 1, still valid): Spotlight dark capsule + results panel + inline top hit + app grid, Dock label
tail, Dock show ≈200 ms without overshoot, widget styles (default / dark / clear / tinted) with drag outline, the
Liquid Glass preview card in Appearance, tray « » in the bar, Mission Control, System Settings with sidebar.

Not built from the references: Spotlight → status pill morph (only useful with long-running actions); built in wave 8, see "Spotlight vs references" below.

## Proposed order (biggest visual change first)
1. **Uniform squircle Dock icons + Icon style** (M). Bake every Dock / Spotlight / switcher / Launchpad icon onto a
   macOS-shaped squircle tile with a light edge and soft shadow; full-bleed icons are clipped to the squircle, others
   sit at ≈ 80 % on a neutral tile; Default / Dark / Clear / Tinted follow `widget_style`. Our own drawing only.
2. **Widgets and desktop icons on the main display** (S–M). Widgets placed on a display that isn't the main one
   follow the main display (or "all displays"); Aroot's desktop layer (`src/ui/desktop/`) runs in companion mode too,
   as One Aroot planned.
3. **Dock presence** (S). Default icon size 52–56 DIP, glass a little more opaque on dark wallpapers (min contrast),
   a clearer specular edge; compare side by side first.
4. **Window chrome** (M, needs a decision). Turn on ADR-021 window style by default (DWM: rounded corners, border and
   caption colour, dark title bars) — no injection. Traffic lights on other apps' windows would need our own small
   overlay window tracking the foreground window's caption (location events we already get): possible without
   injection but fragile (hit-testing, DPI, maximised windows, games must never get it). Arfa decides; ADR first.
5. **Type** (S–M, needs a decision). Bundle an open font close to SF Pro (Inter, SIL OFL) for Aroot's own surfaces,
   or keep Segoe UI Variable.
6. **Status icons in one style** (M). Draw Wi-Fi / battery / volume / Bluetooth / Focus as our own symbols (already
   partly), and monochrome templates for tray icons that have none.
7. **An original wallpaper set in the macOS 27 spirit** (S). Our own images (not Apple's), light and dark variants,
   offered in Settings › Wallpaper.
8. **Spotlight status pill** (L), later.

Safety: items 1–3, 5–7 are our own windows and drawing. Item 4's overlay needs an ADR (never over games, hidden in
game mode, no handles to other processes beyond the window events already used).

## Built the same day (wave 5)
Arfa picked items 1–5 (item 4 as the overlay, ADR-024); no wallpaper set.
- Squircle icon tiles in Dock, Spotlight and the switcher (`src/ui/apptile.rs`, `icon_style`), Dock 54 DIP, firmer
  glass with a minimum fill on dark wallpapers. Jumbo (256 px) icon sources still to do.
- Widgets follow the main display (`widgets_display`), Aroot's desktop icons run in companion mode.
- Inter (OFL, embedded) for Aroot's own text (`font`), one weight for status symbols, monochrome tray icons.
- Traffic lights overlay on the front window (ADR-024), only for windows with a native title bar: apps that draw
  their own (Terminal, browsers, WinUI apps) answer `HTCAPTION` for their whole top strip, so a structural check
  (client area reaching into the caption) skips them. Live: none on Windows Terminal.

## Spotlight vs references (wave 8)
Every Spotlight measurement in the four reference notes (Golden Gate tour, First Look, Ten Best Features, the
mock-UI explainer), checked against the code. Files: `src/ui/spotlight/` (`mod.rs` constants, `view.rs` drawing,
`window.rs` motion).

| Reference (measured) | Before | Now |
|---|---|---|
| Dark capsule field, dark in Light mode, white text, 521×86 pt, 22 pt text, top at 30 % | done: `FIELD_W`/`FIELD_H` 480×80 (0.92 scale), `TOP_SHARE` 0.30, `field_palette`, `dark_material` | done |
| Results in a separate panel 14 pt below, radius ≈ 20 pt | done: `GAP` 14, `PANEL_R` 20 | done |
| Empty field lists the four categories with shortcuts | done: `CATEGORIES` (Ctrl+1…4, Windows key names) | done |
| Inline top hit " — Title" + its icon at the right end; "?" → " — Ask …", icon gone | done: `inline_hint` | done |
| Applications grid (7 per row) | done: grid; category chips missing | grid done; chips not built (Windows has no app categories to draw them from) |
| Open: 0.97 → 1.0 in ≈ 67–100 ms | done: `FADE_IN` 0.09 s, scale 0.97 | done |
| Launch: field and card grow ≈ 3 % over 133 ms, then gone | differed: fade + shrink 2 % in 100 ms | done: `Fade::Launch`, +3 % over `LAUNCH_OUT` 0.133 s while it fades (Esc keeps the 100 ms shrink) |
| Field → compact status pill, ≈ 200 ms critically damped, 0.27× field width, 0.66× its height, top edge kept | missing: the card opened as a pill *under* the field | done: the pill takes the field's place (`card_rect`), spring `COLLAPSE_W` 28, `PILL_W` 0.27, `PILL_H` 0.66, the field's blur host follows it |
| Field text blurs out (≈ 67 ms), a dot, an 8-dot spinner from ≈ 167 ms, the words blur in at 200–400 ms | missing: an accent dot, status in grey | done: `PILL_TEXT_OUT`, `PILL_SPIN_AT`, `PILL_WORDS_AT`, `draw_spinner`, white words; "Working" until the first status |
| Longer status: old words blur out ≈ 100 ms, pill widens ≈ 170 ms ease-out, new words blur in | partly: blur swap, but the width on a spring | done: `WIDEN` 0.17 s ease-out; the words come in as one line, not word by word |
| Pill → answer card ≈ 330 ms, critically damped, width leads height, top and centre fixed | done (springs 28 / 18), but below the field | done, now growing down from the pill in the field's place; radius stays the pill's |
| Status pill for other long-running actions | missing | done: `spotlight::status(text)` / `status_done()` (any thread; the pill grows back into the field). A file search still running after 0.25 s shows the spinner at the field's right end. `>` commands run in their own terminal window, so Spotlight closes and there is nothing to wait for |
| Spinner only motion while waiting | n/a | the frame timer drops to one tick per spinner step (`SPIN_STEP_MS` 83) and stops when Spotlight closes |
| Capsule → orb (voice) | none | not built: no voice input; the pill is the waiting state |
| Results card pops in within one frame (mock) | panel grows on a spring | kept: the Design Guidelines' Spotlight row (results grow on a spring) |
| Filter panel blur-in ≈ 67 ms (First Look) | panel spring + row fade 0.14 s | kept (same row) |

Reduce Motion: the collapse, widen and growth snap, no text blur, no open/launch scale. Renders:
`--spotlight-render` writes `spotlight-status-pill-*`, `spotlight-answer-pill-*`, `spotlight-answer-card-*` and the
collapse at 0–300 ms (`spotlight-morph-<ms>ms-*`).
### When the results panel shows (wave 9, frame by frame)
Golden Gate tour (TikTok, real macOS 27, camera, 30 fps, every 100 ms + key frames) and Brian Solid's video
(youtu.be/gfifdPmlOPY, screen footage, every frame at 5:08.75–5:09.32):

| t (s) | Source | What is under the field |
|---|---|---|
| 30.10–30.40 | Golden Gate | Spotlight just opened, "Search or Ask": **nothing** (no category plate yet) |
| 30.50 | Golden Gate | "k" typed: inline hit "keychain Access — Open" + icon in the field; **nothing below** |
| 30.60–32.50 | Golden Gate | typing "ken", "kena", "kenapa bintang bisa bersinar" (matches: Keychain Access, Kenken, a Notes note): the inline hit changes per key; **still nothing below** for 2 s of typing |
| 32.60 | Golden Gate | "?" typed: hint "— Ask Siri", the icon goes; nothing below |
| 32.70 | Golden Gate | Return: a faint blurred ghost under the field as it starts to collapse (the morph's blur, ≈100 ms) |
| 32.80–34.30 | Golden Gate | the pill only ("Working" → "Looking into it"), nothing below |
| 34.40–34.90 | Golden Gate | the pill grows down into the answer card (≈200–300 ms); text fades in line by line; close × top left, expand top right, a scroll bar, and a reply field ("Ask…") at its bottom |
| 5:09.25 | gfifdPmlOPY | (edit cut) Spotlight open, empty, pointer on the field: nothing below |
| 5:09.32 | gfifdPmlOPY | the category plate blurs/fades in (≈67 ms); First Look saw the same plate ≈830 ms after opening |
| (mock) | Mac Dev Explainer | results card pops in within one frame at the 3rd typed letter (not real macOS) |

Reading: macOS 27 never shows filler under the field. While typing, the field's inline hit is the main answer;
in the real footage no list plate appears at all during 2 s of typing with matches, and the question goes straight
from the field into the pill. The empty field's category plate comes late (≈0.1–0.8 s, it fades in ≈67 ms).

Aroot now (wave 9):
- No filler rows: "Search the web" and "Search in File Explorer" are gone from `system::search`, and so is the
  "Ask …" row. A query without a real match has no panel (it shrinks away on the existing spring).
- Real matches still show in the panel (Aroot has no other way to reach the second result; the mock does the same).
  Kept: the panel grows on the spring, rows fade in.
- Return asks the asker when nothing matched or the text is a question (ends with "?", or starts with a question
  word and has 3+ words: "kenapa bin" with a match still opens the match, as in the video). The hint " — Ask …"
  shows exactly when Return would ask; Tab accepts it, Shift+Return always asks, ↓ reaches the results and ↑ from
  the first goes back. No asker: Return with nothing to open shakes the field (`SHAKE` 0.36 s, 9 DIP, 3 cycles;
  Reduce Motion: nothing), never a browser.
- Answer card: scrolls with the wheel, Ctrl+C copies the answer, Esc grows it back into the field.
- Wave 11 (2026-12-14): the card is portrait, 0.72× the field (`card_target`); × top left closes Spotlight, the
  expand arrows top right give a full-width card; a scroll bar shows when the answer is longer than the card; the
  lines are born one every 35 ms and blur in over 120 ms. A reply capsule at the bottom ("Ask …") holds the EDIT:
  Return there asks a new question from the card (the asker still answers one question at a time; the card grows
  from where it is). The status words blur in one word at a time (150 ms apart).
- Wave 11: the late category plate: an empty field opens bare; the plate fades in (67 ms) 600 ms later unless
  typing started first.

## Other surfaces vs references (2026-12-13)
Every measured behaviour or proposal in the four reference notes (Golden Gate Tour, First Look, Ten Best Features,
Mac Dev Explainer mock) for the surfaces other than Spotlight and window title bars, checked against the code.
**Done** = already matched before this pass; **Now** = built or corrected in this pass; **Kept** = left on
purpose (reason given).

| Surface | Reference | Aroot (file:line) | State |
|---|---|---|---|
| Dock show | 170–200 ms ease-out, no overshoot | `SHOW_SECS` 0.20, cubic ease-out (`src/ui/dock.rs:328`) | Done |
| Dock label | glass capsule + tail; 0.33–0.40× icon tall, tail ≈ 0.07×, tip 0.15–0.19× above | `set_label_geo` 0.40 / 0.07 / 0.19 (`dock.rs:1760`) | Done |
| Dock label timing | instant, jumps to the neighbour in one frame | no fade | Done |
| Launch bounce | mock: 2 fixed hops, 333 ms | bounces until the app is ready (`BOUNCE_PERIOD` 0.62 s, `dock.rs:34`) | Kept: HIG Motion #27/#40, the mock contradicts macOS |
| Running dot | mock ≈ 3.3 pt | 3.8 DIP (`dock.rs:1706`) | Kept: the mock is not macOS; within a pixel |
| Separator | 1–3 px line before Trash | `sep_w` 0.28× slot, hairline (`dock.rs:571`) | Done |
| Magnification | off in the footage | 1.75 default | Kept: Arfa's choice |
| Battery glyph | 23–24 × 12 pt, solid body, bolt knocked out | 23.5 × 12 DIP, bolt cut out (`src/ui/bar.rs:1082`) | Done |
| Bar highlight | neutral pill that greys and desaturates (luma −14 %) | grey 0.40 @ 0.30 on light bars, white 0.24 on dark (`bar.rs:751`) | Done |
| Tray overflow | « / » in the bar, collapse into the chevron ≈ 250 ms, fade in the 2nd half | in-bar fold on a critically damped 0.28 s spring (`bar.rs:374`, chevrons `:1153`) | Done |
| Battery menu width | ≈ 319 pt | was 292 DIP → **318** (`src/ui/panel/battery.rs:9`) | Now |
| Battery menu text | "Fully Charged", Low Power toggle, "Using Significant Energy" | "Fully Charged" (`battery.rs:24`); Power Mode 3-way segment (`:50`) | Kept: Windows has three power modes; the energy list needs per-process handles (optional in the note, rule 3) |
| Battery menu radius | ≈ 17.4 pt | `PANEL_RADIUS` 18 | Done |
| CC / glass that grows | 330 ms critically damped, width leads | 0.22 s ease-out (`panel/mod.rs:219`) | Kept: the 330 ms is Siri's card, not Control Center; inside the HIG band |
| Banner entry | spring from the right ≈ 400 ms, ≈ 13 % overshoot, one ≈ 1.3 % rebound | was period 0.45 s / bounce 0.12 (≈ 0.3 % overshoot) → **0.30 s / 0.45** (ζ 0.55: ≈ 12 %, rebound 1.4 %, settled ≈ 400 ms) (`src/ui/notify/banner.rs:40-41`); Reduce Motion still a fade | Now |
| Banner stack | 6.5 pt apart | was 8 → **6.5 DIP** (`src/ui/notify/mod.rs:461`) | Now |
| Banner size | mock 388 × 68 pt, radius 18 | 344 wide, radius 22 (`banner.rs:20-21`) | Kept: the mock is a portrait motion-graphics card; 344 matches macOS banners and the Notification Center |
| Notification Center | header, stacked glass cards, grouped, a × at the card's top-left on hover | header + Clear All, groups with clear; **per-card × on hover** (`src/ui/panel/notifications.rs:150`, `Request::Dismiss`) | Now |
| Widget dim switch | ≤ 67 ms, wallpaper-tinted plate | 150 ms (`src/ui/desk/mod.rs:73`), Tinted / dimmed from the wallpaper | Kept: HIG Widgets › Decided adaptations "Dimmed look" (Arfa) |
| Widget drag | see-through plate, thin white slot outline | `DRAG_OPACITY` 0.75, 1.5 DIP outline (`desk/mod.rs:77-80`) | Done |
| Widget drag refraction | rim band (8–10 % of the width) bends what is under it | was DWM glass only → **live glass while dragged** (`GlassHost::set_live`, `src/ui/backdrop.rs:624`; `desk/mod.rs:1016`) | Now (ADR-012 amendment, HIG Widgets "Glass" row) |
| Widget sizes | Batteries medium | Medium for Calendar and Batteries | Done |
| Widget styles | Default / Dark / Clear / Tinted | `widget_style`, `icon_style` (`src/config.rs:303,330`) | Done |
| Mission Control | ≈ 170–200 ms ease-out, no bounce | enter 0.20 / exit 0.17 (`src/ui/mission/mod.rs:62-63`) | Done |
| Spaces switch / Spaces bar | 150–200 ms slide, bar of desktops | strip of desktops, Windows' own slide (`src/ui/mission/strip.rs`, `switch.rs`) | Built 2026-12-20 (ADR-035), not yet tried live |
| Liquid Glass pane | live preview card above the Clear ↔ Tinted slider | preview card (`src/ui/settings/mod.rs:68`) | Done |
| Alerts / About | icon, bold title, buttons bottom right | dialog cards (`src/ui/dialog/`) | Done |
| Appearance pictures | Light / Dark / Auto thumbnails, accent ring, bold name | `Ctl::Pictures` (`src/ui/settings/mod.rs` `draw_picture`) | Now (wave 11) |
| Highlight colour | popup "Automatic" + colours | `highlight` config, `appearance::highlight` for every text selection | Now (wave 11) |
| Icon & widget style | four picture tiles with names | Icon style row as pictures (Default / Dark / Clear / Tinted) | Now (wave 11) |
| Settings toolbar | ‹ › in one glass capsule | back + forward capsule (`paint_toolbar`, `go_forward`) | Now (wave 11) |
| Focus in the menu bar | the active Focus's symbol left of the status items | `Seg::Focus` moon while Windows Focus is on (event, no polling); click opens Control Center on Focus (`src/ui/bar.rs`) | Now (wave 11) |
| Focus confirmation | Siri's dark Focus card + a light "Work" capsule under the bar | none | Kept: a Siri answer; Windows Focus has no named modes |
| Software Update | OS row with size and "Upgrade Now" | link row to Windows Update | Kept: Windows Update owns updates |
| Settings sidebar | macOS 27: flush to the window, part of it ("floating sidebars are gone", First Look 0:17) | was a floating rounded panel with shadow and rim (Tahoe) → **flush, the window's own surface, hairline divider** (`paint_sidebar`, `src/ui/settings/mod.rs`) | Now (wave 12) |
| Now Playing transport | filled SF symbols (`backward.fill`, `play.fill`, `pause.fill`, `forward.fill`) | were the icon font's outlined glyphs → **filled vector symbols** (`transport`, `src/ui/panel/draw.rs`) | Now (wave 12) |
| CC sliders | thick capsule, fill from the left, symbol inside, no knob | knobless 24 DIP capsule (`widgets/slider.rs`) | Now (wave 12) |
| CC modules | glass platters on the panel glass | `platter` (`src/ui/panel/draw.rs`) | Now (wave 12, Decided adaptation) |
| CC small tiles | larger circle toggle, two-line label | 32 DIP circle, status line dropped (`cc.rs`) | Now (wave 12) |
| Dock plate | plate 1.55× tile, pad ≈0.28 tile, corner concentric, bright top/bottom edge | macOS 27 paddings, `DOCK_PLATE` 0.32, `plate_light` (`dock.rs`) | Now (wave 12) |
| Dock Trash | no tile | Trash/folders keep their own shape | Now (wave 12) |
| Settings window (light) | cards barely differ from a near-white window; header on the window | near-white window, faint cards, header off-card, title in toolbar after scroll | Now (wave 12) |
| Switch / pop-up / segmented | macOS 26 pill knob turning to glass, capsule hover, capsule segments | `widgets/switch.rs`, `segmented.rs`, settings pop-up hover | Now (wave 12) |
| Menu shortcuts | ⌃ ⇧ ⌥ symbols in a column | Windows names (`Ctrl+Shift+N`) | Kept: binding Decided adaptation, Arfa to decide |

Renders: `--notify-render` (`banner-stack-*`, `nc-hover-*`), `--cc-render` (`battery-0|1-*`); the banner curve
was checked against the measured points with the spring's own equation (overshoot, rebound and settle match within a
frame). The dragged widget's refraction needs the live capture, so it can only be checked on screen (Testing
Checklist). Side-by-sides in the local research folder.
