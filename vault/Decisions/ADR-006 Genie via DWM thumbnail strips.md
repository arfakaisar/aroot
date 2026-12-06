---
tags: [adr]
status: accepted (revised 2026-11-29, updated 2026-11-30)
date: 2026-11-29
---
# ADR-006 Genie: snapshot + GPU mesh warp (CPU fallback)

> **Status / file name.** The file keeps its old name ("DWM thumbnail strips") so existing links work; that first
> design was replaced on 2026-11-29 (see Context). Current design: snapshot + mesh warp on the GPU, CPU warp as
> the fallback. The 2026-11-30 robustness pass is at the end.

## Context
The genie needs the window's image, warped per row, for ~0.45 s.

**First version (replaced):** 96 DWM thumbnails, one per horizontal strip, each with its own destination rect
per frame. In use it looked blocky and glitchy:
- every strip is a rectangle, so the curved edges were stair steps;
- 96 separate `DwmUpdateThumbnailProperties` calls per frame are not atomic, so strips of different
  frames were composed together (tearing between strips);
- integer rects made strips jitter and leave hairline gaps;
- frames were paced by a timer, not the display.

## Decision
- **Capture once.** On `EVENT_SYSTEM_MINIMIZESTART` the window is already gone, but DWM keeps its last frame.
  A single DWM thumbnail of it is shown at the window's own place (topmost, color-keyed overlay; it looks exactly like
  the window), one `DwmFlush`, then that screen area is read back with `BitBlt` (~30–55 ms). Cropped to the visible
  frame (`DWMWA_EXTENDED_FRAME_BOUNDS`, cached while the window was visible) with antialiased Win11 corners.
- **No blink on minimize.** With the system animation off, the window vanishes at once; showing the capture view only
  after the event (new window → DWM waits for its first paint) left a 10–40 ms hole where the desktop blinked through.
  So the capture view is **prepared** for the active window: shown (fully transparent, thumbnail hidden) directly
  below it in z-order, re-placed on focus/location changes. The minimize event hook itself flips the thumbnail
  visible (one DWM call, no message hop): it takes the window's place in the next composition (~0.5 ms after the
  event). The first warp frame starts at p = 0, identical to the capture view, and replaces it one frame later.
  The hook also lifts the view to the top (Windows activates the next window at once, which would cover it) and
  locks it: the activation fires location events that are handled *before* the minimize event, and re-preparing for
  the new active window at that moment hid the view again (the "sometimes blinks" bug).
- **True alpha (translucent apps).** The capture is no longer a screen read (that baked the wallpaper behind a
  translucent Terminal into the genie). The window's thumbnail is drawn twice in an off-screen window, over black
  and over white side by side, and read back with `PrintWindow(PW_RENDERFULLCONTENT)`, which includes DWM thumbnails
  even off-screen. Difference matting: `alpha = 255 − (white − black)`, premultiplied color = the black composite.
  ~25–35 ms. If the thumbnail shows nothing, the old screen read is the fallback.
- **Opaque vs translucent.** Each active window is classified once (small matte of its thumbnail). Opaque windows
  with a known frame are captured by reading the screen under the capture view (~25 ms, fastest for big windows);
  translucent ones use the matte.
- **See-through apps at their own opacity (replaces the pointer pre-capture below).** DWM thumbnails don't reproduce
  in-app acrylic reliably (sometimes translucent, sometimes a solid grey, alpha 1.0), and a screen read takes the
  wallpaper along. Each window gets a `Look`: `Opaque` (screen read), `Alpha` (real alpha in its thumbnail → matte), or
  `Keyed(o)` when the app tells its opacity (layered-window alpha, or Windows Terminal's `opacity` / `useAcrylic` in
  settings.json): matte, then its background colour (dominant colour of the window and of its tab row) becomes
  see-through at `o`, text and tabs stay solid. A see-through window is never read from the screen.
