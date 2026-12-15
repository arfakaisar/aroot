---
tags: [design, hig]
---
# HIG Visual System

This note applies Apple's HIG (crawl from Dec 2026) to Aroot's look: materials, color, dark mode, typography, symbols and icons, app icons, images, layout and branding. Each rule is written for Windows.
**Precedence:** [[Game and Anti-cheat Safety]] comes before every HIG rule. No rule here may add GPU rendering in our process, injection, hooks or idle work. Related notes: [[Rendering and Glass]], [[ADR-001 Composition blur]], [[ADR-003 Software Direct2D]].

> [!info] Units
> 1 macOS pt maps to 1 Windows DIP (`× s` in code). Segoe UI Variable and SF Pro have nearly the same cap height (about 0.70 em), so point sizes carry over 1:1.
> Values marked ≈ are measured from macOS or come from memory. They are not in the HIG text. The crawl lost the HIG color swatch images, so the system RGB values below are the June 2025 table as remembered. Check them against Apple Design Resources before freezing them.

## (a) Rules that apply

### Materials (Liquid Glass)
1. **Two layers.** Glass is only for the control layer: menu bar, dock, menus, panels and dock labels. Content inside a panel uses a lighter "standard material" (`draw_card`), never glass on glass. *(materials)*
2. **Use glass sparingly.** Draw the full glass effect (sheen, lens edge, specular rim) only on top-level surfaces. Cards, rows and segment thumbs stay flat fills. *(materials)* Exception: Control Center modules and Notification Center cards are glass platters (Design Guidelines › Decided adaptations, wave 12).
3. **Regular glass for text-heavy surfaces.** Menus, Wi‑Fi/Battery/Calendar panels, Control Center, Spotlight, widgets and dialogs use the *regular* variant: blur plus a luminosity tint opaque enough for text. Use the clear variant only for the dock, which floats over rich wallpaper and holds icons rather than text. *(materials, color › Liquid Glass color)*
   **`glass_tint` (Clear ↔ Tinted) drives every glass** (macOS 27, [[Design Guidelines]] row "Glass on text surfaces"), with a floor for text. DWM fill over the regular face (`backdrop::surface_fill`): Clear 0 → **0.35**, default 0.25 → Apple's **0.40**, Tinted 1 → **0.60**, linear in between; bigger surfaces +0.06. 0.35 is the lowest fill at which primary labels keep ≥ 4.5:1 over black, white, grey and fully saturated backdrops in both themes (worst: dark glass over pure green **4.60:1**; light glass over black 7.8:1; test `backdrop::tests::clear_end_keeps_text_contrast`). The software tint of the no-effect fallback (`menu_glass`) moves by the same amount (dark 0.65–0.90, light 0.69–0.94). Dock 0.55·t, glass bar 0.30 + 0.30·t as before. Secondary labels reach 4.5:1 over typical backdrops, not over pure saturated colours (worst at Clear: dark over green 2.8:1, unchanged order of magnitude from the default 3.1:1). Settings > Appearance shows a live preview card drawn with the same recipe (`ui/glasscard.rs`).
4. **Clear glass over bright content.** If clear glass carries foreground content over a bright backdrop, add a black dimming layer at 35%. If the backdrop is already dark, add none. *(materials)*
5. **Bigger surfaces are more opaque.** Large surfaces such as Control Center get a slightly thicker tint than small ones such as menus and labels. *(color › Liquid Glass color)*
6. **Approximating vibrancy in Direct2D.** Our process cannot read the blurred pixels, because DWM owns them. So draw labels and fills as alpha-blended black or white (as macOS `labelColor` does), never as opaque grays. The blur then shows through, which reads as vibrancy. *(materials › vibrant colors, dark-mode › text)*
7. **Glass has no color of its own.** Use a neutral tint. Apply color to glass only for a primary action or a status. When you do, color the background, not the glyph. *(color › Liquid Glass color)*
8. **Small glass flips light or dark with what is behind it.** The menu bar's text switches between black and white based on the wallpaper under it. Base that switch on contrast (rule 24), not on looks. *(color › Liquid Glass color)*

