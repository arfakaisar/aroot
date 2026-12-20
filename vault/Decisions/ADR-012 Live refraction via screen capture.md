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
  change (`WM_APP_LIQUID_LOST`); a second loss within 10 s stays on DWM glass until the next display change. Full rate was config `liquid_fps`, default 30, range 15–60; since the motion amendment below it is the display's refresh, at most `glass_fps` (default 60).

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

## Amendment (2026-12-13): a dragged desktop widget
*Superseded the same day by the amendment below.* Desktop widgets kept DWM's glass and went live only while dragged.

## Amendment (2026-12-13): desktop widgets join the live glass
Every desktop widget's glass is a liquid surface (`GlassHost::new_under` → `liquid::set_under`), so widgets are
Liquid Glass plates like on macOS 27. They lie under every other window, which the capture shows in their place, so
desktop glass ("under" surfaces) follows extra rules in `liquid.rs`:
- **Covered = no work.** A change near a widget first checks whether another app's visible window lies over it
  (`covered`: walks the windows above it; our own, cloaked, minimised and click-through layered ones don't count).
  Covered: no render, the last picture stays, and it doesn't count as visible glass, so a monitor where all glass is
  covered (a maximised or full-screen app, the dock hidden) gives back its capture session. The widgets' foreground
  and move-end events (`desk::foreground` / `desk::refresh`, already there) look again (`GlassHost::shown`).
- **Fps cap** *(superseded by the motion amendment below)*. A widget renders at most every `UNDER_FRAME` (100 ms, 10 fps) for changes behind it; a change sooner
  renders once that time is over (one one-shot thread timer, no repeating timer). A still wallpaper sends no
  changes: 0 renders, 0 CPU.
- **No full rate for widgets** *(superseded below)*. Widget renders don't hold the capture at `liquid_fps`: with only widgets seeing
  changes (Wallpaper Engine) the session drops to its slow rate after 1.5 s, and that slow rate is 10 fps while
  widget glass keeps seeing changes (4 fps otherwise, as before).
- Placing (drag) renders at once, uncapped: a dragged widget follows the pointer. Its glass bends the wallpaper only
  (the other widgets are excluded from capture like all our glass).
- Game mode hides the widgets and shuts the renderer down, as before. Liquid Glass off = DWM's glass.

## Amendment (2026-12-13): the glass follows the screen at the display's refresh
Arfa (animated Wallpaper Engine scene): "the background under the glass has a much lower frame rate than the real
one". The 30 fps session cap, the 10 fps widget cap (`UNDER_FRAME`) and widgets not holding the capture at full rate
made the refracted copy stutter next to the real wallpaper.
- **Rate = the display's.** Each capture session's interval is that monitor's refresh rate (`EnumDisplaySettingsW`),
  at most `glass_fps` (config, 15–60, default 60; the old key `liquid_fps`, default 30, is ignored). A 75 Hz or
  165 Hz panel gets 60.
- **Widgets like any glass.** Desktop glass renders every frame that changes what it shows and holds the capture at
  full rate while it does, so an animated wallpaper under a widget is followed frame for frame.
- **Unchanged:** a static screen sends no frames (0 renders); changes away from all glass drop the session to 4/s
  after 1.5 s; hidden glass and glass a window wholly covers render nothing and hold no capture; game mode shuts the
  renderer down. "Covered" now means one window over the *whole* widget: a widget half under a window stays live.
- **Measured** (`--liquid-bench`, this laptop, 28 logical threads, primary 60 Hz; our own window animating a
  gradient at ~50 paints/s under a Dock-like plate and a widget's glass, 6 s each; GPU = the process's
  "GPU Engine" counters, 1 s samples):

  | Phase | Frames | Renders | Process CPU | GPU (process) |
  |---|---|---|---|---|
  | smooth, animating under both glasses | 310 (≈52/s, the source's rate) | 593 (both glasses every frame) | 328 ms = 5.5 % of one core = **0.20 %** of the machine | ≈0.59 % |
  | saver (the old 30 fps + 10 fps widget caps) | 163 | 214 | 219 ms = 3.6 % of a core = 0.13 % | ≈0.57 % |
  | smooth, animating away from the glass | 310 | 120 | 3.4 % of a core = 0.12 % | ≈0.40 % |
  | smooth, still (only Arfa's own live desktop behind) | 186 | 81 | 2.7 % of a core = 0.10 % | ≈0.30 % |

  Full rate costs about +0.07 % of the machine (+1.9 % of one core) and ≈0.03–0.06 ms of GPU per glass render
  (≈+0.3 % GPU over the still phase for ≈99 renders/s). Far under the 2 % budget, so there is **no
  `glass_motion` setting**: smooth always. The saver path stays in `liquid.rs` (`set_motion(false)`) only so the
  bench can compare against the old rates.

## Amendment (2026-12-17): display cadence up to 90 Hz, early full rate, blurred copy reused
- **Rate.** `glass_fps` now goes up to 90 (default 90; config v9 moves the old default 60 to 90). A monitor at or
  under the cap gets its own refresh (75 Hz → 75, so the refracted copy no longer steps 60-in-75 next to the real
  content). A faster one gets a whole fraction of its refresh, so every glass frame lands on a display frame:
  165 Hz → 82.5, 144 → 72, 120 → 60. A fraction far below the cap is not taken (75 Hz with `glass_fps=60` stays 60,
  not 37.5). Cost scales with the ADR's measurement: about +0.02 % of the machine for 75 instead of 60.
- **Early full rate.** A window starting to move (`EVENT_SYSTEM_MOVESIZESTART`) or a foreground change calls
  `liquid::hurry()`: captures that had slowed to 4 frames/s go back to full rate at once instead of up to 250 ms
  later, when their next slow frame first showed the window. The same WinEvent hooks as before; nothing in game mode.
- **Blurred copy reused.** A glass that only moves or resizes while the held frame stays the same (Dock
  magnification, a panel blooming open, Spotlight's morph) runs the glass pass alone; the region copy, its mips and
  both blur passes run only for a new frame, a new blur, or an area outside the last copy. A fingerprint read or a
  hidden glass drops the copy.
- **Interactive light and merged shapes.** The pointer over a panel's glass re-renders that glass (the glass pass
  alone, at most one per timer step, only while the light changes); two shapes can share one glass (Spotlight).
  The surface of a hidden glass is kept 2 s, then freed. Still GPU work only for visible glass, never in game mode.

## Amendment (2026-12-19)
The fingerprint read that made the UI thread wait for the GPU is gone, the device is created on the GPU that drives the
display, and HDR displays are captured in half floats: [[ADR-029 Glass that follows its backdrop]].
