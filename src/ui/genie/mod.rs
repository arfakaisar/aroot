//! Genie minimize / restore: the window poured into (and back out of) its dock icon.
//!
//! Capture: when a window is minimized it is already gone from the screen, but DWM keeps its last
//! frame. A capture view (a DWM thumbnail, prepared right behind the active window) takes the
//! window's place at once; its pixels are read back from the screen (opaque windows) or matted
//! off-screen with PrintWindow (see-through windows: true alpha). No access to the other process,
//! no injection.
//!
//! Animation: a mesh warp of that snapshot (the genie curve, one slice per source row). Primary
//! path: the GPU (`genie_gpu`: Direct3D 11 + DirectComposition, mipmapped texture, MSAA edges,
//! paced by the swap chain). Fallback (no GPU, or the device is lost mid-animation): a per-row CPU
//! warp (mipmapped, antialiased, multi-core) through a per-pixel-alpha layered window. Either only
//! runs for the ~0.5 s of the animation and never in game mode. While a game runs on another
//! display (ADR-026) only the CPU warp runs (`set_cpu_only`: no device, fewer threads).
//!
//! The snapshot stays cached while the window is minimized, so the restore pours the same image
//! back out of the icon. A window without one (minimized in a burst such as Win+M, or before aroot
//! started) is matted off-screen when it is restored; if that fails a single DWM thumbnail zooms.

mod capture;
mod pixels;
mod settle;
mod terminal;
mod warp;

use std::rc::Rc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub use capture::{paint_matte, reveal_prepared, Place};
use capture::{anim_area, LookEntry, Snapshot};
use settle::Settle;
use terminal::TermCache;
use warp::{build_mips, lerp, render_warp, to_f, warp_vertices, Anim, Canvas, Kind};

use crate::ui::motion::ease_in_out;

/// The screen area an animation between `from` (window) and `icon` covers.
pub fn area(from: RECT, icon: RECT) -> RECT {
    anim_area(from, icon)
}

/// Most CPU warp threads while a game runs on another display (it keeps the rest).
const CPU_ONLY_THREADS: usize = 4;
/// Minimize events closer than this (message time) belong to one burst (Win+M, "Hide Others").
const BURST_MS: u32 = 150;
/// GPU failures (device lost, out of memory) before the GPU path is given up until the device is
/// next released.
const GPU_MAX_ERRORS: u32 = 3;
/// The overlay stays at least this long after a restore lands, covering the real window while it
/// shows its first frame (no blink at the end), and until it really shows its content on screen
/// (see `settle`).
const LINGER_SECS: f32 = 0.05;
/// Frames the capture view stays on top after the warp's first frame (no gap between the two).
/// 2: the first step runs before any composition, so 1 could hide it before the warp is on screen.
const HOLD_FRAMES: u8 = 3;
/// ...and at least this long: a new (or big) GPU window can take a few frames to appear.
const HOLD_MIN: Duration = Duration::from_millis(50);

/// The renderer is built on a worker thread, then used only on the UI thread.
struct SendGpu(crate::ui::genie_gpu::Gpu);
// SAFETY: handed over once (thread join), never used from two threads at the same time.
unsafe impl Send for SendGpu {}

/// Liquid Glass's device (and generation) handed to the worker that builds the renderer.
struct SendDevice(Option<(windows::Win32::Graphics::Direct3D11::ID3D11Device, u32)>);
// SAFETY: an ID3D11Device is free-threaded (creation calls from any thread); the worker only
// creates resources with it, and the immediate context is multithread-protected by Liquid.
unsafe impl Send for SendDevice {}

impl SendDevice {
    // A method, so the closure captures the whole wrapper (not its non-Send field).
    fn into_inner(self) -> Option<(windows::Win32::Graphics::Direct3D11::ID3D11Device, u32)> {
        self.0
    }
}

/// The renderer draws with a Liquid Glass device that has been replaced or dropped since (game
/// mode, display change, device loss, Liquid switched off): holding it would keep the old device
/// alive.
fn gpu_stale(g: &crate::ui::genie_gpu::Gpu) -> bool {
    g.shared().is_some_and(|gen| gen != crate::ui::liquid::generation() || !crate::ui::liquid::active())
}

/// Frame pacing of the running animation (debug log).
#[derive(Default)]
struct Stats {
    last: Option<Instant>,
    frames: u32,
    sum: f32,
    max: f32,
    max_at: u32,
}

