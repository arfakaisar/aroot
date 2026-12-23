---
tags: [design, rendering, research]
date: 2026-12-01
---
# Liquid Glass Analysis

**Question:** how close can Aroot's glass get to Apple's Liquid Glass at the lowest cost, without breaking
[[Game and Anti-cheat Safety]]: no GPU in our process, 0% CPU idle, no hooks?

**Sources:** WWDC25 sessions 219 / 323 / 310 / 356, the HIG Materials page, a survey of about 20 open-source
re-implementations, and a test program run on this PC (Windows 11 build 26200). Related: [[Rendering and Glass]],
[[HIG Visual System]], [[ADR-001 Composition blur]], [[ADR-003 Software Direct2D]].

> **§6 is what Aroot draws now.** The lens direction, the rim, the saturation and the lens size in §1, §4 and §5 were
> corrected on 2026-12-23 ([[ADR-052 Glass as macOS 27 draws it]]); they stay for the history.

## 1. What Apple actually renders
Numbers marked *(RE)* were reverse-engineered from QuartzCore on macOS 26.6 / 27.2 (spacedouut/liquid-glass,
ShatteredGlass, a dump of a live `NSGlassEffectView`). They are private and may change between releases.

| Ingredient | Apple | Notes |
|---|---|---|
| Backdrop | Captured at **1/4 resolution** for regular glass and **1/2** for clear, then blurred by choosing a **mip level**, not with a wide Gaussian *(RE)* | Blur radius in px ≈ 1.6 × 4 × backing scale for big shapes, less for small ones *(RE)* |
| Refraction | **Only in an edge band.** The centre is not displaced. Profile is a quarter circle, `amount·(1−√(s(2−s)))`; inner value −60 pt across a 20 pt edge zone (earlier builds: −40 / 12.5); outer 0.2·S across 0.125·S *(RE)* | Magnification appears only on "lens" controls (switch knob, slider thumb, tab-bar selection) |
| Face colour | **A luma remap, not a tint wash.** Luma is mapped into [black, white], then saturated, then laid under a fill *(RE)*:<br>• regular light: 0.5 → 1.03, sat 1, white 0.4<br>• regular dark: 0.2 → 0.6, sat 1, black 0.4<br>• tinted: sat **2**, fill 0.8 / 0.6<br>• clear: 0.075 → 1.15, sat 1.06, no fill | Regular untinted glass gets **no saturation boost** (web copies over-saturate) |
| Rim | A separate layer: a **1 pt band** lit by two 160° cones, a key light and a fill light on opposite diagonals, **0.5 each** *(RE)* | Most of the "Apple look" per unit of cost (every repo agrees) |
| Shadow | Radius 24, y +8, opacity 0.25–0.5 in light mode, darker on small shapes; clear glass has none; a "bleed" glow outside the shape *(RE)*. Apple: the shadow gets stronger over text | |
| Adaptivity | Small glass (bars) flips light/dark with what is behind it; big glass (menus, sidebars) adapts but never flips. A window that loses focus "recedes" (flat recipe) | Apple |
| Variants | Regular vs clear, never mixed. Clear needs a 35% dim over bright content | Apple HIG |
| Merging | `GlassEffectContainer`: shapes within `spacing` blend (smooth-min of their SDFs) | Apple; only during transitions |
| Press | Scale, bounce, a glow spreading from the touch point | Apple |
| Corners | Continuous corners. Windows: 16 pt with a title bar only, 26 pt with a toolbar (Tahoe), 20 pt on macOS 27 | *(RE)* |
| macOS Tahoe | The menu bar is **fully transparent** (no slab); the Dock is several glass layers; Control Center is glass | Apple Newsroom |
| Cost | Apple: "limit the use of Liquid Glass effects onscreen". Macworld measured Control Center open on an M4 Pro: **15 W / 40% GPU**, against 8 W / 20% GPU with Reduce Transparency | |

