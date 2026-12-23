---
tags: [adr]
status: experiment, off
date: 2026-12-21
---
# ADR-049 Dock icons in the compositor

## Context
The Dock is drawn in software ([[ADR-003 Software Direct2D]]): while the pointer moves along it, nearly every frame is
painted and sent to its layered window whole. That is about 1.2 ms of one core per frame at 200 %, up to 165 times a
second, and it grows with the scale. macOS lets the window server move layers instead. Windows can do the same: icons as
composition visuals that only change place, size and opacity. That needs a Direct3D device for the pictures, and safety
rule 5 ([[Game and Anti-cheat Safety]]) allows the GPU only for the genie and Liquid Glass.

## Decision
`dock_compositor = true | false`, config file only, **off by default**. An experiment to compare, not the way the Dock is
drawn. On, and while Liquid Glass runs:
- **No device of our own.** The pictures live on Liquid Glass's device ([[ADR-012 Live refraction via screen capture]]).
  Without it (off, a game, Remote Desktop, device lost) the Dock is drawn in software as always.
- **What moves is a visual.** Per icon a placeholder, the baked tile, the highlight or focus ring, badge with progress,
  and the dot; the plate is a nine-grid brush, then separator, drop slot and label. Each picture is uploaded once, both
  tile sizes ahead of time. A frame sets offset, size and opacity, and only those that changed.
- **One description, two painters.** Where everything is in a frame is computed in one place in `ui/dock.rs`; the
  software and the compositor path (`ui/dock/comp.rs`) both read it, so they can't drift apart.
- **Two windows.** The visuals have a click-through window of their own, owned by the Dock's. The Dock's layered window
  stays underneath, nearly empty: it takes the mouse (alpha 1/255), and shows the pill and the bottom edge.
- **Handing over without a gap.** The software picture goes one frame after the visuals are on the screen, and is back
  whole in the frame that ends them: their window goes or moves only after that picture was sent. (When the device
  itself goes, the visuals end first and the software picture follows with the next message.) On another display the visuals stay hidden until they have moved along.
- **Software for the moment** wherever the picture itself is needed: the ghost of a Dock that moves to another display
  ([[ADR-036 Dock on its own display]]), screenshots of the Dock made by Aroot, the liquid edge (`dock_lens`).
- **Game mode releases all of it**, together with Liquid Glass: surfaces, visuals and the window's composition target.
  The window stays, hidden and empty. A lost device takes the same way and comes back with the next one; every
  frame asks the device whether it is still there, since a frame that only moves icons would not notice.

Ruled out: a composition device that turns each icon's window into a surface (a window per icon), a software (WARP)
device (the compositor would copy its pictures to the GPU, and it runs threads of its own), and
`LoadedImageSurface` (decodes files, and makes a device by itself).

## Measured
`--dock-bench`, 14 icons, 48 pt, magnification 1.75, development build, median per frame of tick + drawing + push or
commit. Windows are never shown.

| | software | compositor |
|---|---|---|
| Pointer along the Dock, 100 % | 0.70 ms, 2.5 M cycles | 0.17 ms, 0.8 M cycles |
| Pointer along the Dock, 200 % | 1.17 ms, 5.0 M cycles | 0.20 ms, 0.9 M cycles |
| One icon hopping, 100 % | 0.40 ms, 1.3 M cycles | 0.19 ms, 0.9 M cycles |
| One icon hopping, 200 % | 0.54 ms, 1.6 M cycles | 0.14 ms, 0.8 M cycles |

Taking over (visuals made, about 30 pictures uploaded) costs 2 to 4 ms once. The slow frames of a sweep are the ones
where the pointer reaches the next icon: its label is baked (about 2 ms on either path) and, for the compositor,
uploaded and committed too, so the worst one is 6 to 9 ms against 3 to 5 ms in software.

The two pictures are the same to the eye: `--dock-comp-render` reads the visuals back and compares them with the software
frame in seven states, dark and light, at 100 % and 200 %; at most 0.07 % of the pixels differ by more than 8 of 255 (edges of dots).

**Not in these numbers:** what Windows' own compositor and the GPU spend on blending the visuals. That needs a visible
window.

## Consequences
- Rule 5 and ADR-003 stand. Making this the default would change both, and needs what is missing here: the total cost
  with a visible Dock (ours + dwm.exe + GPU, on battery too), latency next to the software path, and a week of daily use.
- The layered window and the visuals are two things on the screen, not one update: for one frame both show the Dock, so
  its shadow and half-transparent parts are a little stronger at the hand-over.
- About 0.26 MB of video memory per icon at 200 %, on top of the baked tiles.
- With `liquid_glass=false` the option does nothing.

Related: [[ADR-003 Software Direct2D]], [[ADR-012 Live refraction via screen capture]],
[[Game and Anti-cheat Safety]], [[Configuration]]