pub struct Genie {
    /// Per-pixel-alpha overlay the warp is drawn on.
    pub hwnd: HWND,
    /// Color-keyed overlay for DWM thumbnails (capture view + zoom fallback).
    pub snap_hwnd: HWND,
    /// Off-screen window the window is matted in (black | white halves).
    pub matte_hwnd: HWND,
    /// No-redirection window the GPU renderer presents into.
    pub gpu_hwnd: HWND,
    gpu: Option<crate::ui::genie_gpu::Gpu>,
    gpu_pending: Option<std::thread::JoinHandle<(Result<SendGpu, String>, f32)>>,
    gpu_failed: bool,
    gpu_errors: u32,
    on_gpu: bool,
    stats: Stats,
    /// Compositor for the acrylic layer (same one the dock's glass uses).
    comp: Option<windows::UI::Composition::Compositor>,
    /// Per window: matte classification (see `classify`).
    looks: Vec<LookEntry>,
    term: TermCache,
    cache: Vec<Rc<Snapshot>>,
    anim: Option<Anim>,
    canvas: Option<Canvas>,
    shown: bool,
    /// Screen area of the running animation's overlay, and the window it sits right under.
    area: RECT,
    below: HWND,
    /// Longest wait for the next frame (ms): one display refresh plus a little.
    wait_ms: u32,
    snap_thumb: isize,
    snap_shown: bool,
    snap_origin: (i32, i32),
    hold: u8,
    hold_until: Option<Instant>,
    /// When the last capture started (its wait is credited to the animation, see start).
    captured_at: Option<Instant>,
    /// Capture view waiting behind the active window: (window, capture rect).
    prepared: Option<(isize, RECT)>,
    /// Blur window under the capture view (acrylic apps), shown only from reveal to the genie.
    view_glass: Option<crate::ui::backdrop::GlassHost>,
    /// Live minimize waiting for the genie's first frames to be on screen: (window, frames left).
    pending_min: Option<(HWND, u8)>,
    /// Message time of the last minimize event (burst detection).
    last_min_event: Option<u32>,
    /// The shell reported a fullscreen app while an animation ran: re-check once it is over.
    fullscreen_deferred: bool,
    settle: Settle,
    threads: usize,
    /// A game runs on another display: the CPU warp only, no GPU device (ADR-026).
    cpu_only: bool,
    /// Restores cut short before they landed: their windows still come forward, through the
    /// app (it knows when a game is in front and must not be pushed aside).
    wake: Vec<HWND>,
}