- **Real acrylic under see-through apps.** For `Keyed` windows the GPU window also gets a Windows.UI.Composition
  layer (below the DirectComposition content): a `HostBackdropBrush` sprite (the system acrylic blur of whatever is
  behind *now*) with a geometric clip whose `CompositionPath` is rebuilt every frame from the genie outline (an
  `ID2D1PathGeometry` exposed through `IGeometrySource2D`). (A mask brush can't take a backdrop brush as its source.)
- **No blink while the GPU window appears.** The capture view mirrors the *live* window, and Chromium (Opera GX)
  repaints it blank shortly after minimizing, so holding it longer made the blink worse. Now it is dropped right after
  the GPU window (our fixed snapshot) is shown and two DWM frames have passed.
- *(superseded)* **Acrylic goes grey when inactive.** Windows' in-app acrylic (Terminal) falls back to a solid grey as soon as the
  window loses focus, and minimizing takes the focus away, so even the matte comes out grey. For translucent active
  windows a light timer (70 ms, only while such a window is active) watches the pointer; entering the caption-button
  area or the app's dock icon takes a snapshot *while it is still active*, and the minimize uses it (< 4 s old).
- **Render on the GPU (2026-11-29, v3).** The CPU warp (3–15 ms a frame) couldn't hold 165 Hz for big windows. Now:
  Direct3D 11 texture with a GPU mip chain, the genie as a triangle strip (one vertex pair per source-row sample),
  anisotropic filtering, 4x MSAA edges, a DirectComposition swap chain paced by its frame-latency waitable. Measured
  70–78 frames per animation at 6.0 ms average on a 165 Hz display. While Liquid Glass runs, the genie draws with
  Liquid's D3D11 device (2026-12-03: ready in 4 ms instead of 14, ~38 MB per animation instead of ~70, no second set
  of driver threads); it drops a renderer built on an older Liquid device (generation counter). Without Liquid it
  builds its own device on a worker thread while the window is captured. Either is released 8 s after the last
  animation and whenever a game starts. Shaders are precompiled (`scripts/build-shaders.py`, DXBC in
  `src/ui/shaders/`, runtime compile only if the source hash differs). The CPU warp stays as the fallback.
- **Warp on the CPU (fallback).** Every screen row maps to a source row (inverse of the genie curve, 256 samples interpolated)
  and a horizontal span. Pixels are sampled bilinearly from a mipmap chain, trilinear between levels, so squeezed rows
  don't shimmer. Edge pixels get fractional coverage (antialiasing). Rows are split across up to 8 cores by one set of
  worker threads per animation (not new threads per frame).
- **Present** (CPU fallback) through a per-pixel-alpha layered window (`UpdateLayeredWindowIndirect`, dirty area
  only), just below the dock's icon layer. While the genie runs, the frame loop waits on the GPU swap chain's
  waitable (or `DwmFlush` on the CPU path) instead of the timer.
- **Restore** uses the same snapshot (cached while the window stays minimized, max 6 / 48 MB, dropped when the window
  comes back). Without one, the minimized window is matted off-screen at click time (2026-11-30); only if that
  fails does one DWM thumbnail zoom between window and icon.
- The capture wait counts as the animation's first frames (its easing starts flat), so there is no visible pause.
- Windows' own minimize/restore zoom is off (`SPI_SETANIMATION`, flags `0` = this session only), restored on exit,
  on "Genie Effect" off and from the panic hook.