### Color
9. **Semantic tokens only.** Every color comes from `Palette`, with light and dark variants. No inline `col(...)` for meaning-bearing colors such as orange, red or green. *(color, dark-mode)*
10. **Label hierarchy (macOS values).**
    - Light: label black 0.85, secondary black 0.50, tertiary black 0.26, quaternary black 0.10.
    - Dark: label white 0.85, secondary white 0.55, tertiary white 0.25, quaternary white 0.10.
    - Use secondary for subtitles and key equivalents. Use tertiary for disabled items (`disabledControlTextColor`). *(color › macOS, dark-mode › text)*
11. **Separators:** macOS `separatorColor` is about black 0.10 / white 0.10, drawn 1 px. Never use separator color for text. *(color)*
12. **Accent:** macOS uses the user's accent (`controlAccentColor`) for menu highlights, switches that are on, selection and "today". On Windows, follow the user's accent: `UISettings.GetColorValue(Accent)` or `HKCU\Software\Microsoft\Windows\DWM\AccentColor`, refreshed on `WM_SETTINGCHANGE "ImmersiveColorSet"`. The fallback is systemBlue: 2025 values (0,136,255) light / (0,145,255) dark; pre-2025 values (0,122,255) / (10,132,255). *(color › App accent colors)*
13. **Selected text is white on the accent** (`selectedMenuItemTextColor`). *(color › macOS)*
14. **System colors (2025), light / dark:**

    | Color | Light | Dark |
    |---|---|---|
    | Red | (255,56,60) | (255,66,69) |
    | Orange | (255,141,40) | (255,146,48) |
    | Yellow | (255,204,0) | (255,214,0) |
    | Green | (52,199,89) | (48,209,88) |
    | Blue | (0,136,255) | (0,145,255) |
    | Gray | (142,142,147) | (142,142,147) |

    Increased-contrast variants: Red (233,21,45) / (255,97,101); Orange (197,83,0) / (255,160,86); Green (0,137,50) / (74,217,104); Blue (30,110,244) / (92,184,255).
    On the menu bar, choose the variant from `light_text`, not from the system theme. *(color › Specifications)*
15. **One meaning per color.** Accent means selected or on. Orange means needs attention. Red means low or critical. Green means charging. Never reuse a color for an unrelated meaning. *(color)*
16. **Never color alone.** Every color-coded state also needs a shape or text. For example, charging needs a bolt glyph, and "urgent" needs a filled dot versus a ring. *(color › Inclusive color)*

### Dark Mode, Increase Contrast, Reduce Transparency
17. **Follow the system appearance.** Default to `Theme::Auto` and don't surface an app-level theme switch. Keep the `theme=` config key only for testing. *(dark-mode)*
18. **Contrast minimums** (HIG Accessibility, WCAG AA):
    - Text up to 17 pt needs 4.5:1. Text at 18 pt or larger needs 3:1. Bold text needs 3:1.
    - Non-text UI such as glyphs, switch tracks and focus marks needs 3:1 (WCAG 1.4.11).
    - Aim for 7:1 for custom colors on small text.
    - Disabled items are exempt.

    Check both appearances, measured against the *worst-case glass composite*, not against the tint alone. *(dark-mode, accessibility)*
19. **Increase Contrast maps to Windows Contrast Themes.** When `SPI_GETHIGHCONTRAST` has `HCF_HIGHCONTRASTON`:
    - Make every surface opaque. Use `GetSysColor(COLOR_WINDOW / COLOR_WINDOWTEXT / COLOR_HIGHLIGHT / COLOR_HIGHLIGHTTEXT / COLOR_GRAYTEXT / COLOR_BTNFACE)`.
    - Draw a 1 DIP `COLOR_WINDOWTEXT` border on every glass shape.
    - Turn off sheen, rim, shadow and the menu-bar text shadow.

    Windows has no plain "Increase Contrast" setting. Offer `contrast=more` in config, which gives a 1 px border at label 0.35, glass alpha +0.2 and text2 → 0.70. *(color, dark-mode)*
20. **Reduce Transparency maps to Windows "Transparency effects" off or battery saver.** Use an *opaque* flat fill with alpha FF, not F5. In that mode skip the sheen, caustic and lens strokes, and keep a quaternary-label hairline edge. *(materials, dark-mode)*
21. **Neutral controls in a neutral state keep some transparency,** so the wallpaper tint shows through (macOS desktop tinting). Colored states, such as an on switch or a selection, are opaque. *(dark-mode › macOS)*

