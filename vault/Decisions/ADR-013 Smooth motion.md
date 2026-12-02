---
tags: [adr]
status: accepted
date: 2026-12-02
---
# ADR-013 Smooth motion

## Context
Arfa: "buat agar Aroot secara overall jauh lebih smooth dan tidak patah patah … docknya juga sekarang masih terlihat
janky". Measured causes:
- **Uneven frames.** The loop ran on a timer at `max_fps=120`. On his 165 Hz panel some frames showed for one
  refresh and some for two, which looks like judder even at a high frame rate.
- **The glass trailed the icons.** Composition commits visual changes (glass size, clip, liquid surface) from the
  dispatcher queue, which only ran at the start of the next frame. The layered icon window updated at once, so while
  the dock magnified, the glass lagged one refresh behind its icons.
- **Slow frames.** A Control Center frame took 5–7 ms of software rendering (the budget at 165 Hz is 6 ms). About
  half of it was the glass chrome (an 18-layer Gaussian shadow and the rim), redrawn every frame. The whole process
  runs under EcoQoS (E-cores at low clock), including while it animates.
- **Motion shape.** The magnification and slides used an exponential chase, whose velocity jumps every time the
  target changes. Panels appeared with a plain 160 ms fade.

## Decision
**Pacing (`ui/motion.rs`)**
- Every animation frame waits for the compositor clock (`DCompositionWaitForCompositorClock`, looked up at run time;
  without it, the old timer).
- `max_fps` is now an even divisor of the refresh rate. 0, the new default, means the display rate. The old default
  of 120 also reads as 0.
- After each frame the message queue is pumped once more, so Composition commits in the same DWM frame as the
  layered windows.

**QoS (changes Safety rule 7)**
- While frames run, the UI thread opts out of EcoQoS (`ThreadPowerThrottling`, HighQoS).
- When they stop it follows the process again: EcoQoS at rest. The loop resets it also when game mode stops the
  frames from outside.
- Nothing runs at rest and nothing animates in game mode, so the idle and in-game costs stay 0.

**Cheaper frames**
- `gfx::draw_glass_as` draws the chrome from a baked 9-slice (corners as-is, edges stretched from one pixel), cached
  per render target.
- It is exact: diffs against the direct drawing are ≤ 2/255.
- Control Center renders went from 5.0 to 2.7 ms (grid) and from 3.0 to 0.9 ms (Wi‑Fi) at 150 %.
- Liquid Glass keeps its copy region and textures while glass resizes every frame (the region only grows, up to
  1.5× + 128 px).

**Springs**
- `motion::Curve::new(duration, bounce)` follows SwiftUI's `Spring(duration:bounce:)`: `smooth`, `snappy`, and a
  Reduce Motion variant that is tighter and doesn't bounce.
- Springs keep their velocity when retargeted (HIG: interruptible).
- Dock:
  - magnification is `smooth(0.16)` per icon;
  - icons appear and leave with `smooth(0.34)`;
  - reorder and drop slides use a spring with bounce 0.08.
- Panels (Control Center, Wi‑Fi, Battery, Calendar):
  - **opening:** the glass and its content bloom out of the status item (scale 0.86 → 1, `snappy(0.42)`) while they
    fade in;
  - **closing:** a 160 ms fade-out, click-through meanwhile.
- Control Center controls:
  - hover highlights fade in (120 ms) and out (280 ms);
  - buttons dip on press (−8 % circles, −3.5 % push buttons) and spring back with a little bounce;
  - module toggles cross-fade their accent;
  - switch knobs travel on a spring with a slight overshoot, and the track colour follows;
  - segmented selections slide;
  - slider levels glide when they change from outside.
- **Liquid Glass knobs while held:**
  - a switch knob grows, stretches and turns into clear glass (the accent shows through);
  - a slider knob lifts into a lens 1.75× wide that magnifies the fill edge under it, with a two-tone rim and a
    darker refraction band.

## Consequences
- 165 Hz needs each frame inside 6 ms. Measured averages:
  - dock magnification (`--dock-bench`, 14 icons, 160 %): 1.4–2.1 ms;
  - Control Center grid: 2.7 ms.
- A busy CPU can still delay a frame. HighQoS while animating keeps us off E-cores for that time.
- **Tools:**
  - `AROOT_PROF=1` logs fps, average and maximum work, and late frames every 2 s while frames run;
  - `--dock-bench` writes `shots\dock-bench.txt`;
  - `AROOT_BENCH=1 --cc-render` logs direct vs cached render times.
- Off-screen PNGs (`--cc-render`) now include `cc-bloom-*`, `cc-press-slider`, `cc-press-switch` and
  `cc-press-module`.
- Related: [[Game and Anti-cheat Safety]] rule 7, [[Event Model]], [[HIG Motion, Input and Accessibility]] §14–15.