## 2. What the open-source copies teach (survey of about 20 repos)
- **Every cheap one splits the work in two.** The parts that depend only on the shape are built *once per shape
  and size*: displacement field, rim/specular texture, shadow and mask. Only the parts that need the backdrop
  run live: blur, the refraction lookup, and the average luminance for adaptive tint.
- **Best displacement generator:** Kyant0/AndroidLiquidGlass, `offset = −amount·(1−√(1−t²))·∇sdf`.
  - The gradient is taken from a rounded rect with **1.5× the corner radius**; that removes the seam where a
    straight edge meets the corner arc.
  - kube.io's Snell profile (squircle bezel, n = 1.5) comes within a few percent of it.
  - Bake the field into an RG8/RG16 texture.
- **Ranking by look per cost:** (1) specular rim, (2) shadow + thin dark contour, (3) edge refraction band,
  (4) blur + saturation, (5) adaptive tint, (6) Fresnel / second glare lobe, (7) smooth-min merging,
  (8) chromatic dispersion.
  - Skip (8): Apple's regular and clear glass show none, and it costs 3–7× the samples.
- **Windows projects:**
  - The Windhawk "LiquidGlass" taskbar themes, ExplorerBlurMica and TranslucentTB are only blur + tint + border.
    None of them refracts.
  - The only real refraction found is the taskbar-liquid-glass Windhawk mod. It runs Windows.Graphics.Capture
    continuously plus D3D11 / D2D `DisplacementMap` inside its own process. That is persistent GPU work, and
    the glass disappears from screenshots and screen sharing. **Ruled out by our safety rules.**
  - WinUI.Composition.Hlsl reaches custom shaders through a private Composition ABI. **Fragile, ruled out.**

## 3. What Windows lets us do inside DWM
Results of the test program (`scratchpad/glassprobe`):

| Works (HostBackdrop as source, compiled inside DWM, no d3d/dxgi/d2d in our process) | Does not work |
|---|---|
| Saturation, ColorMatrix, Blend, ArithmeticComposite, Composite, AlphaMask (gradient or visual-surface mask), Border, GaussianBlur (only *adds* blur), Flood, SceneLighting; one backdrop sample used twice in one graph; `TryCreateBlurredWallpaperBackdropBrush` | DisplacementMap, Turbulence, Crop, Scale, Emboss ("Unsupported effect type"); Transform2D on HostBackdrop (E_INVALIDARG) or after another effect; a MaskBrush whose source is HostBackdrop |

**What follows from this:**
- **No live refraction.** Windows offers no displacement, no transform of the backdrop, and no access to the
  sharp, unblurred backdrop.
- **HostBackdrop's blur is fixed** and heavier than Apple's. We can add blur but never remove it.
- **Apple's face recipe can be done exactly.** A luma remap, a saturation step and a fill are all linear, so
  they collapse into **one `ColorMatrix` plus one Flood/Composite**, all running inside DWM.
- **Cost:** DWM recomposites only what changes. A static effect graph costs nothing at idle. While content
  behind the glass changes, per-pixel matrices are cheap compared with the blur DWM already does.
  - The expensive steps are a second blur or a second backdrop sample. Avoid both: reuse one sample.
- **To build it from Rust:**
  - Implement `IGraphicsEffect` + `IGraphicsEffectSource` + `IGraphicsEffectD2D1Interop` with one generic struct
    (D2D effect CLSID + property array). windows-rs 0.62 has the interface.
  - Add the Cargo features `Graphics_Effects` (and `UI_Composition_Effects` for lighting).
  - Create each `CompositionEffectFactory` once per Compositor and rebuild it in `GlassHost::recover`.
  - Give every node a unique name.
  - Composition swaps the Color and Luminosity blend modes, so check the result by eye.

