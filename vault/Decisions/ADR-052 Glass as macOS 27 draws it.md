---
tags: [adr]
status: accepted
date: 2026-12-23
---
# ADR-052 Glass as macOS 27 draws it

## Context
Aroot's Liquid Glass ([[ADR-012 Live refraction via screen capture]]) had the right parts and still looked like a blurred pane
with a white edge (Windows Aero). Compared with macOS 27 recipes and frames ([[Liquid Glass Analysis]] §6), five things
were wrong:
1. **The lens looked outside.** A pixel at the rim showed what lies *beyond* the glass. Apple's shows what lies further
   *inside*: the picture folds back on itself along the rim, which is what the eye reads as thickness.
2. **The lens followed the corner radius**, so a menu (12) had next to none. Apple's follows the shorter side.
3. **Almost no colour** (saturation 1.06, then a legibility fill towards grey). Apple's is 1.2 to 1.3.
4. **A white line on two diagonals**, drawn over the glass. Apple's light runs along the top and the bottom, both alike, in
   the backdrop's hue; the vertical sides get a thin dark line.
5. **Control Center was one slab** with flat cards. Since macOS 26 every module is a piece of glass of its own.

## Decision
- **Lens**: `offset = -amount (1 - sqrt(1 - t²)) n`, `t` = 1 at the edge, 0 at `zone` deep. By the shorter side D (DIP):
  menus, panels, cards and widgets min(D/2, 60) over min(D/4, 20); Dock 0.18 D over 0.08 D; module 80 over min(0.225 D, 25).
  Depth and normal come from a shape with rounder corners further in, so small corners leave no crease.
- **Face** (`backdrop::liquid_face_at`, mirrored by `liquid_px`): what is too bright is held back first (`limit`), luma goes
  to black .. white, colour gets stronger, then the fill. Big dark glass is held back more than small.
- **Frost**: glass wider than 64 DIP lays a wide, unbent blur into the middle. Dark glass first loses what is brighter
  than it, light glass what is darker, so text behind it goes before colour does.
- **Light** is in the shader (`rim`): top and bottom, in the hue of the glass. `gfx::draw_glass` adds only the dark side line
  (`side_line`), and the shadow for glass that has one: menus and panels yes; Dock, widgets and modules no.
- **Control Center** (`Tiles`): one window, one copy and one blur of the screen, one pass per module, over a screen dimmed
  10 % that fades out around it. The modules look the same in Light and Dark mode (white labels). Views inside a module
  keep one panel.
- The opaque looks, contrast themes and the DWM fallback keep the panel, the cards and the drawn rim.

## Where it is not macOS
- **Legibility goes first.** macOS lets a dark menu over white become mid grey (about 3.9:1 with white text). Aroot keeps
  4.5:1 for primary labels at every tint, so its glass gets darker there (`LQ_TARGET`).
- Labels lie above the glass in a window of their own: no vibrancy.
- 1x1 modules keep their two-line label, so they are rounded squares and not circles.
- The widget recipe is estimated; Dock and module lens numbers come from the matching AppKit variants.

## Consequences
- Same passes as before for one glass; the shader reads four sharp texels at the rim (was one) and four more for the
  frost. The copied margin gets smaller, because the lens no longer reaches outside.
- Control Center needs one extra pass per module while it is open and something behind it changes.
- `liquid_faces_match_macos` and `lens_follows_the_size_and_looks_inside` hold the measured numbers.
- Check by eye: `aroot --liquid-render <dir> <image...>` also draws a widget, three modules and the whole Control Center.

## Addition: dark widgets measure what is behind them
Seen live on 2026-12-23: over a live wallpaper white widget text was hard to read. The plate is worked out from Windows'
wallpaper, and a live one lies in front of that. Dark widget glass now has the adaptive fill of menus (`LiquidFace.adapt`),
which reads the real backdrop. Light widgets keep the plate alone: their content turns white when an app is in front.