impl Genie {
    pub fn new(hwnd: HWND, snap_hwnd: HWND, matte_hwnd: HWND, gpu_hwnd: HWND) -> Genie {
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8);
        Genie {
            hwnd,
            snap_hwnd,
            matte_hwnd,
            gpu_hwnd,
            gpu: None,
            gpu_pending: None,
            gpu_failed: false,
            gpu_errors: 0,
            on_gpu: false,
            stats: Stats::default(),
            comp: None,
            looks: Vec::new(),
            term: None,
            cache: Vec::new(),
            anim: None,
            canvas: None,
            shown: false,
            area: RECT::default(),
            below: HWND::default(),
            wait_ms: 20,
            snap_thumb: 0,
            snap_shown: false,
            snap_origin: (0, 0),
            hold: 0,
            hold_until: None,
            prepared: None,
            view_glass: None,
            captured_at: None,
            last_min_event: None,
            pending_min: None,
            fullscreen_deferred: false,
            settle: Settle::default(),
            threads,
            cpu_only: false,
            wake: Vec::new(),
        }
    }

    /// The CPU warp only (`on`: a game runs on another display, ADR-026): any GPU renderer is
    /// released and the warp uses at most `CPU_ONLY_THREADS` threads.
    pub fn set_cpu_only(&mut self, on: bool) {
        if on == self.cpu_only {
            return;
        }
        if on {
            self.release_gpu();
        }
        self.cpu_only = on;
        let all = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8);
        self.threads = if on { all.min(CPU_ONLY_THREADS) } else { all };
    }

    pub fn active(&self) -> bool {
        self.anim.is_some() || self.hold > 0
    }

    /// The part of the screen the running animation is in.
    pub fn area(&self) -> Option<RECT> {
        self.anim.is_some().then_some(self.area)
    }

    /// The front window can't use the genie: drop the view prepared behind an earlier one (it
    /// would flash at that window's old place). Nothing while an animation uses it.
    pub fn unprepare(&mut self) {
        if self.prepared.is_some() && !self.active() {
            self.hide_snap();
        }
    }

    /// An animation of `src` is under way (a restore that already landed and only lingers over
    /// the real window doesn't count: the window may be minimized again right away).
    pub fn animating(&self, src: HWND) -> bool {
        self.anim.as_ref().is_some_and(|a| a.src == src && !a.landed)
    }

    /// The window is back (or gone): its snapshot is stale.
    pub fn forget(&mut self, src: HWND) {
        self.cache.retain(|s| s.hwnd != src.0 as isize);
    }

    /// The window came back on screen by itself (Alt+Tab, taskbar, the app): its snapshot is stale,
    /// and an animation of it that hasn't landed would play over the real window.
    pub fn restored(&mut self, src: HWND) {
        if self.animating(src) {
            if crate::util::debug() {
                crate::util::log(&format!("genie: {:?} restored elsewhere, animation dropped", src.0));
            }
            self.abort();
        }
        self.forget(src);
    }

    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }

    /// Forget snapshots (and matte classifications) of windows that no longer exist: a window
    /// closed while minimized kept up to 33 MB here, and a reused handle could pour out the old
    /// app's picture. Called on the GPU idle timer (window destruction calls `forget`).
    pub fn prune_dead(&mut self) {
        let alive = |h: isize| unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() };
        self.cache.retain(|s| alive(s.hwnd));
        self.looks.retain(|l| alive(l.hwnd));
    }

    /// Call once per minimize event. true = it is part of a burst (Win+M, "Hide Others": many
    /// windows within a few ms) while a genie of that burst already plays: the caller skips the
    /// genie for this window (no 30–55 ms capture each, no cancelled animation). Its restore later
    /// takes its snapshot off-screen.
    pub fn note_minimize(&mut self) -> bool {
        let t = unsafe { GetMessageTime() } as u32;
        let chained = self.last_min_event.is_some_and(|p| t.wrapping_sub(p) < BURST_MS);
        self.last_min_event = Some(t);
        chained && self.active()
    }

    /// The shell reported a fullscreen app while a genie ran (ignored then: it might have been
    /// the overlay). The caller re-checks game mode shortly after the animation (see `take_...`).
    pub fn defer_fullscreen(&mut self) {
        self.fullscreen_deferred = true;
    }

    pub fn take_deferred_fullscreen(&mut self) -> bool {
        std::mem::take(&mut self.fullscreen_deferred)
    }

    /// Start an animation of `src` between its window and the dock target `icon`.
    /// `place.win` is only used without a snapshot. `below` = the window the overlay sits right
    /// under (the dock's icon layer, so windows pour behind the icons).
    pub fn start(&mut self, src: HWND, place: &Place, icon: RECT, minimize: bool, below: HWND) -> bool {
        if let Some(a) = self.anim.as_mut() {
            if a.src == src && !a.landed {
                if a.minimize != minimize {
                    // Restore clicked while it still pours in (or the other way round): turn around.
                    a.reverse();
                    if crate::util::debug() {
                        crate::util::log(&format!("genie: {:?} reversed", src.0));
                    }
                }
                // Same direction (icon clicked again): it is already on its way.
                return true;
            }
        }
        // Another window's animation (or a landed restore): end it, one genie at a time.
        self.finish();
        let mut snap = self.cached(src);
        if snap.is_none() && !minimize && self.capture_minimized(src, place) {
            snap = self.cached(src);
        }
        let keep_capture = minimize && snap.is_some() && self.snap_shown;
        if !keep_capture {
            self.hold = 0;
            self.hide_snap();
        }
        let (kind, from) = match snap {
            Some(s) => {
                let frame = s.frame;
                // Mip levels are built later, only for the CPU path (the GPU builds its own).
                (Kind::Warp { snap: s, mips: Vec::new() }, frame)
            }
            None => unsafe {
                let Ok(th) = DwmRegisterThumbnail(self.snap_hwnd, src) else { return false };
                self.snap_thumb = th;
                let Ok(size) = DwmQueryThumbnailSourceSize(th) else {
                    self.hide_snap();
                    return false;
                };
                if size.cx < 8 || size.cy < 8 {
                    self.hide_snap();
                    return false;
                }
                (Kind::Zoom { sw: size.cx as f32, sh: size.cy as f32 }, place.win)
            },
        };
        let b = anim_area(from, icon);
        if b.right - b.left < 2 || b.bottom - b.top < 2 {
            self.hide_snap();
            return false;
        }
        self.area = b;
        self.below = below;
        self.wait_ms = frame_wait_ms();
        let warp = matches!(kind, Kind::Warp { .. });
        if crate::util::debug() {
            crate::util::log(&format!(
                "genie: {:?} {} {} from={:?} icon={:?} area={:?}",
                src.0,
                if minimize { "minimize" } else { "restore" },
                if warp { "warp" } else { "zoom" },
                from,
                icon,
                b
            ));
        }
        // The capture's wait (up to 30 ms) counts as the first frames: the curve barely moves that early
        // (< 1 px), so the first frame still matches the capture view, but the motion starts at once.
        let now = Instant::now();
        let credit = match self.captured_at.take() {
            Some(t) if keep_capture => now.duration_since(t).min(Duration::from_millis(30)),
            _ => Duration::ZERO,
        };
        let mut kind = kind;
        // GPU first (smooth at any refresh rate and window size); the CPU warp is the fallback.
        self.on_gpu = false;
        if let Kind::Warp { snap: s, mips } = &mut kind {
            self.on_gpu = self.gpu_begin(s, b);
            if !self.on_gpu {
                *mips = build_mips(s);
            }
        }
        let ic = (icon.top + icon.bottom) / 2;
        self.anim = Some(Anim {
            src,
            kind,
            win: to_f(from),
            icon: to_f(icon),
            start: now - credit,
            minimize,
            landed: false,
            landed_at: None,
            frozen: keep_capture,
            up: ic < from.top,
        });
        unsafe {
            if warp {
                if !self.on_gpu {
                    let Some(c) = Canvas::new(b) else {
                        self.anim = None;
                        self.hide_snap();
                        return false;
                    };
                    self.canvas = Some(c);
                }
                self.draw();
                // The GPU may have failed on that first frame (then it is on the CPU, or ended).
                if self.anim.is_none() {
                    self.hold = 0;
                    self.hide_snap();
                    return false;
                }
                let host = if self.on_gpu { self.gpu_hwnd } else { self.hwnd };
                let _ = SetWindowPos(host, Some(below), b.left, b.top, b.right - b.left, b.bottom - b.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                self.shown = true;
                let glass = self.on_gpu && self.gpu.as_ref().is_some_and(|g| g.glass_mode());
                if keep_capture && self.on_gpu && !glass {
                    // The capture view mirrors the *live* window: some apps (Chromium) repaint it
                    // blank right after minimizing. Drop it as soon as the warp (our own fixed
                    // snapshot) has surely been composed: two DWM frames.
                    let _ = DwmFlush();
                    let _ = DwmFlush();
                    self.hide_snap();
                    if let Some(a) = &mut self.anim {
                        a.frozen = false;
                        a.start = Instant::now() - Duration::from_millis(30);
                    }
                } else if keep_capture {
                    // CPU warp, or the GPU in glass mode (its frames reach the screen with the next
                    // composition commit, between frames): the capture view drops behind the dock and
                    // goes away once the warp is surely on screen.
                    let _ = SetWindowPos(self.snap_hwnd, Some(below), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
                    if let Some(g) = self.glass_shown() {
                        let _ = SetWindowPos(g, Some(self.snap_hwnd), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER);
                    }
                    self.hold = HOLD_FRAMES;
                    self.hold_until = Some(Instant::now() + HOLD_MIN);
                }
            } else {
                self.snap_origin = (b.left, b.top);
                self.draw();
                let _ = SetWindowPos(self.snap_hwnd, Some(below), b.left, b.top, b.right - b.left, b.bottom - b.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                self.snap_shown = true;
            }
        }
        true
    }

    fn draw(&mut self) {
        if crate::util::debug() {
            let now = Instant::now();
            if let Some(last) = self.stats.last.replace(now) {
                let ms = now.duration_since(last).as_secs_f32() * 1000.0;
                self.stats.frames += 1;
                self.stats.sum += ms;
                if ms > self.stats.max {
                    self.stats.max = ms;
                    self.stats.max_at = self.stats.frames;
                }
            }
        }
        let Genie { anim, canvas, hwnd, snap_thumb, snap_origin, threads, gpu, on_gpu, area, .. } = self;
        let Some(a) = anim.as_ref() else { return };
        let (p, _) = a.progress();
        let mut gpu_error = None;
        match &a.kind {
            Kind::Warp { .. } if *on_gpu => {
                let r = match gpu.as_mut() {
                    // Vertices relative to the overlay (its origin is the animation area).
                    Some(g) => g.draw(&warp_vertices(a, p, (area.left, area.top)), Anim::opacity(p)),
                    None => Err(windows::core::Error::from(E_FAIL)),
                };
                gpu_error = r.err();
            }
            Kind::Warp { snap, mips } => {
                if let Some(c) = canvas.as_mut() {
                    match render_warp(a, snap, mips, c, p, *threads) {
                        Some(dirty) => c.present(*hwnd, dirty),
                        // Nothing to draw on the first frame (a restore starts invisible): still
                        // push the empty surface, or the overlay shows its previous picture.
                        None if c.fresh => c.present(*hwnd, RECT::default()),
                        None => {}
                    }
                }
            }
            Kind::Zoom { sw, sh } => {
                let e = ease_in_out(p);
                let (ox, oy) = (snap_origin.0 as f32, snap_origin.1 as f32);
                let r: Vec<i32> = (0..4).map(|i| lerp(a.win[i], a.icon[i], e).round() as i32).collect();
                let props = DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY,
                    rcDestination: RECT { left: r[0] - ox as i32, top: r[1] - oy as i32, right: r[2] - ox as i32, bottom: r[3] - oy as i32 },
                    rcSource: RECT { left: 0, top: 0, right: *sw as i32, bottom: *sh as i32 },
                    opacity: (Anim::opacity(p) * 255.0) as u8,
                    fVisible: true.into(),
                    fSourceClientAreaOnly: false.into(),
                };
                unsafe {
                    let _ = DwmUpdateThumbnailProperties(*snap_thumb, &props);
                }
            }
        }
        if let Some(e) = gpu_error {
            crate::util::log(&format!("genie gpu: draw failed: {e:?}"));
            self.gpu_lost();
        }
    }

    /// The GPU failed mid-animation (device removed, out of memory): drop the device and finish
    /// this animation with the CPU warp at the same place (or end it cleanly if that can't be
    /// set up). The device is rebuilt for the next animation (given up after a few failures).
    fn gpu_lost(&mut self) {
        self.on_gpu = false;
        if let Some(mut g) = self.gpu.take() {
            g.end();
        }
        self.gpu_errors += 1;
        if self.gpu_errors >= GPU_MAX_ERRORS {
            self.gpu_failed = true;
            crate::util::log("genie gpu: failing repeatedly, using the CPU warp");
        }
        let gpu_was_shown = self.shown;
        unsafe {
            let _ = ShowWindow(self.gpu_hwnd, SW_HIDE);
        }
        self.shown = false;
        let b = self.area;
        let ok = match self.anim.as_mut() {
            Some(Anim { kind: Kind::Warp { snap, mips }, .. }) => {
                if mips.is_empty() {
                    *mips = build_mips(snap);
                }
                true
            }
            _ => false,
        };
        let canvas = if ok { Canvas::new(b) } else { None };
        let Some(c) = canvas else {
            self.finish();
            return;
        };
        self.canvas = Some(c);
        self.draw();
        if gpu_was_shown {
            unsafe {
                let _ = SetWindowPos(self.hwnd, Some(self.below), b.left, b.top, b.right - b.left, b.bottom - b.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
            self.shown = true;
        }
    }

    /// Advance one frame. Returns the windows whose restore just landed or was cut short (the
    /// caller shows them).
    pub fn step(&mut self) -> Vec<HWND> {
        let mut landed = std::mem::take(&mut self.wake);
        if let Some((h, n)) = self.pending_min.take() {
            if n <= 1 {
                crate::system::shell::minimize_window(h);
            } else {
                self.pending_min = Some((h, n - 1));
            }
        }
        if self.hold > 0 {
            self.hold -= 1;
            if self.hold == 0 && self.hold_until.is_some_and(|t| Instant::now() < t) {
                self.hold = 1;
            }
            if self.hold == 0 {
                // The warp is surely on screen now: drop the capture view and let it move. It was
                // held at its first frame meanwhile, so nothing jumps; 30 ms of credit (the curve
                // barely moves that early) so the motion starts at once.
                self.hold_until = None;
                self.hide_snap();
                if let Some(a) = &mut self.anim {
                    if a.frozen {
                        a.frozen = false;
                        a.start = Instant::now() - Duration::from_millis(30);
                    }
                }
            }
        }
        // A window closed while it was being restored: nothing to bring back.
        if self.anim.as_ref().is_some_and(|a| !a.minimize && unsafe { !IsWindow(Some(a.src)).as_bool() }) {
            self.abort();
            return landed;
        }
        let mut done = false;
        if let Some(a) = &mut self.anim {
            let (_, end) = a.progress();
            if end && !a.landed {
                a.landed = true;
                if !a.minimize {
                    landed.push(a.src);
                }
            }
        }
        // Minimize: gone as soon as it lands. Restore: held over the real window until it shows
        // its content (the overlay's last frame is that same image: nothing moves meanwhile).
        let mut held = false;
        let landed_at = self.anim.as_ref().filter(|a| a.landed).map(|a| (a.minimize, a.landed_at));
        match landed_at {
            Some((true, _)) => done = true,
            Some((false, Some(at))) => {
                let since = at.elapsed().as_secs_f32();
                done = since > LINGER_SECS && self.settled(since);
                held = true;
            }
            Some((false, None)) => {
                // Landed this step: its last frame is drawn below, then held.
                if let Some(a) = &mut self.anim {
                    a.landed_at = Some(Instant::now());
                }
            }
            None => {}
        }
        if done {
            self.finish();
        } else if !held {
            self.draw();
        }
        landed.append(&mut self.wake);
        landed
    }

    /// End the running animation (a restore that hasn't landed yet still brings its window back).
    fn finish(&mut self) {
        self.end_anim(true);
    }

    /// End the running animation and free everything it used. `activate` = a restore that hasn't
    /// landed yet still brings its window back (not in game mode).
    fn end_anim(&mut self, activate: bool) {
        // A live minimize still waiting: the window goes now (it was asked to).
        if let Some((h, _)) = self.pending_min.take() {
            crate::system::shell::minimize_window(h);
        }
        if crate::util::debug() && self.stats.frames > 0 {
            let s = &self.stats;
            crate::util::log(&format!(
                "genie: {} frames on {}, avg {:.1} ms, max {:.1} ms (frame {})",
                s.frames,
                if self.on_gpu { "gpu" } else { "cpu" },
                s.sum / s.frames as f32,
                s.max,
                s.max_at
            ));
        }
        self.stats = Stats::default();
        self.settle = Settle::default();
        // An animation that played to the end on the GPU: the device works, forget past failures.
        if self.on_gpu && self.anim.as_ref().is_some_and(|a| a.landed) {
            self.gpu_errors = 0;
        }
        if let Some(a) = self.anim.take() {
            if !a.minimize {
                // Never activated from here: activation may inject input or share input state
                // with the foreground thread, which the app refuses while a game is in front.
                if !a.landed && activate && unsafe { IsWindow(Some(a.src)).as_bool() } {
                    self.wake.push(a.src);
                }
                self.forget(a.src);
            }
            if matches!(a.kind, Kind::Zoom { .. }) {
                self.hide_snap();
            }
        }
        self.canvas = None;
        if self.shown {
            self.shown = false;
            unsafe {
                let _ = ShowWindow(if self.on_gpu { self.gpu_hwnd } else { self.hwnd }, SW_HIDE);
            }
        }
        if self.on_gpu {
            self.on_gpu = false;
            if let Some(g) = &mut self.gpu {
                g.end();
            }
        }
        // The capture view is only held for a running animation.
        if self.hold > 0 {
            self.hold = 0;
            self.hold_until = None;
            self.hide_snap();
        }
    }

    pub fn set_compositor(&mut self, comp: windows::UI::Composition::Compositor) {
        self.comp = Some(comp);
    }

    pub fn set_view_glass(&mut self, g: crate::ui::backdrop::GlassHost) {
        self.view_glass = Some(g);
    }

    pub fn recover_glass(&mut self, bd: Option<&crate::ui::backdrop::Backdrop>) {
        if let Some(g) = &mut self.view_glass {
            g.recover(bd);
        }
    }

    pub fn set_glass_dark(&mut self, dark: bool) {
        if let Some(g) = &mut self.view_glass {
            g.set_dark(dark);
        }
    }

    /// The blur under the capture view is on screen (the hook showed it).
    fn glass_shown(&self) -> Option<HWND> {
        self.view_glass.as_ref().map(|g| g.hwnd).filter(|&h| unsafe { IsWindowVisible(h).as_bool() })
    }

    /// Start creating the GPU renderer on a worker thread (~30 ms), so it is ready by the time
    /// the capture is done. The device only lives around animations (it costs the GPU driver
    /// ~90 MB): the caller arms the idle release (`release_gpu`) after every prewarm, so it never
    /// stays when no animation follows.
    /// While Liquid Glass runs, the renderer is built on its device (no second D3D device); its
    /// own device otherwise, or when sharing fails.
    pub fn prewarm(&mut self) {
        if self.cpu_only {
            return;
        }
        if !self.on_gpu && self.gpu.as_ref().is_some_and(gpu_stale) {
            self.gpu = None;
        }
        if self.gpu.is_some() || self.gpu_pending.is_some() || self.gpu_failed {
            return;
        }
        let hwnd = self.gpu_hwnd.0 as isize;
        // Read here: the Liquid Glass engine lives on this (the UI) thread.
        let shared = SendDevice(crate::ui::liquid::device());
        // No thread to be had (`thread::spawn` would panic): no renderer, so the CPU warp.
        let job = std::thread::Builder::new().name("aroot-genie-gpu".into()).spawn(move || {
            let t = Instant::now();
            let hwnd = HWND(hwnd as *mut _);
            let r = match shared.into_inner() {
                Some((dev, generation)) => crate::ui::genie_gpu::Gpu::with_device(hwnd, dev, generation).or_else(|e| {
                    crate::util::log(&format!("genie gpu: can't share the Liquid Glass device, own device: {e:?}"));
                    crate::ui::genie_gpu::Gpu::new(hwnd)
                }),
                None => crate::ui::genie_gpu::Gpu::new(hwnd),
            };
            (r.map(SendGpu).map_err(|e| format!("{e:?}")), t.elapsed().as_secs_f32() * 1000.0)
        });
        self.gpu_pending = job.ok();
    }

    /// Create the GPU renderer on first use and load this animation into it.
    fn gpu_begin(&mut self, s: &Snapshot, b: RECT) -> bool {
        if self.cpu_only {
            return false;
        }
        let (w, h) = ((b.right - b.left).max(0) as u32, (b.bottom - b.top).max(0) as u32);
        // Bigger than a texture may be (an area across several monitors): the CPU warp, and the
        // device is fine.
        if !crate::ui::genie_gpu::fits(w, h, s.w as u32, s.h as u32) || s.px.len() < s.w * s.h {
            return false;
        }
        // Built on a Liquid Glass device that has been replaced or dropped since: build again.
        if self.gpu.as_ref().is_some_and(gpu_stale) {
            self.gpu = None;
        }
        // Twice at most: a renderer whose shared device was replaced while it was being built is
        // built once more.
        for _ in 0..2 {
            if self.gpu.is_some() || self.gpu_failed {
                break;
            }
            self.prewarm();
            let Some(job) = self.gpu_pending.take() else { break };
            match job.join() {
                Ok((Ok(g), _)) if gpu_stale(&g.0) => {}
                Ok((Ok(g), ms)) => {
                    if crate::util::debug() {
                        let how = if g.0.shared().is_some() { "shared device" } else { "own device" };
                        crate::util::log(&format!("genie gpu: ready in {ms:.0} ms ({how})"));
                    }
                    self.gpu = Some(g.0);
                }
                Ok((Err(e), _)) => {
                    self.gpu_failed = true;
                    crate::util::log(&format!("genie gpu: unavailable, using the CPU warp: {e}"));
                }
                Err(_) => self.gpu_failed = true,
            }
        }
        // See-through app at a known opacity: real acrylic blur under its shape (none while
        // transparency effects are off: DWM draws no blur then).
        let comp = self.comp.clone();
        let glass = match (s.look, comp.as_ref()) {
            (look, Some(comp)) if look.blurred() && !crate::ui::backdrop::solid() => Some(crate::ui::genie_gpu::GlassReq { comp }),
            _ => None,
        };
        let Some(g) = &mut self.gpu else { return false };
        match g.begin(w, h, &s.px, s.w as u32, s.h as u32, glass) {
            Ok(()) => true,
            Err(e) => {
                // Treat the device as bad: drop it (rebuilt next time, given up after a few tries).
                crate::util::log(&format!("genie gpu: begin failed: {e:?}"));
                self.gpu = None;
                self.gpu_errors += 1;
                if self.gpu_errors >= GPU_MAX_ERRORS {
                    self.gpu_failed = true;
                }
                false
            }
        }
    }

    /// Drop the GPU device (idle, game mode, genie switched off). Recreated on the next genie.
    /// The failure count stays: a device that keeps failing is not retried after every idle
    /// release (see `reset_gpu_failures`).
    pub fn release_gpu(&mut self) {
        if self.on_gpu {
            self.abort();
        }
        if let Some(job) = self.gpu_pending.take() {
            let _ = job.join();
        }
        self.gpu = None;
    }

    /// Display / adapter changed (driver update, GPU hot-swap, resume): give the GPU another try.
    pub fn reset_gpu_failures(&mut self) {
        self.gpu_failed = false;
        self.gpu_errors = 0;
    }

    /// Wait for the next display frame: the GPU swap chain's waitable, or a DWM composition.
    /// Never longer than about one refresh (the overlay may be hidden or the display asleep).
    pub fn pace(&self) -> bool {
        // A held restore presents nothing: its swap chain's waitable would only time out.
        let held = self.anim.as_ref().is_some_and(|a| !a.minimize && a.landed_at.is_some());
        if self.on_gpu && !held {
            if let Some(g) = &self.gpu {
                if g.wait(self.wait_ms) {
                    return true;
                }
            }
        }
        unsafe { DwmFlush().is_ok() }
    }

    /// Windows of restores cut short since the last call (the caller activates them).
    pub fn take_wake(&mut self) -> Vec<HWND> {
        std::mem::take(&mut self.wake)
    }

    /// End everything now (a restore that hasn't landed still brings its window back, with the
    /// plain restore request only: no foreground tricks outside the app's game check).
    pub fn cancel_all(&mut self) {
        self.end_anim(true);
        self.hold = 0;
        self.hide_snap();
        for h in std::mem::take(&mut self.wake) {
            crate::system::shell::restore_window(h);
        }
    }

    /// End everything now without bringing any window forward (game mode: never pull a window
    /// in front of a game).
    pub fn abort(&mut self) {
        self.end_anim(false);
        self.wake.clear();
        self.hold = 0;
        self.hide_snap();
    }

    fn hide_snap(&mut self) {
        self.set_prepared(None);
        if let Some(g) = self.glass_shown() {
            unsafe {
                let _ = ShowWindow(g, SW_HIDE);
            }
        }
        if self.snap_thumb != 0 {
            unsafe {
                let _ = DwmUnregisterThumbnail(self.snap_thumb);
            }
            self.snap_thumb = 0;
        }
        if self.snap_shown {
            self.snap_shown = false;
            unsafe {
                let _ = ShowWindow(self.snap_hwnd, SW_HIDE);
            }
        }
        // The view (and its blur) may have been lifted to HWND_TOPMOST by `reveal_prepared` or a
        // restore. Leave the topmost band explicitly once it's hidden, so the next `prepare` never
        // re-inserts a topmost window right under an app window. (Lead for the open "Terminal /
        // Discord became always-on-top" bug, see 2026-12-01 Code Audit.)
        unsafe {
            let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER;
            let _ = SetWindowPos(self.snap_hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
            if let Some(g) = self.view_glass.as_ref().map(|g| g.hwnd) {
                let _ = SetWindowPos(g, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
            }
        }
    }
}

/// One display refresh (ms, from DWM) plus a little: the longest a frame wait may take.
fn frame_wait_ms() -> u32 {
    let mut ti = DWM_TIMING_INFO { cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
    let hz = match unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut ti) } {
        Ok(()) if ti.rateRefresh.uiDenominator > 0 && ti.rateRefresh.uiNumerator > 0 => ti.rateRefresh.uiNumerator as f32 / ti.rateRefresh.uiDenominator as f32,
        _ => 60.0,
    };
    ((1000.0 / hz.max(20.0)).ceil() as u32 + 2).clamp(6, 40)
}

#[cfg(test)]
mod tests {
    #[test]
    fn gpu_size_limits() {
        use crate::ui::genie_gpu::fits;
        assert!(fits(3840, 2160, 3840, 2160));
        assert!(!fits(9000, 1000, 3840, 1000));
        assert!(!fits(100, 100, 0, 100));
    }
}
