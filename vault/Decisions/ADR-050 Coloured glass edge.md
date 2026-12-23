---
tags: [adr]
status: accepted
date: 2026-12-21
---
# ADR-050 Coloured glass edge

## Context
[[ADR-011 DWM effect graph for glass]], [[ADR-012 Live refraction via screen capture]] and [[ADR-029 Glass that follows its backdrop]] left chromatic dispersion out, because
Apple's glass shows none. Arfa asked for a try of it. It stays a deviation from macOS and from "glass has no colour of
its own" ([[HIG Visual System]] rule 7), so it is a choice, not the look of Aroot.

## Decision
`glass_prism` (Settings > Appearance > *Coloured glass edge*), default **off**. Liquid Glass only. Two parts, both in the
glass shader and only in the lens band along the edge; the middle, where text is, does not change:
- **Dispersion**: blue bends 30 % more than green and red 30 % less (`PRISM`), read in five steps through the spectrum.
  Text, window edges and lines behind the rim get thin coloured fringes; a plain backdrop stays plain.
- **Sheen**: a soft line, 1.7 DIP deep, whose hue drifts from peach over violet to aqua along the outline (`SHEEN` 0.80),
  brightest where the two lights of the rim fall. Measured from the middle of the shape, so glass that pours out of the Dock
  ([[ADR-048 Glass pours out of the Dock]]) has no seam between its two windows.

The menu bar has no edge and gets neither. Contrast themes and Reduce Transparency have no Liquid Glass, so nothing there.

## Rejected
- **Dispersion alone**: nothing to see over a wallpaper, even at 45 %.
- **A spectrum across the rim** (violet outside, red inside): reads as three coloured outlines, not as glass.
- **The full colour wheel along the rim**: its yellow-green looks muddy on dark glass.
- **A moving sheen**: work while nothing happens.

## Consequences
- No timer, no extra pass, no new surface: up to five more texture reads per pixel of the band while it is on, one skipped
  branch while it is off. At rest with a live wallpaper, off and on: 1.1 and 0.9 % GPU, 36 and 37 Mcycles/s (24 s each:
  no difference that can be told from noise).
- `--liquid-render … --prism K --sheen K` renders other strengths, `--pour-render … --prism` the pouring glass.

Related: [[Liquid Glass Analysis]], [[Design Guidelines]], [[Configuration]]