### Typography
22. **System font:** SF Pro maps to **Segoe UI Variable**. Pick the optical instance by size:
    - Small for sizes under 12.5 DIP
    - Text for 12.5–19.5 DIP
    - Display for 20 DIP and up

    Or set the `opsz` axis through `IDWriteTextFormat3`. Never bundle SF fonts. *(typography › system fonts)*
23. **macOS type ramp** (size/line-height, weight; emphasized weight in brackets). Use it for every text role and don't invent in-between sizes such as 11.5 or 10.5:
    - Title 1: 22/26 Regular [Bold]
    - Title 2: 17/22 Regular [Bold]
    - Title 3: 15/20 Regular [Semibold]
    - Headline: 13/16 Bold [Heavy → Segoe Bold]
    - Body: 13/16 Regular [Semibold]
    - Callout: 12/15 Regular [Semibold]
    - Subheadline: 11/14 Regular [Semibold]
    - Footnote: 10/13 Regular [Semibold]
    - Caption 1: 10/13 Regular [Medium]
    - Caption 2: 10/13 Medium [Semibold]

    *(typography › Specifications)*
24. **Sizes:** the default is 13 and the minimum is 10. Avoid Light, Thin and Ultralight weights. When text sits at 10–11 pt, raise the color contrast rather than shrinking further. *(typography)*
25. **Per-surface fonts:**
    - Menu bar: 13 Regular, with the app name in 13 Bold.
    - Menus: 13 Regular, with key equivalents in 13 Regular secondary, right-aligned.
    - Status-menu headers (Wi‑Fi, Battery): Headline 13 Bold.
    - Section headers ("Known Networks"): Subheadline 11 Semibold, secondary.
    - Control Center module titles: 13 Semibold. Subtitles: 11 Regular, secondary.
    - Calendar month: Title 3 15 Semibold.
    - Dock label: 13 Regular.

    *(typography, the-menu-bar, menus)*
26. **Tracking:** the SF tracking table (−0.08 pt at 13) is for SF only. Use Segoe's default spacing. *(typography › tracking)*
27. **Text rendering:** use grayscale antialiasing (required on per-pixel-alpha layered windows) and natural measuring mode. Snap baselines to whole pixels. *(images › Resolution)*

### Symbols, icons, layout
28. **SF Symbols maps to Segoe Fluent Icons,** or our own vector paths for menu-bar extras. Monochrome template style: one color, taken from the label token. *(sf-symbols, icons, the-menu-bar)*
29. **Consistent weight.** All interface glyphs in one place share stroke weight, detail and optical size. Match them to the adjacent text weight. For menu-bar outline glyphs at 13 pt Medium, use a stroke of about 1.4 DIP. *(icons)*
30. **Fluent grid sizes:** use 16 DIP glyphs in rows and in 32-DIP circular buttons, and 12 DIP for badges such as lock and check. Fluent hints at 16/20/24, so in-between sizes blur. *(icons, images)*
31. **Menu-bar extras:** the bar is **24 pt** high (HIG). Each glyph fits about 16–18 pt square with a maximum height of about 22. Glyphs are monochrome and flip with the bar's text tone. *(the-menu-bar)*
32. **Optical centering:** asymmetric glyphs (wifi, battery nub, search handle) are centered by eye, using padding offsets. *(icons)*
33. **Checkmarks** use a real check glyph (Fluent U+E73E at 12 DIP, or a vector path), never a font-fallback "✓". *(menus, icons)*
34. **App icons in the dock:**
    - Square full-bleed icons get a continuous-corner (superellipse) mask with radius about 22.4% of the visible body.
    - The visible body fills Apple's 824/1024 grid (an inset of about 9.8% per side).
    - Draw a thin top-lit rim and a soft drop shadow.
    - Never put a fake "white box" behind free-form Windows icons.

    *(app-icons)*
35. **Corner concentricity.** An inner rounded shape near a container corner uses radius = container radius − inset, with a minimum of about 4 DIP. All glass uses *continuous* corners where we can. *(toolbars, app-icons › Icon shape)*
36. **Spacing.** Margins and gaps are even, so related items group by proximity and separators split the groups. Order surfaces by importance: leading and top first. *(layout)*
37. **Assets:** use vector drawing, or bake bitmaps at the physical pixel size (`× s`). Never stretch a 1x bitmap. Keep everything in sRGB. *(images)*