## Robustness pass (2026-11-30)
- **Multi-monitor.** The overlay covers the window and the icon, clipped to *their* monitors (window's + dock's)
  and the virtual screen, instead of the primary monitor only (windows on a second monitor used to vanish and the
  genie slid in from the primary's edge). It still never covers a whole monitor: for each monitor it would cover,
  one edge row is left out (`ABN_FULLSCREENAPP`). If the icon is above the window (monitor below the dock) the top
  edge leads. Corner radius comes from the window's own monitor and its DPI; maximized (or restore-to-maximized)
  windows get square corners on any monitor.
- **Click-through GPU overlay.** `WS_EX_TRANSPARENT` only makes a top-level window click-through together with
  `WS_EX_LAYERED`; the GPU window had no `WS_EX_LAYERED`, so clicks during the animation were swallowed. Now
  `WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT` with `SetLayeredWindowAttributes(LWA_ALPHA, 255)`.
  Tested on Win11 26200 with a standalone experiment: DirectComposition content, a Windows.UI.Composition sprite
  and a `HostBackdropBrush` all render on it exactly as on the old window, and `WindowFromPoint` passes through
  (the old style was hit). Belt and braces: `WM_NCHITTEST` → `HTTRANSPARENT` for genie windows.
- **Bursts (Win+M, "Hide Others").** Minimize events closer than 150 ms (message time) while a genie of the burst
  already plays: no capture (30–55 ms each on the UI thread) and no cancelled animation; those windows just go.
- **Restore without a snapshot** (minimized in a burst, before Aroot started, or snapshot dropped): DWM's last
  frame of the minimized window is matted off-screen at click time (~25–35 ms, never shown on screen), so it
  still pours out as a real genie. Only if that renders nothing does the single-thumbnail zoom play.
- **Turn around.** Clicking the icon while the window still pours in reverses the running genie from its current
  shape (same snapshot, same GPU frame). Clicking again during a restore is ignored (it used to pop the window and
  play the zoom over it). A restore that landed and only lingers no longer blocks a new minimize of that window.
- **Window restored elsewhere** (Alt+Tab, taskbar) while its genie hasn't landed: the animation is dropped at once.
  A window closed during its restore genie ends it without activation.
- **Snapshot memory.** Captures above 3840×2160 pixels are shrunk (box halving + bilinear) before caching; the
  newest snapshot is never evicted (a single 5K/6K window used to evict itself → blink + zoom fallback).
- **Frame trimming.** Only when the frame is unknown, only the window's *invisible resize border* width (from its
  style and monitor DPI), and only when left, right and bottom all show the border pattern. Never with a real
  DWM frame; frameless windows (no thick frame / caption) never. A frameless opaque window with a known frame is
  read from the screen like any other.
- **Classification.** The app's own opacity (layered alpha; Windows Terminal settings) is read every time;
  Terminal's settings.json is parsed with a small tolerant JSON reader (comments, trailing commas): default
  profile, then `profiles.defaults`; `opacity`, `useAcrylic`, legacy `acrylicOpacity`; `unfocusedAppearance` is
  ignored; re-read when the file changes. The matte test (real alpha?) is redone when the window's style or size
  changes, or after 30 s.
- **GPU failures.** A failed draw (device removed) drops the device and the running animation continues on the CPU
  warp at the same place; a failed `begin` drops it too (CPU for this animation). Rebuilt next time; after 3
  failures the GPU is skipped until the device is next released. A failed `begin` never leaves the acrylic
  layer visible.
- **Memory between animations.** `end()` clears the D3D pipeline state and flushes, so the MSAA target and the
  snapshot texture are really freed. MSAA by area (2026-12-05): 4x up to 3840×1600 px, 2x up to 3840×2400 (a maximized
  4K window: ~66 MB instead of ~133 MB), none above. Textures over 8192 px a side use the CPU warp. The device
  itself is released 8 s after the last animation **and 8 s after any prewarm** that led to none.
- **Game mode.** Entering it ends the genie without activating any window (a restore no longer pops in front of
  the game) and drops all snapshots; minimize/restore events during it drop that window's snapshot too.
  `ABN_FULLSCREENAPP` during a genie is no longer thrown away: a foreground window that covers its monitor
  counts at once, anything else is re-checked 300 ms after the animation.
- **Pacing.** The frame wait is capped at one display refresh + 2 ms (was 50 ms), so a hidden overlay or a
  sleeping display never stalls the UI thread; the CPU path pushes an empty first frame for a restore that starts
  invisible (no stale picture from the previous animation).

