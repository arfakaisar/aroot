---
tags: [architecture, rendering]
---
# Rendering and Glass

## Liquid Glass (`ui/liquid.rs`), the default
The face of every glass host (not `Look::Plain`) is rendered from a **live capture of what is behind it**
([[ADR-012 Live refraction via screen capture]]):
1. Windows.Graphics.Capture keeps the newest frame of each monitor that shows glass.
   - A surface re-renders only when a changed rectangle touches its sampling area, or when it moves.
   - After 1.5 s (and at least 8 frames) with no change under glass, the capture slows to 4 frames/s.
   - Hidden glass is skipped; a monitor with no visible glass has no capture session (one still frame is kept).
2. Region copy, then mips, then a separable Gaussian at mip L (light: σ 3 DIP menus, 1 DIP Dock).
3. One pixel-shader pass into the host's `CompositionDrawingSurface`:
   - edge refraction (Kyant profile, 1.5× radius normal), only in a band along the rim;
   - the face (`backdrop::liquid_face`): Apple's remap, a light fill that follows `glass_tint`, and an adaptive
     extra fill from a 32 px local average so labels stay readable;
   - inner glow (key light upper left, weaker fill light opposite) and a faint shade along the lower edge.
   Measured against macOS 27: [[Liquid Glass Analysis]] §5. Off-screen check: `aroot --liquid-render`.
4. The host's sprite keeps the squircle clip. `draw_glass_as` still draws the rim, the contour and the shadow.

All glass hosts and their content windows are `WDA_EXCLUDEFROMCAPTURE`. `aroot --screenshot` saves the screen with
the glass. The DWM effect graph below is the fallback (`liquid_glass=false`, no capture support, device lost).

## Blur layer (`ui/backdrop.rs`)
- `CreateDispatcherQueueController` (current thread) → `Compositor`.
- For each glass window: `DWMWA_USE_HOSTBACKDROPBRUSH = TRUE`, window created with `WS_EX_NOREDIRECTIONBITMAP`,
  `ICompositorDesktopInterop::CreateDesktopWindowTarget`.
- `SpriteVisual` + `CreateHostBackdropBrush()` clipped with `CompositionRoundedRectangleGeometry`
  (`CreateGeometricClipWithGeometry`) → antialiased rounded corners at any radius.
- `GlassHost::place(x, y, w, h, radius, topmost)` skips work when nothing changed; `set_opacity` drives fades.
- Fallback when Composition is unavailable: accent acrylic + `DWMWCP_ROUND`.

Why: [[ADR-001 Composition blur]].

## Content layer (`ui/gfx.rs`)
Direct2D **software** `DCRenderTarget` → DIB → `UpdateLayeredWindow` (global alpha used for fades). See [[ADR-003 Software Direct2D]].

`draw_glass_as()` — the software half of the material ([[ADR-011 DWM effect graph for glass]]):
1. Gaussian shadow (18 nested layers, σ 8 DIP, y +7; the dock is lighter), outside the glass only
2. 1 DIP specular rim from two diagonal lights, `|n·L|`, baked per size
3. 0.75 DIP dark contour just outside the edge

The face colour is **not** drawn here any more. DWM draws it through an effect graph on the blur:
`Top(Over(ColorMatrix_face(B), AlphaMask(ColorMatrix_edge(B), ringMask)), Flood(fill))`, with Apple's luma-remap
values per look (`Look::Regular / Large / Bar / Dock / Plain` in `backdrop.rs`). The blur is clipped with the same
squircle outline (`gfx::glass_outline`). Off-screen renders simulate the DWM face.

Dock liquid edge: `ui/lens.rs` bakes a refracted band of the wallpaper (Kyant displacement) and draws it under the
rim, clipped to the outline, only while nothing but the wallpaper is under the dock (`dock_lens`).

**Chrome cache.** With whole-pixel placement and a plain translation, `draw_glass_as` blits the chrome (shadow, contour,
rim, clickable fill) from a baked 9-slice per render target instead of drawing it ([[ADR-013 Smooth motion]]).
Capsules and off-screen renders (simulated face) are drawn directly.

`draw_card()` — lighter module cards for panels.

## Motion (`ui/motion.rs`)
- Frames wait for the compositor clock; the UI thread is HighQoS while they run.
- `Curve::new(duration, bounce)` = SwiftUI springs (`smooth`, `snappy`); `motion::step` keeps velocity across
  retargets.
- Panels bloom open from their status item and fade out on close.
- Control Center controls have spring micro-animations (`widgets/fx.rs` `Fx`: hover, press, on, value; shared with Settings). Held knobs turn
  into Liquid Glass.

## Dock specifics (`ui/dock.rs`)
- Background glass baked once and drawn as a 9-slice (caps as-is, middle stretched).
- Icons baked once per size: full-bleed square icons → squircle clip (superellipse n = 4.6) + thin rim;
  free-form icons → silhouette shadow via `FillOpacityMask` at a ring of offsets.
- Magnification: cosine falloff over 2.6 × icon size; bounce: parabolic, 0.62 s period.
- Blur window is placed with exactly the same rect/radius as the glass, in whole pixels.

## Palette
Dark/light palettes in `Palette::new(dark, tint)`; tokens: `text`, `text2`, `separator`, `glass`, `menu_glass`,
`rim_top`, `rim_bottom`, `edge`, `shadow`, `accent`, `dot`, `card`, `hover`, `control`, `track`, `fill`, `on_fill`.