### Branding
38. **Branding defers to content.** The logo appears only in the menu bar's leading slot, and the accent is the user's. Never use Apple trademarks, the Apple logo, SF Symbols artwork or the name "Liquid Glass" in the product UI or icon. Internal docs and code may say Liquid Glass. *(branding, sf-symbols › license)*

### Reference numbers (macOS, ≈ = measured)
- **Menu bar:** 24 pt (HIG). Title padding ≈10 pt per side. Open-menu highlight is a full capsule, inset ≈2–3 pt vertically.
- **Menus:**
  - Padding ≈5 pt top and bottom.
  - Rows ≈22 pt (≈24 pt in Tahoe with icons). Separator rows ≈10–11 pt.
  - Highlight inset ≈5–6 pt, filled with the accent, with white text.
  - Minimum width ≈200 pt. Corner radius ≈12–13 pt in Tahoe.
- **Status menus** (Wi‑Fi, Battery) use menu row grammar but, in macOS 27, a popover radius (≈17 pt measured, see Corner radii below). Control Center has a larger radius (≈24–26 pt), with modules at ≈14 pt radius.
- **Dock:** running dot ≈4 pt across. Separator is 1 pt and about 72% of the dock height (measured, wave 12).
- **Selection:** accent fill with white text. Apple's own blue with white text is only ≈3.5–4:1. Keep it for fidelity, and in High Contrast use `COLOR_HIGHLIGHT` / `COLOR_HIGHLIGHTTEXT`.

### Corner radii (2026-12-13)
Source of truth: `src/ui/radii.rs` (DIP at scale 1; 1 DIP ≈ 1 pt). Change a radius there, not at the call site.

**How the macOS 27 values were measured.** Reference frames in `vault/Research/Videos/img/macos27-*.jpg` (local).
Each corner was traced per row and column (edge = midpoint between backdrop and plate luminance) and fitted with a
circle tangent to both edges; the 45° inset gives a second estimate. Scale comes from a known size in the same frame.

| Surface (macOS 27) | Frame | Measured | Scale | Radius | Note |
|---|---|---|---|---|---|
| Battery status menu | `best10-1` (1280 px) | r = 25.2 px (fit rms 0.24, 45° inset gives 25.3) | 24 pt bar highlight = 36 px → 1.5 px/pt | **≈ 16.8 pt** | Ten Best note: ≈ 17.4 pt at 2.3 px/pt (another frame) |
| Small widgets (Clock, Batteries) | `tour-1` (1080 px, almost face-on) | r = 29–41 px over 4 corners (median ≈ 31) | widget 164 pt = 242–250 px → 1.5 px/pt | **≈ 20–22 pt** (r / side ≈ 0.13) | The Clock's rim glow reads high |
| Medium widget (Weather) | `tour-1` | r = 30–34 px | same 1.5 px/pt | **≈ 20–22 pt** | Same radius as small: does not scale with size |
| App window (System Settings) | `tour-1` | r = 18.5–19.8 px | traffic-light pitch 31 px = 20 pt → 1.55 px/pt; widget scale 1.5 | **≈ 12.5–13 pt** | First Look note: ≈ 15 pt (22–27 px at 1.58 px/pt) |
| Spotlight result plate | `tour-3` (320 px tiles) | r ≈ 10–13 px, blurred | field 521×86 pt = 187×33 px → 0.36 px/pt | **≈ 28–34 pt** (upper bound, blur widens it) | Field above it is a full capsule |
| Spotlight field | Ten Best note | 521×86 pt | — | capsule (h/2) | |
| Menu bar open-menu highlight | Ten Best note | 24 pt in a 37 pt bar | — | capsule | |

Apple's published rules (no radius numbers are published for macOS windows):
- **Concentric shapes**: an inner shape's radius = the container's radius − the padding between them; capsules =
  half the height; fixed shapes keep a constant radius; give concentric shapes a minimum/fallback radius (WWDC25
  "Get to know the new design system", SwiftUI `ConcentricRectangle`, `concentric(minimum:)`).