## See-through apps, seamless (2026-11-30, evening)
Arfa: minimizing Windows Terminal (acrylic, 30 %) looked janky: a blink, choppy motion, and the genie looked
different from the real window. A 165 fps screen recording showed why:
- **Stand-in looked wrong.** Terminal's thumbnail renders its acrylic *solid*; shown at 30 % it was the sharp wallpaper
  with faded text for ~150 ms (the capture time), then the genie appeared blurred. That switch was the "blink".
- **Choppy.** The live blur layer (Windows.UI.Composition clip rebuilt every frame) cost 14–17 ms per frame
  (≈ 65 fps on a 165 Hz screen; opaque windows ran at 6.1 ms), and it is committed apart from the DirectComposition
  frame, so the blur outline lagged the shape (a clear seam).
- **Lighter than the real window.** Measured: Terminal's acrylic at 30 % tint darkens like a 46 % layer (its
  luminosity layer adds ~23 % of the rest). `Look::see_through` now uses that.

Decision (revised the same evening: a first version *baked* the blurred backdrop into the snapshot,
which froze Arfa's animated wallpaper inside the genie):
- **The blur stays live.** For acrylic apps the genie is drawn in *glass mode*: the frame goes into a
  Windows.UI.Composition drawing surface (`CompositionGraphicsDevice` on the genie's D3D device) above a
  host-backdrop sprite clipped to the genie outline, both in one compositor, so content and blur change in the same
  commit (no seam). The blur sprite is shrunk to the outline's bounds every frame (DWM blurs less as it shrinks).
  Pacing: `DwmFlush` (the commit happens between frames). Opaque windows keep the swap chain path.
- **Snapshots never contain the wallpaper.** Terminal's thumbnail is solid, so one off-screen render (`print_thumb`,
  ~25–30 ms) is enough; its background is keyed to the opacity it really shows (`Look::see_through`, 46 % for 30 %).
- **Minimize from the dock (Aroot minimizes the window itself):** the snapshot is taken first and the genie's first
  frame is up before the window goes (`Genie::minimize_live`; in glass mode the minimize waits 3 frames for the
  commit). Not used when Aroot's own UI overlaps the window.
- **Minimize from the window itself (event):** the stand-in gets the live blur under it (a hidden `GlassHost` placed
  when the Terminal is prepared, shown by the hook), so its background matches the window; its text is faded until
  the genie takes over (held until the glass-mode frame is surely on screen).

Measured (event path, 2350×1225 Terminal, baked version): 75 frames at 6.2 ms; glass mode: to be measured.

## Restore hand-off and thumbnail mapping (2026-12-03)
- A landed restore holds its last frame (no redraw, paced by `DwmFlush`) until the real window shows its content:
  a block-averaged screen sample of its middle stopped changing (0.1 s), never before 0.2 s (flat only when it is
  the snapshot, else 0.45 s), at most 0.6 s. Right after a restore DWM shows the pre-minimize frame and a WinUI app
  (Apple Music) redraws after it: a hold under ~150 ms showed that redraw as a blink.
- `rcSource` counts from the window rect's corner (invisible borders included) in source pixels; the source size
  is the visible frame. Scale 1, except size ÷ frame for DPI-scaled apps.
- The capture view (`snap_hwnd`) has no redirection bitmap (`WS_EX_NOREDIRECTIONBITMAP`, layered alpha 255):
  thumbnails render on it the same, and DWM keeps no window-sized bitmap for it.

## Consequences
- Smooth curved edges, no seams, no tearing; measured 3–6 ms per frame for a 1400×900 window, < 1 ms at the end.
- CPU work only during the animation; nothing at idle (canvas and threads exist only while it runs).
- No handle to the other process, no injection; screen read-back of our own overlay only. Never in game mode.
- A minimized window's snapshot is the last frame DWM had (same as Alt+Tab / taskbar previews).
- Windows' own maximize animation is also off while the genie is enabled (same system setting).
