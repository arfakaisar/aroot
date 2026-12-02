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