## 4. Recipe for Aroot: best look per unit of cost
| # | Change | Where | Look gain | Cost |
|---|---|---|---|---|
| 1 | **Apple face matrix in DWM.** Replace the plain HostBackdrop brush with `Composite(Flood fill, ColorMatrix(B))` using Apple's regular/clear numbers, and drop the D2D tint fill in `draw_glass`, so the backdrop keeps its colour and contrast instead of a milky wash | `backdrop.rs` `apply_brush`; `gfx.rs` `draw_glass` tint | **High** | 0 idle; per-pixel matrix in DWM only while content behind changes |
| 2 | **Apple rim.** A 1 DIP band, `|n·L|` with two cones on opposite diagonals at 0.5, computed from the squircle normal and baked once per size (the dock already uses a 9-slice). Remove the large top sheen and bottom caustic; Apple has neither | `gfx.rs` `draw_glass` | **High** | 0 (baked) |
| 3 | **Edge band in DWM.** `AlphaMask(ColorMatrix(B) brighter/saturated, ring mask)` over the face, reusing the same B. The ring mask is a `CompositionVisualSurface` of a ShapeVisual squircle stroke. Stands in for Apple's rim tap: the edge shows the *real* backdrop, brighter, instead of flat white strokes | `backdrop.rs` (+ the squircle geometry from audit item 20) | Medium–high | 0 idle |
| 4 | **Apple shadow.** Radius 24, y +8, opacity 0.25–0.5 light, darker for small shapes, none for clear glass; a faint 0.75 DIP dark contour | `gfx.rs` | Medium | 0 (baked) |
| 5 | **Continuous corners on the blur too.** `CompositionPathGeometry` from `squircle_points` (audit item 20) | `backdrop.rs` | Medium (removes the circle-vs-squircle mismatch) | 0 |
| 6 | **Menu bar per Tahoe.** Default is fully transparent (already supported). When the glass bar is on, use `TryCreateBlurredWallpaperBackdropBrush`, which samples the wallpaper once | `bar.rs` / `backdrop.rs` | Low–medium | Cheaper than now |
| 7 | *Optional:* **wallpaper refraction for the dock.** Only wallpaper sits under the dock most of the time, so bake a refracted edge band from the wallpaper image (Kyant field, CPU, once per wallpaper/size/monitor change) and cross-fade to #3 when a window covers the dock | `dock.rs` | High (real "liquid" edge) | CPU only on change; most complex item |
| 8 | *Optional:* **pointer-lit highlight.** One `PointLight` targeting only a highlight visual, moved only while hovering | `backdrop.rs` | Low | DWM GPU work only during motion |

