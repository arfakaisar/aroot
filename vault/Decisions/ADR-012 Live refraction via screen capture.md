---
tags: [adr]
status: accepted
date: 2026-12-02
---
# ADR-012 Live refraction via screen capture

## Context
Arfa about the DWM glass from [[ADR-011 DWM effect graph for glass]]: "aku sangat tidak suka … bahkan ini tidak seperti
liquidglass. tolong buat benar benar seperti liquid glass 1:1 tapi dengan cost performa seminimal mungkin". When asked,
he chose real refraction and added: "Aroot harus self sufficient … tidak apa apa performa nambah dikit costnya".

DWM cannot produce Liquid Glass ([[Liquid Glass Analysis]] §3):
- its backdrop is always heavily blurred;
- the backdrop cannot be displaced, so there is no refraction.

Those two are exactly what makes Liquid Glass look like glass: a clear centre, and content around the shape bending
into its rim.

## Decision
Aroot reads the screen under its glass itself and renders the material with a small shader (`ui/liquid.rs`). This
breaks Safety rule 5 ("no GPU"), so the rule gets an exception under the conditions below.

**Capture**
- One Windows.Graphics.Capture session per monitor that shows glass. It runs only while some glass is visible.
- No border and no cursor in the capture. Borderless access is allowed for desktop apps without a prompt (tested on
  26200).
- Frames go to the UI thread's dispatcher queue.

**Self-exclusion**
- Every glass host, the content windows it owns, and the genie overlays get `WDA_EXCLUDEFROMCAPTURE`, so the glass
  never sees itself (tested: a layered window is excluded).
- Side effect: other apps' screen captures (Snipping Tool, OBS, screen sharing) do not show Aroot's glass windows.
- `aroot --screenshot` lifts the exclusion for two DWM frames and saves the screen *with* the glass
  (`shots\screen.png`). Capture frames are dropped meanwhile.

**Work only on change**
- Windows sends a frame only when the monitor changed, and reports which rectangles changed (`DirtyRegionMode`).
- A surface re-renders only when a changed rectangle touches the area it samples (the glass plus its refraction and
  blur margin), or when the glass moves or changes style.
- Changes that lie entirely inside our own windows are ignored. Without this, our own redraw comes back as a "change"
  and loops forever (measured: 55 frames/s).
- After 1.5 s (and at least 8 frames) that touched no glass, the session slows to 4 frames/s; the first change under
  glass restores full rate (2026-12-03: was 8 frames, which rebuilt the 3-buffer pool on every short pause).
- Hidden glass is not rendered (window not visible = no hit, rendered when it shows). A host at opacity 0 frees its
  scratch textures (the region copy with mips + one blur texture: the vertical pass writes back into the copy's
  blurred mip level, which the glass reads). When no visible glass is left on a monitor the session, held frame and pool close; one still
  copy of the last frame stays so glass that reappears renders at once.
- Device lost: rendering stops, the engine shuts down (DWM glass takes over) and the app restarts it like a display
  change (`WM_APP_LIQUID_LOST`); a second loss within 10 s stays on DWM glass until the next display change. Full rate is config `liquid_fps`, default 30, range 15–60.

**Render**
- Copy the sampled region of the frame (padded to 64 px).
- Mip level L, then a separable Gaussian at 1/2^L size.
- One pass into the host's `CompositionDrawingSurface`:
  - Kyant edge displacement, `amount·(1−√(1−t²))` along the normal of a rounded rect with 1.5× radius;
  - Apple's face matrix and fill (`backdrop::face`);
  - bevel light `|n·L|` from two diagonals.
- The squircle clip, the 1 DIP rim, the contour and the shadow stay as they were.

**Optics per look (DIP: blur σ / edge zone / bend)**

| Look | Blur σ | Edge zone | Bend |
|---|---|---|---|
| Dock (clear) | 1.5 | 18 | 44 |
| Menus and panels | 6 | 16 | 44 |
| Spotlight / alerts | 8 | 20 | 54 |
| Glass bar | 6 | 5 | 8 |

**Safety**
- Game mode calls `liquid::shutdown()`: every session is closed, the D3D device is dropped and all exclusions are
  cleared. The genie's device rule is unchanged.
- No handles to other processes, no hooks, no injection. The capture is the documented Windows API, used the way
  screen recorders use it.
- At rest Windows sends no frames, so CPU and GPU are 0.

**Fallbacks.** When capture is unsupported or the device is lost, Aroot uses the DWM glass ([[ADR-011 DWM effect graph for glass]]).
Capture needs Windows 11 24H2 (dirty regions + a minimum update interval): without them every frame would count as
changed and our own redraws would feed the next frame, so older builds get the DWM glass from the start (tested once on
a capture session that is never started). A device lost once restarts the renderer (`WM_APP_LIQUID_LOST`, wParam 0);
lost again within 10 s, the hosts only recover onto the DWM glass with its tint (wParam 1), no restart loop.
With `liquid_glass=false` it uses the DWM glass permanently. Reduce Transparency, contrast themes
and battery saver keep the solid surfaces.

## Measured (i7-14700HX + iGPU path, 2560×1600)
- Static screen: 0 frames, 0 CPU.
- Busy screen with the first build (no own-change filter, uncapped): DWM 3D ≈ 26 %, Aroot ≈ 8 % of a core. That
  is the cost the filter, the 30 fps cap and the throttle are there to remove.
- Screen with a few changes away from the glass: 9 frames / 5 s, 0 renders, DWM 3D 0.4 %, Aroot 3 ms CPU / s.
- `--liquid-bench`, a 35 fps animation behind a dock-size glass:
  - under the glass: ~17 frames/s, all rendered, Aroot ≈ 2.8 % of a core (measured before the view cache), DWM 3D
    ≈ 1 %;
  - away from the glass: 4 frames/s, almost no renders;
  - still: 0.
- Gotchas:
  - The frame pool needs **3 buffers**. We keep the newest frame, and with 2 buffers Windows delivered only
    ~4 frames/s.
  - `MinUpdateInterval` can't be changed on a running session, so the throttle starts a new session.

> [!todo] Measure while Wallpaper Engine animates behind the visible dock, and while a video plays under it. See
> [[Testing Checklist]].

## Rejected
- **Staying DWM-only.** It can never look like Liquid Glass (no refraction, fixed heavy blur). Kept as the fallback.
- **The Magnification API as a sharp backdrop.** It needs a timer to refresh, so it would do idle work.
- **Capturing each window behind the glass separately.** One copy per window, and the z-order has to be composed by
  hand.
- **Chromatic dispersion.** Apple does not use it.
