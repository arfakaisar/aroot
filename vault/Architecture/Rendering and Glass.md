---
tags: [architecture, rendering]
---
# Rendering and Glass

## Liquid Glass (`ui/liquid.rs`), the default
The face of every glass host (not `Look::Plain`) is rendered from a **live capture of what is behind it**
([[ADR-012 Live refraction via screen capture]]):
1. Windows.Graphics.Capture keeps the newest frame of each monitor that shows glass.
   - A surface re-renders only when a changed rectangle touches its sampling area, or when it moves.
   - Full rate = the monitor's refresh up to `glass_fps` (90), else a whole fraction of it (165 Hz → 82.5).
   - Full rate is for glass somebody works with and for the first 1.5 s of any change. Motion that simply goes on (a
     live wallpaper, a video) is followed at about 20 frames/s, at about 10 when only desktop widgets see it
     (`liquid/pace.rs`; the session itself gets the longer interval). Half of that on battery, after 10 s without input
     and on a display without the Dock (at most a quarter). After 5 minutes without input the picture is held: no capture
     until the mouse moves or something happens to the glass (`liquid/wake.rs`).
   - A change wholly inside our own window over a glass (our redraw, or a caret behind it) is read, not drawn (`own_change`).
   - After 1.5 s (and at least 8 frames) with no change under glass, the capture slows to 4 frames/s. Placing, fading or
     pointing at glass, a window starting to move or a foreground change bring it back at once (`liquid::hurry`).
   - Desktop widgets count only changes in the part no window hides (`liquid/cover.rs`).
   - A screen that comes to rest gets one last frame at full rate, then no frames and no timer.
   - `AROOT_DEBUG=1` logs "liquid stats" with a frame 5 s or more after the last line: frames per pace, our own redraws, renders, readings, and what
     was not drawn and why.
   - Hidden glass is skipped; a monitor with no visible glass has no capture session (one still frame is kept for 10 s).
   - When Windows reports the whole monitor as changed, the glass goes by small asynchronous readings of its own area
     (`liquid/probe.rs`); the UI thread never waits for the GPU.
   - The GPU is the one that drives the primary monitor (`liquid/adapter.rs`). HDR displays are captured as half
     floats and converted to SDR in step 2.
2. Region copy, then mips, then a separable Gaussian at mip L (light: σ 3 DIP menus, 1 DIP Dock). Skipped when
   the frame is the same and the new area lies in the last copy (moves, resizes: only step 3 runs).
3. One pixel-shader pass into the host's `CompositionDrawingSurface`:
   - edge refraction (Kyant profile), only in a band along the rim, on the same superellipse outline as the clip;
   - blurred levels read through a cubic B-spline (no diamond grid);
   - the face (`backdrop::liquid_face`): Apple's remap, a light fill that follows `glass_tint`, and an adaptive
     extra fill from a 32 px local average so labels stay readable;
   - the rim shows the unblurred content; over bright backdrops more diffusion and a dark hairline at the edge;
   - inner glow (key light upper left, weaker fill light opposite) and a faint shade along the lower edge.
   Measured against macOS 27: [[Liquid Glass Analysis]] §5. Off-screen check: `aroot --liquid-render`.
4. The shader draws the outline itself (premultiplied coverage); the sprite's clip is the window's rect, so
   resizing builds no path (the DWM fallback keeps the squircle path clip). Two shapes can melt into one glass
   (`place_merged`: Spotlight), and panels light up under the pointer (`GlassHost::pointer`). `draw_glass_as`
   still draws the rim, the contour and the shadow. A hidden glass keeps its surface 2 s.

Small glass can turn light or dark with what is behind it (`GlassHost::set_adaptive`, `WM_APP_GLASS_TONE`; the glass
menu bar does): [[ADR-029 Glass that follows its backdrop]]. After an unlock `app/glass_glue.rs` re-arms the captures.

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

With Liquid Glass running ([[ADR-052 Glass as macOS 27 draws it]]) 2 and 3 are not drawn: the shader has the light along the top
and the bottom, and `side_line` adds a dark line outside the vertical sides. The Dock, widgets and Control Center modules
throw no shadow then.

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
- Partial frames: `paint` first lists every element with its bounds and a fingerprint, then draws. Only the
  area that differs from the last frame sent is redrawn (the target bound to that rectangle) and sent
  (`UpdateLayeredWindowIndirect` dirty rect). Whole frames: the first, after 0.25 s without frames, size/colour/
  scale changes, a replaced icon, or more than 60 % of the surface changed. A bounce costs ~1/3 of a whole frame;
  a magnification sweep changes most of the surface and stays whole. `--dock-bench` reports both.

## Palette
Dark/light palettes in `Palette::new(dark, tint)`; tokens: `text`, `text2`, `separator`, `glass`, `menu_glass`,
`rim_top`, `rim_bottom`, `edge`, `shadow`, `accent`, `dot`, `card`, `hover`, `control`, `track`, `fill`, `on_fill`.

## Text size
`src/ui/textsize.rs` follows Windows' text size (Settings > Accessibility > Text size, 100-225 %) with
`UISettings.TextScaleFactor` and its change event (`WM_APP_TEXT_SIZE`, no polling). A surface grows **as a whole**: its
layout scale is the display's times `textsize::zoom`, so text, rows, symbols and margins keep their proportions and
nothing clips. `zoom` caps the factor so the surface still fits its display, and is exactly 1.0 at 100 %.

| Surface | Scales | Cap |
|---|---|---|
| Menus and submenus | yes | 500 × 360 DIP must fit; taller menus scroll |
| Status panels, Control Center, Notification Center, Wi-Fi sheets | yes | 340 × 480 DIP; a panel still too tall shrinks to fit and keeps that size until it closes |
| System Settings | yes (the window too, the title bar is Windows') | 800 × 480 DIP |
| Dialogs (Shut Down…, About This PC, Force Quit) | yes | 460 × 560 DIP |
| Notification banners | yes (the next banner) | 384 × 420 DIP |
| Menu bar, Dock and its labels, app switcher, widgets, Dock previews | no (fixed sizes, as on macOS) | |

When the size changes, an open panel, Settings window or dialog is laid out again in place without taking the focus.
Renders ignore this PC's setting; `AROOT_TEXT_SCALE=1.25` sets it for them (development builds).