**Not doing:**
- Live refraction of moving content (needs capture + a GPU shader in our process).
- Chromatic dispersion (Apple doesn't use it).
- SDF merging at rest (only during dock / menu transitions, done in software if at all).
- Lens magnification of the backdrop (Transform2D can't take the backdrop).

**Verification for each step:**
- Screenshots on a light and a dark wallpaper, plus a busy one with text.
- Reduce Transparency / Contrast theme still give the solid path.
- Idle CPU 0.000 s / 10 s.
- DWM GPU use with Task Manager or PresentMon while a video plays under the dock, compared before and after.
- #1 and #3 change the glass in DWM, which counts as rendering code, so they need an ADR ("ADR-011 DWM effect
  graph for glass").

## 5. macOS 27 measured, 2026-12-13
**Sources:** native screen recordings of macOS 27 (a light Battery menu over an orange wallpaper at ~2.3 px/pt, a
"Clear" desktop widget and the Search field at ~1 px/pt) and hand-held camera tours (Dock, widgets being dragged:
ratios only). Pixel values sampled with the learn tools; frames stay local (`vault/Research/`).

| Characteristic | macOS 27 (measured) | Aroot before (wip wave 9) | Aroot now |
|---|---|---|---|
| Face, light, over a light backdrop | luma 0.69 → **0.88**, chroma kept ×~0.85 (orange `#F3A74B` → `#FDE18D`): Apple's remap 0.5..1.03 with a **~0.15** white fill | remap 0.5..1.03 **+ 0.40 white fill** (`backdrop.rs` `FILL`): `#FEDDAE`, milky | remap 0.5..1.03, sat 1.06, fill **0.15** (`backdrop.rs:210`, `:215`): `#FDCE88` |
| Centre clarity | content behind reads through (clock numerals, wallpaper streaks); blur a few pt | σ 6 DIP regular, 8 large (`liquid.rs` old `optics`) | σ **3** regular, **3.5** large, 1 Dock (`liquid.rs:73`) |
| Edge refraction | content bends only in a band along the rim, ~0.1× the widget size; centre undisplaced | Kyant band 16–20 DIP, 44–54 DIP pull | same profile, band 14/18/16 DIP, pull 36/46/40 DIP (`liquid.rs:73`) |
| Specular rim | ~1 pt bright line on top **and** bottom (two diagonal lights), +15–40 luma ≈ white 0.25–0.35 | 1 DIP software rim 0.5 light / 0.34 dark (`gfx.rs` `Palette`) + equal-strength bevel `|n·L|` 0.32 over 2 DIP | software rim kept; shader glow key 0.24 / fill 0.55× (dark 0.9×) over 4–5 DIP (`liquid.rs:83`, `glass()`) |
| Contour | 0.5–1 pt darker line just outside, ≈ black 0.15–0.25 | 0.75 DIP, 0.10 light / 0.30 dark | unchanged |
| Inner shadow | faint darkening inside the lower edge on light glass; dark glass glows at the bottom instead | none | shade 0.05 light along the lower edge, half on dark (`liquid.rs`, "Inner shade") |
| Outer shadow | soft, ~7 % darker at the edge, gone after ~10 pt | σ 8 DIP, y +7, 0.25 light | unchanged |
| Chromatic dispersion | none visible on regular glass | none | none |
| Saturation | regular: none to slight; tinted widgets take the wallpaper hue | sat 1.0 regular, 1.06 clear | 1.06 everywhere |
| Legibility | plate only lightened / darkened as far as the labels need | fixed fill floor 0.35 at Clear | **adaptive fill** from a 32 px local average to luminance 0.40 (light) / 0.062 (dark) (`backdrop.rs:219`, `need()` in the shader) |
| Clear ↔ Tinted | slider from see-through to frosted | fill 0.35 → 0.60 | Clear = clear remap, no fill (adaptive only) → Regular 0.15 / 0.22 at 0.25 → 0.62 / 0.66 at 1 (`backdrop.rs:216`) |

**How it is built now.** One pass per glass surface, as before: the copy's mips are always generated (the blur
level, the fingerprint level and the adaptive level 5); `glass()` samples the refracted blurred backdrop, applies the
face matrix and fill, then the adaptive extra fill computed from the same face of the local average (so it varies
smoothly, never per glyph), then the glow and the shade. `backdrop::liquid_face_at` holds the numbers and
`backdrop::liquid_px` mirrors the shader on the CPU for off-screen renders and the contrast tests
(`liquid_glass_keeps_text_contrast`: every text look, both themes, tint 0 / 0.26 / 0.6 / 1, >= 4.5:1). The DWM
fallback (`backdrop::face`) keeps its old, heavier recipe: it can't adapt.

**Check by eye:** `aroot --liquid-render <dir> <image…> [--tint T] [--scale S]` runs the real shader off-screen over
any picture (Dock, menu, panel, Spotlight, glass bar; light and dark).

### 5.1 One material, one lens; motion at the display's rate (2026-12-13, wave 10)
Arfa: the Dock and the widgets "look inconsistent", "the adjustment and the refraction look odd"; widgets "stop
being Liquid Glass when out of focus"; the glass "has a much lower frame rate than the real one".
- **One lens.** The band no longer has a fixed width per look (14–18 DIP band pulling 36–46 DIP: content squeezed
  ~3.5x, a pixel-art moon smeared into a 40 DIP blob). Now `band = 0.55 × corner radius` (4–16 DIP, at most 0.4 of
  the half size) and the edge samples `1.1 × band` outside: widget (r 22) ≈ 12 DIP, Dock (r ≈ 0.34 × height) and
  Spotlight ≈ 13–15, a menu (r 12) ≈ 7. Content near the rim bends outward ~2x, the centre stays flat, like the
  macOS 27 Dock and widget close-ups (`liquid.rs` `LENS_K`, `LENS_PULL`).
- **One light.** Glow 0.26 over 4 DIP and shade 0.05 for every glass with an edge (the Dock had 0.30 / 0.06); only
  the blur differs (clear variant σ 1, regular σ 3, large σ 3.5). The clear variant's extra specular rim
  (`gfx::clear_rim`, 0.45 light / 0.30 dark from the upper left, 0.10 opposite) is drawn by the Dock **and** the
  widgets now (it was the Dock's alone).
- **Unfocused widgets stay glass.** The dimmed look and the Tinted style lie on the style's own glass (no switch at
  the end of the fade any more) with a wallpaper-hue plate of alpha 0.42 … 0.88: the least that keeps white content
  at 4.5:1, raised where the plate would have to go past black to keep the hue. A dark wallpaper (Arfa's night
  pixel art) shows its detail and the lensed rim through the tint, as macOS 27 does.
- **Motion.** The glass follows the screen at the monitor's refresh (≤ 60), widgets included, only while what is
  under it changes; numbers in [[ADR-012 Live refraction via screen capture]] (motion amendment): +0.07 % machine
  CPU at full rate.

### 5.2 Shape-exact lens, smooth upsampling (2026-12-17)
- **The lens follows the visible outline.** The shader's distance field was a rounded rect with circular corners
  of radius r (normal from 1.5r), while the clip, the rim and the contour are superellipse corners (n 4.6 over
  1.28r, `gfx::glass_outline`). In each corner the band bent and glowed a few pixels inside the visible shape: a
  bright, smeared crescent, a double rim on the Dock's ends. Now the shader (`outline`) uses the same superellipse
  (n 2 for capsules), its distance as the level set over its gradient length and its normal from that gradient. The
  curvature starts at 0 where the straight edge ends, so the 1.5r workaround is gone.
- **The glass draws its own outline.** The shader returns premultiplied coverage (`saturate(0.5 − d)`, one pixel
  of antialiasing) and the sprite's clip is only the window's rect: a glass that resizes every frame (Dock
  magnification, a panel blooming) builds no composition path. Measured equal to the old path clip (≤ 1/255).
  The DWM fallback keeps the path clip.
- **Blur stays on encoded values.** A linear-light blur (sRGB views) was tried and dropped: dark text on white
  turned pale grey behind the glass, while Core Animation, which blends encoded values, keeps it a darker smudge,
  and every face number of §5 was measured that way.
- **Smooth upsampling.** A blurred level above 0 (σ > 3 px, e.g. menus at 150–200 %) is read through a 4-tap cubic
  B-spline instead of one bilinear tap: no faint diamond grid on sharp content. The Gaussian is reduced by the
  B-spline's own spread (1/3 texel²). The adaptive average uses it too, and its level grows one step per doubling of
  the scale (about 32 DIP squares at any scale). Half a code value of noise keeps soft glows from banding.
- **Two-layer shadow** for menus, panels and Spotlight: the soft key shadow plus a tight contact shadow
  (σ 1.5 DIP, y +1, 0.4 of the key's strength).

### 5.3 Liquid behaviour: melting, interactive light, held lens (2026-12-17)
- **Two shapes melt into one glass** (`GlassHost::place_merged`, `liquid::Merge`): the distance field is a
  polynomial smooth minimum of both outlines (`min − h²k/4`), the normal blends the two. Spotlight's results come out
  of the field: a neck of glass while the panel is short (k = 3 × the 14 DIP gap, gone at ~70 DIP of height), which
  thins and pinches off; it forms again as the panel shrinks back. The DWM fallback shows the first shape alone.
- **Interactive light** on Control Center / Notification Center / calendar panels: the key light turns up to
  ~15° toward the pointer and the rim near it brightens (0.10, σ 40 DIP, mostly in the edge band); a press blooms
  where it lands (0.16, σ 24 → 48 DIP as it spreads over 350 ms). Eased on one engine timer that runs only while
  it changes; each step is the glass pass alone (the blurred copy is reused).
- **Held switch knob:** a clear capsule lens (×1.45 wide, ×1.55 tall) showing the track magnified ×1.1 inside,
  white veil down to 10 %, glass rim (software; no GPU).
- **Hidden glass keeps its surface 2 s** (a menu opened again right away doesn't rebuild its GPU resources).

### 5.4 Sharp rim, bright backdrops (2026-12-19)
Judged with `--liquid-render` at 100, 150 and 200 %, light and dark, over white, dark, photo, text and code backdrops
([[ADR-029 Glass that follows its backdrop]]).
- **Sharp rim, soft centre.** The bent content at the rim is the unblurred copy (share 0.75, falling with the square
  of the lens profile to none at the inner end of the band): letters bend crisply into the edge instead of smearing.
  The blur writes into its own mip level, so a glass with σ ≥ 2 px blurs level 1 or deeper and level 0 stays sharp.
  The Dock below 200 % (σ 1 DIP) is sharp enough already and is left as it was.
- **More diffusion over bright backdrops.** From a local luma of 0.6 to 0.95 up to half of a blur two levels coarser is
  mixed in: dark text behind a light menu fades to a soft shade. Dark backdrops are unchanged.
- **Dark hairline on light glass.** Over the same bright backdrops the edge darkens by up to 0.18, fading inward over
  2 DIP: the Dock on a white window has an edge again. Tried and dropped: a separate line 1.75 DIP inside the rim
  (reads as a double border) and a 4 DIP falloff (a grey haze). The glass menu bar has none (no edge).
- The mean face over white drops by 1 to 4 code values; the text contrast tests (>= 4.5:1) still pass.

## 6. macOS 27 recipes, 2026-12-23
D = the shorter side in pt; encoded sRGB, 0..1. Sources: QuartzCore variants and native macOS 27 frames; the widget row is an estimate.

| Surface | black / white / saturation | Held back to (white) | Blur | Lens: amount / depth | Shadow |
|---|---|---|---|---|---|
| Menu, panel, card, dark | .125 / 1.125 / 1.3 | .60 (D 64) to .35 (D 104) | 1.2 to 4, plus frost | min(D/2, 60) / min(D/4, 20) | yes |
| Menu, panel, card, light | .40 / 1.03 / 1.2, white fill .23 | .94 | same | same | yes |
| Dock, dark | .05 / .92 / 1.25, black fill .02 | .75 | 1 | .18 D / .08 D | none |
| Dock, light | .15 / .90 / 1.25 | 1 | 1 | same | none |
| Control Center module | .125 / .73 / 1.1 (screen dimmed 10 % counted in) | 1 | 2 | 80 / min(.225 D, 25) | none |
| Widget (estimate) | dark .05 / .80 / 1.2, light .125 / 1.08 / 1.15 | 1 | 1 | as a menu | none |

**What it does to grey** (0..255; over white / 127 / black): Dock dark 176 / 107 / 12, Dock light 230 / 134 / 38, module
186 / 109 / 32, dark card up to D 64 185 / 134 / 32, dark panel D 200 122 / 115 / 32. The adaptive fill then darkens or lightens
glass that holds text as far as 4.5:1 needs.

**Rim**: a line along the top and the bottom, both alike, in the backdrop's hue: Dock .46 / .26 / .09 of it per half pt. It fades
towards the sides; there a 1 px dark line leaves .4 (Dock), .22 (dark menu) or .69 (light menu) of the backdrop.
**Control Center**: no slab; 64 pt grid; wide switches are capsules, other modules about 22 to 32 pt round.