- **Window radius history** (reports, not Apple): ≈10 pt before Tahoe, 26 pt in Tahoe with toolbars rounder than
  title-bar-only windows and varying by app (Macworld, Michael Tsai's blog); macOS 27 makes it one radius in every app
  (Ten Best and First Look videos). A MacRumors forum post says "20 is used for Golden Gate" (a `defaults` value,
  unverified); our measurement reads lower (13–15 pt), so Aroot takes 14.

**Tokens** (`src/ui/radii.rs`) and where they are used:

| Token | Value | Basis | Used at |
|---|---|---|---|
| `WINDOW` | 14 | measured 12.5–15 pt | `dialog/mod.rs` `WIN_R` (About, Force Quit window; `chrome.rs:196`, `force_quit.rs:307`) — was 16 |
| `ALERT` | 26 | Tahoe alert (not re-measured on 27) | `dialog/mod.rs` `ALERT_R` (`alert.rs:149`, `chrome.rs:361`, `force_quit.rs:316`) |
| `POPOVER` | 17 | measured 16.8–17.4 pt | `panel/mod.rs` `PANEL_RADIUS` (Calendar, Bluetooth…) — was 18; Wi‑Fi and Battery via `panel_radius` — were `MENU_RADIUS` 12; `preview.rs` `RADIUS` (Dock window previews) — was 16 |
| `POPOVER_ROW` | 8 | fixed (rows sit 6 in, mostly away from the corners) | `panel/draw.rs` row highlight (was 6 for 12-radius status menus, 8 otherwise) |
| `MENU` | 12 | Tahoe ≈ 12–13 (HIG note) | `menu.rs` `MENU_RADIUS` |
| `MENU_ITEM` | 6 = 12 − 6 | concentric | `menu.rs:729` highlight |
| `CARD` | 14 | macOS ≈ 14 | `panel/draw.rs:217` CC modules, Notification Center cards and their hover |
| `CONTROL_CENTER` | 26 = 14 + 12 | concentric | `panel/mod.rs` `panel_radius(Control)` |
| `BANNER` | 22 = 14 + 8 | concentric | `notify/banner.rs` `RADIUS`, `panel_radius(Notifications)` |
| `WIDGET` | 22 | measured 20–22 pt, same small/medium | `desk/mod.rs` `RADIUS` — was 28 |
| `SPOTLIGHT_PANEL` | 26 | measured ≤ 28–34 (blurred) | `spotlight/mod.rs` `PANEL_R` — was 20 |
| `SWITCHER` / `SWITCHER_ITEM` | 18 / 12 | not measured (kept) | `switcher/model.rs` `PANEL_R` / `HL_R` |
| `DOCK_PLATE` | 0.32 × height | concentric with the icon tiles at macOS 27 paddings (plate 1.55× tile, pad ≈0.28 tile; First Look 0:07.8; wave 12) | `dock.rs` `configure` |
| `ICON` (`icon(side)`) | 0.225 × side | Apple icon grid | `apptile.rs` `CORNER`, `dock.rs:1367`, `switcher/draw.rs:150`, `dialog/alert.rs:125`, `settings/mod.rs:839`, `notify/mod.rs:507` |
| `SETTINGS_GROUP` | 10 | kept | `settings/mod.rs` `CARD_RADIUS` |
| `FIELD` | 6 | kept | `panel/wifi/mod.rs:1171` (password field) |
| `SEGMENT` | 7 | kept | `widgets/segmented.rs` `INSET_RADIUS` |
| `SELECTION_ICON` / `SELECTION_LABEL` | 6 / 4 | kept | `desktop/draw.rs` `ICON_RADIUS` / `PLATE_RADIUS` |
| `DWM_WINDOW` | 8 | Windows 11 | `mission/mod.rs` `WIN_RADIUS` (thumbnails of other apps' windows); `traffic.rs:481` `CORNER` 8 / `CORNER_SMALL` 4 match it (not changed here) |

Not tokenised on purpose (shape, not a corner choice): capsules (`h / 2`: buttons, switches, sliders, Spotlight field,
bar highlight, Dock name labels), circles (`CLOSE_R`, `DISMISS_R`), proportional glyph corners (`bar.rs`, `about.rs`
artwork, `dialog/chrome.rs:294`), and the glass internals (`liquid.rs`, `lens.rs`, `gfx.rs`, `backdrop.rs`,
`genie_gpu.rs`), which take the radius they are given. Still literal, to fold in later: Spotlight rows
(`spotlight/view.rs:1010` 12, `:1064` 16, `:1103` 10, icon `:966` 0.22), Settings sidebar 14 (`settings/mod.rs:1108`,
inset 8 in an 8 px window) and Liquid Glass card 14 (`:1196`), menu search field 7 (`menu.rs:835`), PIN field 7
(`panel/draw.rs:379`), Calendar art 8 (`:219`), Force Quit list 8 (`force_quit.rs:231`).

**Windows we cannot reshape.** Other apps' windows are drawn by DWM: `DWMWA_WINDOW_CORNER_PREFERENCE` offers only
round (8 px), round-small (4 px) or square, so their corners cannot match macOS 27's larger radius without injecting
into the other process (ruled out, [[Game and Anti-cheat Safety]]). Aroot's own layered/glass windows (dialogs,
panels, menus, widgets, banners, Spotlight) draw their own corners and use the tokens above. System Settings is a
normal top-level window, so its frame keeps DWM's 8 px.

## (b) Not applicable or adapted

| HIG item | Decision | Why |
|---|---|---|
| SF Pro, SF Symbols, New York | Replaced by Segoe UI Variable, Segoe Fluent Icons and our own paths | The SF license is limited to Apple platforms. The Windows equivalents hint well at small sizes. |
| Real refraction or lensing, and specular highlights that move with motion | Static approximation: lens-edge strokes plus a top-left rim (`draw_glass`). Since 2026-12-02: Apple face matrix + edge band in DWM, 1 DIP two-light rim, wallpaper-refracted dock edge ([[ADR-011 DWM effect graph for glass]], [[Liquid Glass Analysis]]) | These need a GPU shader that samples the backdrop, plus continuous redraws. That breaks *No GPU* and *No idle work*. |
| True vibrancy blend modes | Alpha-based label colors (rule 6) | The blurred pixels live in DWM. Reading them means screen capture, which is costly and looks bad to anti-cheat. |
| Adaptive glass tone that follows the content scrolling under it | Wallpaper-only, event-driven sampling for the menu bar | The bar reserves its strip, so only wallpaper ever sits under it. Continuous sampling would break *No idle work*. |
| Saturation boost on the backdrop (Apple materials over-saturate) | Optional `CompositionEffectBrush` (saturation 1.6–1.8) inside DWM. **Needs an ADR.** | It runs in DWM, like the existing blur ([[ADR-001 Composition blur]]). It is not our process's GPU, but it is new GPU work. |
| Dynamic Type | Not on macOS either. Optionally honor Windows `TextScaleFactor` (P3). | HIG: "macOS doesn't support Dynamic Type". |
| Icon Composer layers, and dark/clear/tinted icon appearances | Not done. Only mask, rim and shadow are applied. | Windows icons are flat bitmaps, and segmenting them automatically is unreliable. |
| Desktop tinting (graphite accent) | Comes free from HostBackdropBrush, plus alpha neutrals (rule 21) | No equivalent setting exists. |
| Wide color (P3, 16-bit), color profiles, @2x assets | sRGB 8-bit DIB, baked per DPI | `UpdateLayeredWindow` has no color management. |
| Key-equivalent symbols (⌘ ⌥ ⇧) | Windows text ("Ctrl+C") in secondary color | Platform convention. |
| Notch menu bar (37 pt) and camera-housing safe area | N/A | No notch on Windows. |
| "No controls at the bottom of windows" | N/A to the dock | The dock is a screen-edge system surface, as on macOS. |
| Menu-bar titles in Regular weight | **Adapted: keep Medium** | Segoe with grayscale AA over a transparent bar renders lighter than SF on Retina. Record this in a LihFolk Overrides row or an ADR. |
| App-specific appearance setting | Keep `theme=` hidden (config only), default Auto | HIG discourages app-level appearance settings. |
| tvOS, visionOS and watchOS sections (parallax, grids, glass) | N/A | |

## (c) Gap audit (code at commit b1f4f90)

| # | Pri | Where | Today | Change |
|---|---|---|---|---|
| 1 | P1 | `ui/backdrop.rs:62-80`, `ui/gfx.rs:416-465` | No Contrast Theme handling at all | Add `Palette::high_contrast()` built from `GetSysColor`. On `HCF_HIGHCONTRASTON`: solid glass host, 1 DIP border, no sheen/rim/shadow, no bar text shadow (`bar.rs:293`). Refresh on `WM_SETTINGCHANGE`/`SPI_SETHIGHCONTRAST`. (rule 19) |
| 2 | P1 | `ui/gfx.rs:445` (light `text2` 0.42), `:423` (dark 0.48) | Light secondary on a ~0.93 menu composite is ≈3.0:1 (fails 4.5) | Light `text2` = black **0.56** (≈4.7:1). This is a deliberate step past Apple's 0.50, which gives ≈3.9:1 over glass. Dark `text2` = white **0.60**. (rules 10, 18) |
| 3 | P1 | `app.rs:561`, `app.rs:2735` (`< 0.62`), `ui/icons.rs:369-370` | Mean of *gamma-encoded* luma with a 0.62 cutoff. White text is kept on backgrounds up to Y≈0.34, which gives ≈2.7:1. | Linearize sRGB and decide on relative luminance Y. Use dark text when Y > **0.18** (the equal-contrast point), with hysteresis 0.15 / 0.21. Sample the 80th percentile rather than the mean, so bright patches under the text count. (rules 8, 18) |
| 4 | P1 | `ui/gfx.rs:426`, `:448` (`menu_glass` = 0.42/0.50 + 0.45/0.40·t) | "Ultra Clear" also thins menus and panels (alpha 0.42 dark / 0.50 light) | Decouple from `glass_tint`. Regular variant: dark (0.10,0.10,0.11, **0.70**), light (0.97,0.97,0.98, **0.74**). Control Center +0.06. `glass_tint` drives only `pal.glass` (dock, glass bar). (rules 3, 5) |
| 5 | P2 | `ui/menu.rs:279-283` | Disabled items use `text2` (secondary) | Add a `text3` token: black 0.26 / white 0.25. Use it for disabled rows and dimmed calendar days (`panel.rs:1656`). (rule 10) |
| 6 | P2 | `ui/gfx.rs:432`, `:454` | Accent hard-coded to pre-2025 blue | Read the Windows accent (UISettings `Accent`, or the DWM `AccentColor` registry value), update on `ImmersiveColorSet`. Fallback (0,136,255) / (0,145,255). Config `accent=system\|blue`. (rule 12) |
| 7 | P2 | `ui/bar.rs:324`, `:382`, `:384`; `ui/dock.rs:1453`, `:1523`; `ui/panel.rs:1669` | Orange (255,158,10), green and red are inline, dark-only values | Add `Palette` tokens `orange`/`red`/`green` with the table in rule 14. On the bar, pick light or dark by `light_text`. (rules 9, 14) |
| 8 | P2 | `config.rs:155` | `menubar_height = 26` | Default **24** (HIG). Existing configs keep their value. (rule 31) |
| 9 | P2 | `ui/gfx.rs:58-60` | Always "Segoe UI Variable Text" | Pick by size: `< 12.5` → "Segoe UI Variable Small", `≥ 20` → "… Display", otherwise Text. Affects panel Small/Tiny and the dock letter (`dock.rs:555`). (rule 22) |
| 10 | P2 | `ui/panel.rs:1448-1455` | Ramp 15B / 13 / 13SB / 11.5 / 11.5SB / 10.5 | Change to: Title 15 **Semibold**; add Headline 13 Bold for the Wi‑Fi and Battery headers (`:737`, `:794`); Small **12** Regular (Callout); SmallBold **11 Semibold**; Tiny **11** Regular (10 Medium only for weekday letters). (rules 23-25) |
| 11 | P2 | `ui/panel.rs:30` (`PANEL_RADIUS 18` for every kind), `:1545` (row radius 8), `:1541` (card 14) | Radii aren't concentric. Wi‑Fi and Battery don't look like menus. | Wi‑Fi and Battery use `MENU_RADIUS` 12, rows at 12 − 6 = **6**. Control Center **26** (= card 14 + padding 12). Calendar stays 18. Menu highlight `menu.rs:275` 7 → **6**. (rule 35) |
| 12 | P2 | `ui/menu.rs:285-288` | "✓" falls back to another font, so weight and baseline differ | Draw Fluent U+E73E at 12 DIP (`g.icon_format`) in the row's text color, centered in the 24-DIP check column. (rule 33) |
| 13 | P2 | `ui/bar.rs:381-382` | Charging is shown only by green | Draw a bolt path (≈5×8 DIP) centered in the battery, as a knock-out over the fill. Use the same in panels (`panel.rs:1675`). (rule 16) |
| 14 | P2 | `ui/backdrop.rs:105-107`; `ui/gfx.rs:326-368` | The solid fallback is 96% alpha, and still gets sheen, lens and rim | Alpha **0xFF**. Add a `pal.solid` flag so `draw_glass` skips sheen, caustic and lens and draws a 1 px quaternary edge. (rule 20) |
| 15 | P3 | `ui/gfx.rs:424`, `:446` | Separator white 0.20 / black 0.14 | Dark **0.12**, light **0.10**. (rule 11) |
| 16 | P3 | `ui/bar.rs:284-286` | Highlight radius capped at 8 DIP, plus a 1 px rim | Full capsule (`rad = (h − 2m)/2`). Drop the rim, or use white 0.12. (reference numbers) |
| 17 | P3 | `ui/bar.rs:164` | `hpad 9` | **10** (≈20 pt between titles). (reference numbers) |
| 18 | P3 | `ui/bar.rs:374`, `:407`, `:409`, `:418`, `:400` | Strokes 1.1 / 1.7 / 2.0 / 1.1 / 2.0 | Outlines (battery, Control Center) **1.4**, search ring **1.5**, handle **1.8**, wifi arcs **1.9**. (rule 29) |
| 19 | P3 | `ui/panel.rs:882` (14), `:872` (12), `:1584` (`d*0.46`), `:1617` (`h*0.56`) | Off-grid Fluent sizes | Rows **16**, circles **16** (in 32) / **14** (in 28), slider glyph **14**, lock 12. (rule 30) |
| 20 | P3 | `ui/backdrop.rs:279`, `ui/gfx.rs:321` | Glass and blur use circular corners, while icons use squircles | `CompositionPathGeometry` from the same `squircle_points` (via `IGeometrySource2D` over an `ID2D1PathGeometry`), and `g.squircle` in `draw_glass`. Composition-side only, so it stays within safety. (rule 35) |
| 21 | P3 | `ui/dock.rs:27` | `ICON_INSET 0.075` (body 85%) | **0.098** (Apple 824/1024) for squircle tiles. Keep 0.075 for free-form icons if they look small. (rule 34) |
| 22 | P3 | `ui/bar.rs:322-329` | Urgent versus soon is shown only by color | Urgent: filled orange dot. Soon: a 1.2 DIP ring in the text color. (rule 16) |
| 23 | P3 | `ui/panel.rs:1649-1651` | "Today" uses the accent | Use `pal.red` (macOS Calendar convention), with white bold digits. (rule 15) |
| 24 | P3 | `ui/dock.rs:1507` | A pressed icon fades to 0.62 | Darken instead: `FillOpacityMask(tile, black 0.30)` over the icon, as macOS does. |
| 25 | P3 | `config.rs` (new key) | No Increase Contrast equivalent | Add `contrast=more` (rule 19 values). |
| 26 | P3 | `ui/backdrop.rs:194` | Backdrop isn't saturated | Optional saturation 1.7 effect brush, **after an ADR** (section b). |
| 27 | P3 | `ui/bar.rs:116` | Titles are Medium | Keep. Record it as a deliberate override (section b). |

Already compliant (keep): app name in 13 Bold; menus in 13 Regular with accent highlight and white text; menu radius 12; menu bar text flips with the wallpaper; cards are not glass on glass; squircle mask at 22.5%; per-DPI icon bakes; 1 px separators; system Dark Mode toggle in Control Center; Reduce Transparency respected; no Apple logo by default.

Out of area (pointer only): Windows "Animation effects" off (`SPI_GETCLIENTAREAANIMATION`) should cut magnification, bounce, genie and fades. See the motion note.
