---
tags: [adr]
status: accepted
date: 2026-12-19
---
# ADR-029 Glass that follows its backdrop

Builds on [[ADR-012 Live refraction via screen capture]]. Chromatic dispersion stays out (ADR-011, ADR-012; a choice since [[ADR-050 Coloured glass edge]]).

## Context
- On macOS small glass (menu bar, Dock, widgets) turns light or dark with what is behind it; ours kept the theme.
- On frames where Windows reports the whole monitor as changed, the glass read a fingerprint back from the GPU and
  **waited** for it on the UI thread.
- Light glass over a white window nearly vanished (the Dock above all), and dark text behind a menu stayed a clear
  grey smudge.
- `D3D11CreateDevice(None, …)` takes the first adapter Windows lists: on a laptop with two GPUs that can be the
  discrete one, which then never sleeps.
- A display in advanced colour mode (HDR) was captured as if it were SDR.
- After an unlock a capture can have ended or hold a black frame, with no event that draws the glass again.

## Decision
### Readings without waiting (`ui/liquid/probe.rs`)
Each glass has at most two readings under way: a few KB of a coarse mip copied to a staging texture, mapped with
`DO_NOT_WAIT` on a later frame or a one-shot 10 ms timer. One reading gives a hash (did anything change) and the mean
luma under the glass. On full-monitor dirty frames a glass draws every frame while its content changes; after three
equal readings it only reads, and draws when one differs (one frame later than before, without the stall). Nothing
is read when nothing changes.

### Light or dark (`ui/liquid/tone.rs`)
Opt-in per host (`GlassHost::set_adaptive`), small glass only; menus, panels and Spotlight keep the theme and the
adaptive fill.
- Mean encoded luma behind the glass. Light mode: dark below 0.34, light again above 0.46. Dark mode: light above
  0.66, dark again below 0.54. Between the two it keeps what it has.
- The backdrop must stay that way 250 ms (video cuts, windows dragged across); then a 0.3 s fade of the face, light
  and shade. The first reading applies at once, as does any change while the glass is hidden.
- The owner draws its text and icons for `GlassHost::is_dark()`, and again on `WM_APP_GLASS_TONE` (sent at the middle
  of the fade).

### Edge and bright backdrops (shader)
Numbers and what was rejected: [[Liquid Glass Analysis]] §5.4.

### Which GPU (`ui/liquid/adapter.rs`)
The adapter that drives the primary monitor (it is awake anyway, and no frame crosses GPUs), else minimum power,
else the system's default. The genie uses the same choice. A display change or a lost device restarts the renderer,
which chooses again. With an external primary monitor on the discrete GPU, that GPU renders; undocked, the
integrated one does. Glass on a second monitor of the other GPU works, with a copy across by Windows.

### Advanced colour displays
Only there: half-float frames, divided by the display's SDR white level and sRGB-encoded into the same copy as
before (`sdr` in the shader); highlights above SDR white are clipped. The level is read when a capture is made and
when its session restarts (moving the SDR brightness slider sends no event). SDR displays are untouched.

### Coming back
- Unlock: the lock screen in front is seen in the foreground event that arrives anyway (process name, no handle); the
  next window in front re-arms the captures (`app/glass_glue.rs`, `liquid::rearm`), or the hosts in the DWM fallback.
- DWM restart (`WM_DWMCOMPOSITIONCHANGED`): the same relayout as a display change, which rebuilds every host.
- Resume from sleep already did that. Recovering a host now also asks DWM for the host backdrop again.
- Nothing in game mode: leaving it rebuilds the glass.

## Not done: vibrancy
On macOS labels on glass blend with the backdrop pixel by pixel. Our content is a software layered window above the
glass, and DWM can only alpha-blend it. Translucent black or white labels already take the plate's hue, which is most
of the visible effect. The rest needs the text as a mask on the GPU, drawn in the glass pass: every label change
would become a texture upload and a GPU render, and the software text path (ADR-003) would exist twice. Not worth it.

## Consequences
- No extra work at rest: every timer is one-shot and only set after a frame changed something.
- Glass that adapts costs one small copy per render on a new frame.
- Not measured live yet: GPU time of the new shader, HDR on a real display, the fade on screen.
