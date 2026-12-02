---
tags: [adr]
status: accepted
date: 2026-11-29
---
# ADR-001 Composition blur

## Context
The DWM accent policy (`SetWindowCompositionAttribute`, acrylic) ignores the window region (`SetWindowRgn`), so
blurred glass always had **square corners** sticking out behind the rounded glass. DWM's own rounded corners
(`DWMWCP_ROUND`) have a fixed ~8 px radius — far smaller than the dock's.

## Decision
Use Windows.UI.Composition: a `SpriteVisual` with `CreateHostBackdropBrush()` on a `DesktopWindowTarget`, clipped by
a `CompositionRoundedRectangleGeometry` whose rect/radius exactly match the Direct2D glass. Keep the accent policy
only as a fallback.

## Consequences
- Pixel-clean antialiased corners at any radius; the blur still runs inside DWM, not in our process.
- Needs `WS_EX_NOREDIRECTIONBITMAP` + `DWMWA_USE_HOSTBACKDROPBRUSH` and a dispatcher queue on the UI thread.
- Every glass surface becomes a two-window pair (blur bg + layered fg). See [[Rendering and Glass]].
