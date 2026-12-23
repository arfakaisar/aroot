---
tags: [adr]
status: accepted
date: 2026-12-21
---
# ADR-048 Glass pours out of the Dock

## Context
A Dock icon's menu, its window previews and a folder's stack only faded in above the Dock. With Liquid Glass
([[ADR-012 Live refraction via screen capture]]) both are the same material, so they can be the same liquid. macOS does not do this: there the
menu of a Dock icon fades. It is an adaptation of ours, with a switch.

## Decision
`glass_pour` (Settings > Desktop & Dock > *Pour menus out of the Dock*), default on.
- **The motion** (`ui/pour.rs`, no timer of its own): the glass rises out of the plate as a drop under the icon, spreads
  into the popup's shape in 84 ms, hangs on by a neck, parts from it at about 120 ms and is still at 170 ms. The content
  is fully there at 90 ms, as with the fade before. Closing: the content goes in 60 ms, the neck forms again and the glass
  is back in the plate after 150 ms (the fade took 160). Opening and closing turn round from where they are.
- **One liquid, two windows**: the popup's own glass window shows what lies over the popup's place, a second one what
  lies between that and the plate. Both draw the same distance field, so there is no seam. The second one is directly
  behind the Dock's icons: the neck goes behind them, never over them. It is click-through and on the screen only while
  something pours (`app/pour_glue.rs`).
- **The shape** (`liquid::Pour`, a branch of the glass shader): popup and plate melt into each other directly only while
  the drop still stands in the plate (its soft foot); later that would be a web as wide as the menu. A capsule between them melts into both; thinner than nothing it parts and its two
  cones draw back.
- **The outline**: while it pours the shader draws rim light and contour itself and hands them over to the software
  chrome as the content appears. The Dock's rim light fades out where the liquid crosses it (`Run::mouth` follows the shader's
  field along the plate's edge: change both together).
- **Only where it is right**: Liquid Glass on, no Reduce Motion, Reduce Transparency or contrast theme, no game mode, the
  Dock in its place, 3 to 80 DIP between the two. Everywhere else the popups fade as before. If the Dock leaves or the
  glass stops half way, the popup is in its place (or gone) at once; the same when a game, Mission Control, a full-screen app or the lock screen comes. A smart Dock stays until the glass is back in it.
- **One at a time**: a menu opening over a preview card ends the card's pour. A card that goes on to the next icon moves
  as before, without a new neck.

## Consequences
- No hook, timer or process access, and no GPU work besides Liquid Glass's own: two small passes a frame for up to 170 ms.
- One more window, made with the first pour.
- `--pour-render <dir>` writes the sequence as pictures, through the live shader and motion, without a window.

Related: [[Smart Dock]], [[Design Guidelines]], [[Configuration]]
