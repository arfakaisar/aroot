---
tags: [adr]
status: accepted
date: 2026-12-02
---
# ADR-011 DWM effect graph for glass

## Context
Until now, the glass was DWM's plain `HostBackdropBrush` with a flat white/black tint drawn in software on top,
plus a top sheen, a bottom caustic and lens strokes. Apple's Liquid Glass is built differently:
- the face *remaps* the backdrop's luminance and keeps its colour;
- the rim is a crisp 1 pt line;
- refraction happens only in an edge band.

See [[Liquid Glass Analysis]].

## Decision
**1. Effect graph.** Every glass host gets one Windows.UI.Composition effect graph, compiled and run inside DWM:

`Top(Over(ColorMatrix_face(B), AlphaMask(ColorMatrix_edge(B), ringMask)), Flood(fill))`

- B is the single `HostBackdropBrush` sample.
- The face matrix is Apple's recipe: `black + (white − black)·Y + sat·(c − Y)`, Rec.709 luma.
- Looks: regular light / regular dark / clear.
- The ring mask is a `CompositionVisualSurface` of stroked `ShapeVisual`s, so our process needs no GPU device.
- The three effect factories are built once and rebuilt after a DWM reset.

**2. Squircle clip.** The blur is clipped with a `CompositionPath` built from the same squircle outline as
`draw_glass`. The path comes from a software D2D factory.

**3. Software layer** (`draw_glass_as`) keeps only:
- a baked 1 DIP two-light rim;
- a 0.75 DIP contour;
- a Gaussian shadow.

**4. Dock liquid edge.** The dock gets a wallpaper-refraction edge (`ui/lens.rs`, config `dock_lens`).
- The band is baked on a worker thread from the wallpaper image, only when the wallpaper, the dock size or the
  scale changes.
- It is shown only while nothing but the wallpaper is under the dock, based on event-driven overlap checks.
- It switches itself off for live wallpapers (Wallpaper Engine), solid colours, Reduce Transparency, contrast
  themes and game mode.

## Safety review ([[Game and Anti-cheat Safety]])
- **No GPU work in our process.** After compiling the graphs, only `dcomp.dll` is loaded; there is no d3d11,
  dxgi or d2d1 device. All per-pixel work happens in DWM.
- **Idle cost.** A static graph costs nothing at idle: DWM recomposes only what changes.
  - Measured: our process used 0.000 s of CPU per 10 s.
  - While content moves behind the glass, DWM runs two 5×4 matrices and a mask on top of the blur it already
    does. There is still only one backdrop sample per host.
- **Lens.** The lens bake runs on the CPU in 25–100 ms, once per change. Overlap checks run only on window
  events and never poll.

## Rejected
- **Live refraction of moving content.** It needs screen capture plus a GPU shader in our process, and the glass
  would disappear from screenshots.
- **`DisplacementMap` / `Transform2D` on the backdrop.** DWM does not support them.
- **`TryCreateBlurredWallpaperBackdropBrush` for the bar.** It shows the system wallpaper image, which is wrong
  when Wallpaper Engine runs.
- **Chromatic dispersion.** Apple does not use it. (Since 2026-12-21 a choice, off by default: [[ADR-050 Coloured glass edge]].)
