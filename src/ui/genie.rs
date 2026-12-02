//! Genie minimize / restore: the window poured into (and back out of) its dock icon.
//!
//! Capture: when a window is minimized it is already gone from the screen, but DWM keeps its last
//! frame. A capture view (a DWM thumbnail, prepared right behind the active window) takes the
//! window's place at once; its pixels are read back from the screen (opaque windows) or matted
//! off-screen with PrintWindow (see-through windows: true alpha). No access to the other process,
//! no injection.
//!
//! Animation: a mesh warp of that snapshot (the genie curve, one slice per source row). Primary
//! path: the GPU (`genie_gpu`: Direct3D 11 + DirectComposition, mipmapped texture, 4x MSAA edges,
//! paced by the swap chain). Fallback (no GPU, or the device is lost mid-animation): a per-row CPU
//! warp (mipmapped, antialiased, multi-core) through a per-pixel-alpha layered window. Either only
//! runs for the ~0.5 s of the animation and never in game mode.
//!
//! The snapshot stays cached while the window is minimized, so the restore pours the same image
//! back out of the icon. A window without one (minimized in a burst such as Win+M, or before aroot
//! started) is matted off-screen when it is restored; if that fails a single DWM thumbnail zooms.

use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

const MINIMIZE_SECS: f32 = 0.48;
const RESTORE_SECS: f32 = 0.42;
/// Minimize events closer than this (message time) belong to one burst (Win+M, "Hide Others").
const BURST_MS: u32 = 150;
/// Snapshots are stored with at most this many pixels (a 5K/6K window is shrunk to about 4K): the
/// warp never shows them larger than the window, and the cache stays bounded.
const MAX_SNAP_PX: usize = 3840 * 2160;
/// GPU failures (device lost, out of memory) before the GPU path is given up until the device is
/// next released.
const GPU_MAX_ERRORS: u32 = 3;
/// The overlay stays at least this long after a restore lands, covering the real window while it
/// shows its first frame (no blink at the end)...
const LINGER_SECS: f32 = 0.05;
/// ...and until the window really shows its content on screen (`Settle`), at most this long. Apps
/// that render on their own (WinUI, DirectComposition) show nothing or a bare backdrop for a few
/// frames after a restore; GDI apps are ready at once.
const SETTLE_MAX: f32 = 0.6;
/// Never shown earlier than this: right after a restore DWM still shows the window's frame from
/// before it was minimized (identical to the snapshot), and a WinUI app (Apple Music) draws itself
/// again only after that, with a blank frame in between: matching at once let that blink through.
const SETTLE_MIN: f32 = 0.2;
/// Content that stopped changing this long counts as shown, also when it differs from the snapshot
/// (a clock, a playing track)...
const SETTLE_STILL: f32 = 0.1;
/// ...unless it is one flat colour (a backdrop before its content): then only after this long.
const SETTLE_FLAT: f32 = 0.45;
/// Settle samples: block averages over (at most) this much of the window's middle.
const SAMPLE_GRID: (usize, usize) = (24, 16);
const SAMPLE_MAX: (i32, i32) = (480, 320);
/// Frames the capture view stays on top after the warp's first frame (no gap between the two).
/// 2: the first step runs before any composition, so 1 could hide it before the warp is on screen.
const HOLD_FRAMES: u8 = 3;
/// ...and at least this long: a new (or big) GPU window can take a few frames to appear.
const HOLD_MIN: std::time::Duration = std::time::Duration::from_millis(50);
/// Snapshot cache: only minimized windows, freed when they come back. The newest one is never
/// evicted (a single snapshot is at most MAX_SNAP_PX * 4 = 33 MB).
const CACHE_MAX: usize = 6;
const CACHE_BYTES: usize = 48 << 20;
/// Samples of the vertical mapping (interpolated per screen row).
const ROWS: usize = 256;
/// The top row starts moving this much later than the bottom row (the "pour").
const DELAY: f32 = 0.36;
/// Part of the animation in which the funnel bends in.
const BEND: f32 = 0.42;

fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

fn ease_sine(t: f32) -> f32 {
    0.5 - 0.5 * (std::f32::consts::PI * t.clamp(0.0, 1.0)).cos()
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    if (b - a).abs() < 1e-6 {
        return if x < a { 0.0 } else { 1.0 };
    }
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn to_f(r: RECT) -> [f32; 4] {
    [r.left as f32, r.top as f32, r.right as f32, r.bottom as f32]
}

// ---------------------------------------------------------------- pixels (premultiplied BGRA)

const M: u32 = 0x00ff_00ff;

/// a..b by f/256 (f = 0..=256), all four channels.
#[inline(always)]
fn mix(a: u32, b: u32, f: u32) -> u32 {
    let g = 256 - f;
    let rb = (((a & M) * g + (b & M) * f) >> 8) & M;
    let ag = (((a >> 8) & M) * g + ((b >> 8) & M) * f) & !M;
    rb | ag
}

/// p * c/256 (c = 0..=256).
#[inline(always)]
fn fade(p: u32, c: u32) -> u32 {
    ((((p & M) * c) >> 8) & M) | ((((p >> 8) & M) * c) & !M)
}

#[inline(always)]
fn avg4(a: u32, b: u32, c: u32, d: u32) -> u32 {
    let rb = (((a & M) + (b & M) + (c & M) + (d & M) + 0x0002_0002) >> 2) & M;
    let ag = ((((a >> 8) & M) + ((b >> 8) & M) + ((c >> 8) & M) + ((d >> 8) & M) + 0x0002_0002) >> 2) & M;
    rb | (ag << 8)
}

struct Level {
    w: usize,
    h: usize,
    px: Vec<u32>,
}

/// Next mip level (2x2 box filter).
fn half(w: usize, h: usize, px: &[u32]) -> Level {
    let (nw, nh) = (w.div_ceil(2), h.div_ceil(2));
    let mut out = vec![0u32; nw * nh];
    for y in 0..nh {
        let r0 = &px[(2 * y).min(h - 1) * w..][..w];
        let r1 = &px[(2 * y + 1).min(h - 1) * w..][..w];
        let o = &mut out[y * nw..][..nw];
        for (x, d) in o.iter_mut().enumerate() {
            let (x0, x1) = (2 * x, (2 * x + 1).min(w - 1));
            *d = avg4(r0[x0], r0[x1], r1[x0], r1[x1]);
        }
    }
    Level { w: nw, h: nh, px: out }
}

/// Antialiased rounded corners (Windows 11 windows), applied to the snapshot's alpha.
fn round_corners(px: &mut [u32], w: usize, h: usize, r: f32) {
    if r < 0.5 {
        return;
    }
    let n = (r.ceil() as usize).min(w / 2).min(h / 2);
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (r - (x as f32 + 0.5), r - (y as f32 + 0.5));
            if dx <= 0.0 || dy <= 0.0 {
                continue;
            }
            let cov = (r - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0);
            if cov >= 1.0 {
                continue;
            }
            let c = (cov * 256.0) as u32;
            for (xx, yy) in [(x, y), (w - 1 - x, y), (x, h - 1 - y), (w - 1 - x, h - 1 - y)] {
                let i = yy * w + xx;
                px[i] = fade(px[i], c);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Tex<'a> {
    w: usize,
    h: usize,
    px: &'a [u32],
}

impl Tex<'_> {
    /// The two source rows around `v` (level pixels) and the blend between them.
    #[inline(always)]
    fn rows(&self, v: f32) -> (&[u32], &[u32], u32) {
        let v = v.clamp(0.0, (self.h - 1) as f32);
        let y0 = v as usize;
        let y1 = (y0 + 1).min(self.h - 1);
        let fy = ((v - y0 as f32) * 256.0) as u32;
        (&self.px[y0 * self.w..][..self.w], &self.px[y1 * self.w..][..self.w], fy)
    }
}

/// Bilinear sample at column `u` between rows r0/r1 (both `w` long).
#[inline(always)]
fn sample(r0: &[u32], r1: &[u32], fy: u32, u: f32, w: usize) -> u32 {
    debug_assert!(r0.len() == w && r1.len() == w);
    let u = u.clamp(0.0, (w - 1) as f32);
    let x0 = u as usize;
    let x1 = (x0 + 1).min(w - 1);
    let fx = ((u - x0 as f32) * 256.0) as u32;
    // SAFETY: x0, x1 <= w - 1 and both rows are w long.
    unsafe {
        let top = if fx == 0 { *r0.get_unchecked(x0) } else { mix(*r0.get_unchecked(x0), *r0.get_unchecked(x1), fx) };
        if fy == 0 {
            return top;
        }
        let bot = if fx == 0 { *r1.get_unchecked(x0) } else { mix(*r1.get_unchecked(x0), *r1.get_unchecked(x1), fx) };
        mix(top, bot, fy)
    }
}

/// One screen row of the warped window (canvas coordinates).
#[derive(Clone, Copy)]
struct Row {
    /// Source row, 0 = top edge, 1 = bottom edge.
    v: f32,
    /// Source pixels per screen pixel, vertically.
    sy: f32,
    l: f32,
    r: f32,
    /// Vertical edge coverage x global opacity.
    cov: f32,
}

fn fill_row(line: &mut [u32], ux0: usize, ux1: usize, row: Option<Row>, tex: &[Tex]) {
    line[ux0..ux1].fill(0);
    let Some(row) = row else { return };
    let width = row.r - row.l;
    if width < 0.05 || row.cov <= 0.0 {
        return;
    }
    // Trilinear: pick the two mip levels around the squeeze factor.
    let squeeze = (tex[0].w as f32 / width).max(row.sy).max(1.0);
    let lf = squeeze.log2().min((tex.len() - 1) as f32);
    let lev = lf as usize;
    let t = lf - lev as f32;
    let second = t > 0.02 && lev + 1 < tex.len();
    let ta = tex[lev];
    let tb = if second { tex[lev + 1] } else { ta };
    let (a0, a1, afy) = ta.rows(row.v * ta.h as f32 - 0.5);
    let (b0, b1, bfy) = tb.rows(row.v * tb.h as f32 - 0.5);
    let ft = (t * 256.0) as u32;
    let (dua, dub) = (ta.w as f32 / width, tb.w as f32 / width);
    let xs = (row.l.floor().max(0.0) as usize).min(line.len());
    let xe = (row.r.ceil().max(0.0) as usize).min(line.len());
    if xe <= xs {
        return;
    }
    let inner = (row.cov * 256.0 + 0.5) as u32;
    let off = xs as f32 + 0.5 - row.l;
    let (mut ua, mut ub) = (off * dua - 0.5, off * dub - 0.5);
    let last = xe - 1;
    for (x, d) in (xs..xe).zip(line[xs..xe].iter_mut()) {
        let mut p = sample(a0, a1, afy, ua, ta.w);
        if second {
            p = mix(p, sample(b0, b1, bfy, ub, tb.w), ft);
        }
        ua += dua;
        ub += dub;
        // Only the two edge pixels are partly covered.
        let c = if x == xs || x == last {
            let xf = x as f32;
            let cx = ((xf + 1.0).min(row.r) - xf.max(row.l)).clamp(0.0, 1.0);
            (cx * row.cov * 256.0 + 0.5) as u32
        } else {
            inner
        };
        *d = if c >= 256 { p } else { fade(p, c) };
    }
}

// ---------------------------------------------------------------- capture

struct Snapshot {
    hwnd: isize,
    /// Screen rect the pixels came from (the window's visible frame).
    frame: RECT,
    w: usize,
    h: usize,
    px: Vec<u32>,
    /// How it was taken (decides the acrylic layer under it).
    look: Look,
}

/// Where a window is (or comes back to), as the app knows it.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    /// Window rect, with the invisible resize borders.
    pub win: RECT,
    /// Visible frame (`DWMWA_EXTENDED_FRAME_BOUNDS`), or `win` when unknown.
    pub frame: RECT,
    /// `frame` really came from DWM (the window was seen on screen).
    pub frame_known: bool,
    /// Corner radius in pixels (0 = square corners, e.g. maximized).
    pub radius: f32,
}

fn monitor_of(r: RECT) -> RECT {
    unsafe {
        let hmon = MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(hmon, &mut mi);
        mi.rcMonitor
    }
}

fn monitors() -> Vec<RECT> {
    unsafe extern "system" fn add(_: HMONITOR, _: HDC, r: *mut RECT, data: LPARAM) -> windows::core::BOOL {
        // SAFETY: `data` is the Vec below, alive for the whole (synchronous) enumeration.
        if let (Some(v), Some(r)) = ((data.0 as *mut Vec<RECT>).as_mut(), r.as_ref()) {
            v.push(*r);
        }
        TRUE
    }
    let mut v: Vec<RECT> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut v as *mut Vec<RECT> as isize));
    }
    v
}

fn virtual_screen() -> RECT {
    unsafe {
        let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        RECT { left: x, top: y, right: x + GetSystemMetrics(SM_CXVIRTUALSCREEN), bottom: y + GetSystemMetrics(SM_CYVIRTUALSCREEN) }
    }
}

fn intersect(a: RECT, b: RECT) -> RECT {
    RECT { left: a.left.max(b.left), top: a.top.max(b.top), right: a.right.min(b.right), bottom: a.bottom.min(b.bottom) }
}

fn union(a: RECT, b: RECT) -> RECT {
    RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) }
}

/// Overlay area of an animation between `from` (window) and `icon`: both rects, clipped to the
/// monitors they are on (the window's and the dock's, which may differ) and the virtual screen.
/// Never a whole monitor: for every monitor it would cover, one edge row/column is left out.
fn anim_area(from: RECT, icon: RECT) -> RECT {
    let mons = union(monitor_of(from), monitor_of(icon));
    let mut b = intersect(intersect(union(from, icon), mons), virtual_screen());
    for m in monitors() {
        if b.left <= m.left && b.top <= m.top && b.right >= m.right && b.bottom >= m.bottom {
            // Shave an edge that coincides with the monitor's (costs one pixel row at most).
            if b.top == m.top {
                b.top += 1;
            } else if b.bottom == m.bottom {
                b.bottom -= 1;
            } else if b.left == m.left {
                b.left += 1;
            } else if b.right == m.right {
                b.right -= 1;
            } else {
                // The area reaches past the monitor on every side (several monitors): cut along
                // the monitor edge that takes the least of the animation path (window, icon) away.
                let cuts = [
                    RECT { bottom: m.top + 1, ..b },
                    RECT { top: m.bottom - 1, ..b },
                    RECT { right: m.left + 1, ..b },
                    RECT { left: m.right - 1, ..b },
                ];
                let loss = |s: RECT| (rect_area(intersect(from, s)) + rect_area(intersect(icon, s)), rect_area(s));
                let best = (0..4).min_by_key(|&i| loss(cuts[i])).unwrap_or(0);
                match best {
                    0 => b.top = m.top + 1,
                    1 => b.bottom = m.bottom - 1,
                    2 => b.left = m.left + 1,
                    _ => b.right = m.right - 1,
                }
            }
        }
    }
    b
}

fn rect_area(r: RECT) -> i64 {
    (r.right - r.left).max(0) as i64 * (r.bottom - r.top).max(0) as i64
}

/// Matte test of a window's pixels (w x h, any size): is much of its centre part-transparent?
/// Large images are sampled on a grid ~160 wide, like the small classification matte.
fn see_through(px: &[u32], w: usize, h: usize) -> bool {
    if px.len() < w * h {
        return false;
    }
    let step = (w / 160).max(1);
    let (mut n, mut part) = (0usize, 0usize);
    for y in (h / 8..h * 7 / 8).step_by(step) {
        for x in (w / 8..w * 7 / 8).step_by(step) {
            let a = px[y * w + x] >> 24;
            n += 1;
            if a > 24 && a < 232 {
                part += 1;
            }
        }
    }
    part * 5 > n
}

/// Never exactly a whole monitor: a topmost monitor-sized window makes the shell report a "fullscreen app".
fn not_fullscreen(mut r: RECT, mon: RECT) -> RECT {
    r.top = r.top.max(mon.top + 1);
    r
}

fn size_rect(r: RECT) -> RECT {
    RECT { left: 0, top: 0, right: r.right - r.left, bottom: r.bottom - r.top }
}

/// Screen area captured for a window frame: clipped to its monitor, never a whole monitor.
fn capture_rect(frame: RECT) -> RECT {
    let mon = monitor_of(frame);
    not_fullscreen(intersect(frame, mon), mon)
}

/// Point thumbnail `th` at the part of the window under `cap`, drawn into dest of its host
/// window. `win` = its window rect, `frame` = its visible frame. The source rect counts from the
/// window rect's corner (invisible resize borders included), in the thumbnail's own pixels: its
/// size is the visible frame's on Win11 (or the window's), so one screen pixel is one source
/// pixel, except for a DPI-scaled app (a smaller source: scale by size / frame). Scaled by size
/// / window rect instead, the copy came out ~2% stretched; from the frame's corner, shifted by
/// the border (13 px on a maximized window).
unsafe fn place_thumb(th: isize, win: RECT, frame: RECT, cap: RECT, dest: RECT, visible: bool) -> bool {
    let Ok(size) = DwmQueryThumbnailSourceSize(th) else { return false };
    let near = |a: i32, b: i32| (a - b).abs() <= 1;
    let (fw, fh) = ((frame.right - frame.left).max(1), (frame.bottom - frame.top).max(1));
    let (ww, wh) = ((win.right - win.left).max(1), (win.bottom - win.top).max(1));
    let one = (near(size.cx, fw) && near(size.cy, fh)) || (near(size.cx, ww) && near(size.cy, wh));
    let (kx, ky) = if one { (1.0, 1.0) } else { (size.cx as f32 / fw as f32, size.cy as f32 / fh as f32) };
    let source = RECT {
        left: ((cap.left - win.left) as f32 * kx).round() as i32,
        top: ((cap.top - win.top) as f32 * ky).round() as i32,
        right: ((cap.right - win.left) as f32 * kx).round() as i32,
        bottom: ((cap.bottom - win.top) as f32 * ky).round() as i32,
    };
    let props = DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY,
        rcDestination: dest,
        rcSource: source,
        opacity: 255,
        fVisible: visible.into(),
        fSourceClientAreaOnly: false.into(),
    };
    DwmUpdateThumbnailProperties(th, &props).is_ok()
}

/// The prepared capture view (window + thumbnail), for the event hook.
static PREP_SRC: AtomicIsize = AtomicIsize::new(0);
static PREP_THUMB: AtomicIsize = AtomicIsize::new(0);
static PREP_VIEW: AtomicIsize = AtomicIsize::new(0);
/// Blur window to show under the view on reveal (see-through apps; 0 = none).
static PREP_GLASS: AtomicIsize = AtomicIsize::new(0);
/// Tick (ms) the hook revealed the capture view; 0 = not revealed. While set, `prepare` must not
/// move the view to the next active window: Windows activates it (and fires location events
/// that are handled *before* the minimize event) right as the old window leaves.
static PREP_REVEALED: AtomicU32 = AtomicU32::new(0);

fn tick() -> u32 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount() }.max(1)
}

/// Called straight from the minimize event hook (before any message hop): if `src` is the
/// prepared window, show its thumbnail now, so it covers the spot the window just left, and lift
/// it above everything: Windows activates the next window at once, which would cover it.
pub fn reveal_prepared(src: HWND) {
    let th = PREP_THUMB.load(Ordering::Relaxed);
    if th != 0 && PREP_SRC.load(Ordering::Relaxed) == src.0 as isize {
        let props = DWM_THUMBNAIL_PROPERTIES { dwFlags: DWM_TNP_VISIBLE, fVisible: true.into(), ..Default::default() };
        PREP_REVEALED.store(tick(), Ordering::Relaxed);
        unsafe {
            let view = HWND(PREP_VIEW.load(Ordering::Relaxed) as *mut _);
            let _ = SetWindowPos(view, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER);
            // See-through app: its acrylic blur goes with it, so the blur comes in right under the
            // view (already placed and sized, only shown now: no DWM work while it waits).
            let glass = PREP_GLASS.load(Ordering::Relaxed);
            if glass != 0 {
                let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW;
                let _ = SetWindowPos(HWND(glass as *mut _), Some(view), 0, 0, 0, 0, flags);
            }
            let _ = DwmUpdateThumbnailProperties(th, &props);
        }
    }
}

/// Paint the matte window: left half black, right half white.
pub fn paint_matte(hwnd: HWND, hdc: HDC) {
    unsafe {
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let half = rc.right / 2;
        FillRect(hdc, &RECT { right: half, ..rc }, HBRUSH(GetStockObject(BLACK_BRUSH).0));
        FillRect(hdc, &RECT { left: half, ..rc }, HBRUSH(GetStockObject(WHITE_BRUSH).0));
    }
}

/// Difference matting: the same window composed over black (`b`) and over white (`w`).
/// alpha = 255 - (w - b); premultiplied color = the black composite.
fn unmatte(both: &[u32], cw: usize, ch: usize) -> Vec<u32> {
    let mut out = vec![0u32; cw * ch];
    for y in 0..ch {
        let row = &both[y * 2 * cw..][..2 * cw];
        let (bl, wh) = row.split_at(cw);
        for ((o, &b), &w) in out[y * cw..][..cw].iter_mut().zip(bl).zip(wh) {
            let c = |p: u32, s: u32| ((p >> s) & 0xff) as i32;
            let d = ((c(w, 16) - c(b, 16)) + (c(w, 8) - c(b, 8)) + (c(w, 0) - c(b, 0))) / 3;
            let a = (255 - d).clamp(0, 255);
            let (r, g, bb) = (c(b, 16).min(a), c(b, 8).min(a), c(b, 0).min(a));
            *o = (a as u32) << 24 | (r as u32) << 16 | (g as u32) << 8 | bb as u32;
        }
    }
    out
}

/// Crop the faint border/shadow ring a thumbnail shows when the visible frame is unknown:
/// up to `max` px per side, while a whole edge row/column stays below `thresh` alpha.
/// Returns (left, top, right, bottom) insets.
fn trim(px: &[u32], w: usize, h: usize, max: usize, thresh: u32) -> (usize, usize, usize, usize) {
    // Border pixels: faint, or solid black (DWM draws the invisible resize border black).
    let border = |p: u32| p >> 24 < thresh || ((p >> 16) & 0xff).max((p >> 8) & 0xff).max(p & 0xff) <= 6;
    let faint_col = |x: usize| (0..h).step_by(3).all(|y| border(px[y * w + x]));
    let faint_row = |y: usize| px[y * w..][..w].iter().step_by(3).all(|&p| border(p));
    let max = max.min(w / 4).min(h / 4);
    let l = (0..max).take_while(|&x| faint_col(x)).count();
    let r = (0..max).take_while(|&x| faint_col(w - 1 - x)).count();
    let t = (0..max).take_while(|&y| faint_row(y)).count();
    let b = (0..max).take_while(|&y| faint_row(h - 1 - y)).count();
    (l, t, r, b)
}

/// Width of a window's invisible resize border (physical px on its monitor); 0 = it has none
/// (frameless / popup windows, whose edge is real content).
fn invisible_border(src: HWND) -> usize {
    unsafe {
        let style = GetWindowLongW(src, GWL_STYLE) as u32;
        let (mut dx, mut dy) = (96u32, 96u32);
        let hmon = MonitorFromWindow(src, MONITOR_DEFAULTTONEAREST);
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let dpi = dx.max(96);
        let pad = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        let frame = if style & WS_THICKFRAME.0 != 0 {
            GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi)
        } else if style & WS_CAPTION.0 == WS_CAPTION.0 || style & WS_DLGFRAME.0 != 0 {
            GetSystemMetricsForDpi(SM_CXFIXEDFRAME, dpi)
        } else {
            return 0;
        };
        // DWM draws one pixel of it (the visible 1 px border line).
        (frame + pad - 1).max(0) as usize
    }
}

/// Insets to drop from a matted snapshot whose visible frame is unknown: only the window's
/// invisible resize border, and only when it shows the border pattern (faint or solid black)
/// on the left, right and bottom alike. A dark app edge alone is never cut.
fn border_trim(px: &[u32], w: usize, h: usize, border: usize) -> Option<(usize, usize, usize, usize)> {
    if border == 0 {
        return None;
    }
    let (l, t, r, b) = trim(px, w, h, border + 2, 160);
    let full = |m: usize| m + 1 >= border;
    if !(full(l) && full(r) && full(b)) {
        return None;
    }
    // Black content right behind the border would read as a wider border: cut the border only.
    let cut = |m: usize| m.min(border);
    // Windows with a caption have no invisible border at the top.
    let t = if full(t) { cut(t) } else { 0 };
    Some((cut(l), t, cut(r), cut(b)))
}

/// Shrink a snapshot to at most MAX_SNAP_PX (box halving, then bilinear for the rest).
fn downscale(px: Vec<u32>, w: usize, h: usize, threads: usize) -> (Vec<u32>, usize, usize) {
    let (mut px, mut w, mut h) = (px, w, h);
    while w * h > 4 * MAX_SNAP_PX {
        let l = half(w, h, &px);
        (px, w, h) = (l.px, l.w, l.h);
    }
    if w * h <= MAX_SNAP_PX {
        return (px, w, h);
    }
    let k = (MAX_SNAP_PX as f64 / (w * h) as f64).sqrt();
    let (nw, nh) = (((w as f64 * k) as usize).max(1), ((h as f64 * k) as usize).max(1));
    let (sx, sy) = (w as f32 / nw as f32, h as f32 / nh as f32);
    let mut out = vec![0u32; nw * nh];
    let tex = Tex { w, h, px: &px };
    let per = nh.div_ceil(threads.max(1));
    std::thread::scope(|s| {
        for (i, chunk) in out.chunks_mut(per * nw).enumerate() {
            s.spawn(move || {
                for (j, line) in chunk.chunks_mut(nw).enumerate() {
                    let y = i * per + j;
                    let (r0, r1, fy) = tex.rows((y as f32 + 0.5) * sy - 0.5);
                    for (x, d) in line.iter_mut().enumerate() {
                        *d = sample(r0, r1, fy, (x as f32 + 0.5) * sx - 0.5, w);
                    }
                }
            });
        }
    });
    (out, nw, nh)
}

/// Read a screen area (the composed desktop) into opaque BGRA pixels.
unsafe fn read_screen(r: RECT) -> Option<Vec<u32>> {
    let sdc = GetDC(None);
    if sdc.is_invalid() {
        return None;
    }
    let out = read_dib(
        r.right - r.left,
        r.bottom - r.top,
        |mdc, w, h| BitBlt(mdc, 0, 0, w, h, Some(sdc), r.left, r.top, SRCCOPY | CAPTUREBLT).is_ok(),
        |px| px.iter().map(|p| p | 0xff00_0000).collect(),
    );
    ReleaseDC(None, sdc);
    out
}

/// Render a window the way DWM composes it (PW_RENDERFULLCONTENT: includes its DWM thumbnails),
/// even when it is off-screen; `read` turns the pixels into the result.
unsafe fn print_window<R>(hwnd: HWND, w: i32, h: i32, read: impl FnOnce(&[u32]) -> R) -> Option<R> {
    read_dib(w, h, |mdc, _, _| PrintWindow(hwnd, mdc, PRINT_WINDOW_FLAGS(2)).as_bool(), read)
}

/// Run `draw` into a fresh 32-bit top-down DIB and `read` its pixels in place (no copy of the
/// whole bitmap first: a matte reads the black | white DIB straight into the snapshot).
unsafe fn read_dib<R>(w: i32, h: i32, draw: impl FnOnce(HDC, i32, i32) -> bool, read: impl FnOnce(&[u32]) -> R) -> Option<R> {
    if w < 1 || h < 1 {
        return None;
    }
    let mdc = CreateCompatibleDC(None);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let out = match CreateDIBSection(Some(mdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
        Ok(bmp) => {
            let old = SelectObject(mdc, bmp.into());
            let ok = draw(mdc, w, h);
            let v = if ok && !bits.is_null() {
                Some(read(std::slice::from_raw_parts(bits as *const u32, (w * h) as usize)))
            } else {
                None
            };
            SelectObject(mdc, old);
            let _ = DeleteObject(bmp.into());
            v
        }
        Err(_) => None,
    };
    let _ = DeleteDC(mdc);
    out
}

/// How a window's pixels are taken for the genie.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Look {
    /// Solid window: read from the screen.
    Opaque,
    /// Real per-pixel alpha in its thumbnail: matted.
    Alpha,
    /// See-through at a known opacity that its thumbnail doesn't show (a layered window's alpha):
    /// matted, then its background made see-through at that opacity.
    Keyed(f32),
    /// Windows Terminal at its `opacity` (true = acrylic: blurred behind). Its thumbnail renders
    /// solid, so the background is keyed out at the opacity it really shows (`see_through`).
    Tinted(f32, bool),
}

impl Look {
    /// Opacity the background is really seen with. Acrylic darkens more than its tint opacity: its
    /// luminosity layer adds about 23 % of the rest (measured on Terminal: setting 30 % → 46 %).
    fn see_through(self) -> Option<f32> {
        match self {
            Look::Keyed(o) | Look::Tinted(o, false) => Some(o),
            Look::Tinted(o, true) => Some(o + (1.0 - o) * 0.23),
            _ => None,
        }
    }

    /// Blurred behind (acrylic).
    fn blurred(self) -> bool {
        matches!(self, Look::Tinted(_, true))
    }
}

unsafe fn set_thumb_opacity(th: isize, o: f32) {
    let props = DWM_THUMBNAIL_PROPERTIES { dwFlags: DWM_TNP_OPACITY, opacity: (o.clamp(0.0, 1.0) * 255.0) as u8, ..Default::default() };
    let _ = DwmUpdateThumbnailProperties(th, &props);
}

/// A layered window's own alpha (read fresh every time: it may be fading in or out).
fn layered_opacity(src: HWND) -> Option<f32> {
    unsafe {
        let (mut a, mut flags) = (0u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
        if GetLayeredWindowAttributes(src, None, Some(&mut a), Some(&mut flags)).is_ok() && (flags.0 & LWA_ALPHA.0) != 0 && a < 250 {
            return Some((a as f32 / 255.0).max(0.05));
        }
    }
    None
}

/// Minimal tolerant JSON reader (comments and trailing commas allowed, as in Windows Terminal's
/// settings.json). Only what the genie needs; never panics on bad input.
mod json {
    pub enum Value {
        Null,
        Bool(bool),
        Num(f64),
        Str(String),
        Arr(Vec<Value>),
        Obj(Vec<(String, Value)>),
    }

    impl Value {
        /// Direct member `k` of an object (the last one wins, like the Terminal's parser).
        pub fn get(&self, k: &str) -> Option<&Value> {
            match self {
                Value::Obj(m) => m.iter().rev().find(|(n, _)| n == k).map(|(_, v)| v),
                _ => None,
            }
        }
        pub fn num(&self) -> Option<f64> {
            match self {
                Value::Num(n) => Some(*n),
                _ => None,
            }
        }
        pub fn bool(&self) -> Option<bool> {
            match self {
                Value::Bool(b) => Some(*b),
                _ => None,
            }
        }
        pub fn str(&self) -> Option<&str> {
            match self {
                Value::Str(s) => Some(s),
                _ => None,
            }
        }
        pub fn arr(&self) -> Option<&[Value]> {
            match self {
                Value::Arr(a) => Some(a),
                _ => None,
            }
        }
    }

    pub fn parse(s: &str) -> Option<Value> {
        let s = s.strip_prefix('\u{feff}').unwrap_or(s);
        P { b: s.as_bytes(), i: 0 }.value(0)
    }

    struct P<'a> {
        b: &'a [u8],
        i: usize,
    }

    impl P<'_> {
        fn peek(&self) -> Option<u8> {
            self.b.get(self.i).copied()
        }

        /// Skip whitespace and comments.
        fn ws(&mut self) {
            loop {
                match (self.peek(), self.b.get(self.i + 1)) {
                    (Some(b' ' | b'\t' | b'\r' | b'\n'), _) => self.i += 1,
                    (Some(b'/'), Some(b'/')) => {
                        while let Some(c) = self.peek() {
                            self.i += 1;
                            if c == b'\n' {
                                break;
                            }
                        }
                    }
                    (Some(b'/'), Some(b'*')) => {
                        self.i += 2;
                        while self.i < self.b.len() && !(self.b[self.i] == b'*' && self.b.get(self.i + 1) == Some(&b'/')) {
                            self.i += 1;
                        }
                        self.i = (self.i + 2).min(self.b.len());
                    }
                    _ => return,
                }
            }
        }

        fn value(&mut self, depth: u32) -> Option<Value> {
            if depth > 64 {
                return None;
            }
            self.ws();
            match self.peek()? {
                b'{' => {
                    self.i += 1;
                    let mut m = Vec::new();
                    loop {
                        self.ws();
                        match self.peek()? {
                            b'}' => {
                                self.i += 1;
                                return Some(Value::Obj(m));
                            }
                            b',' => self.i += 1,
                            b'"' => {
                                let k = self.string()?;
                                self.ws();
                                if self.peek()? != b':' {
                                    return None;
                                }
                                self.i += 1;
                                let v = self.value(depth + 1)?;
                                m.push((k, v));
                            }
                            _ => return None,
                        }
                    }
                }
                b'[' => {
                    self.i += 1;
                    let mut a = Vec::new();
                    loop {
                        self.ws();
                        match self.peek()? {
                            b']' => {
                                self.i += 1;
                                return Some(Value::Arr(a));
                            }
                            b',' => self.i += 1,
                            _ => a.push(self.value(depth + 1)?),
                        }
                    }
                }
                b'"' => self.string().map(Value::Str),
                b't' => self.word("true", Value::Bool(true)),
                b'f' => self.word("false", Value::Bool(false)),
                b'n' => self.word("null", Value::Null),
                _ => {
                    let start = self.i;
                    while self.peek().is_some_and(|c| c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.' | b'e' | b'E')) {
                        self.i += 1;
                    }
                    std::str::from_utf8(&self.b[start..self.i]).ok()?.parse().ok().map(Value::Num)
                }
            }
        }

        fn word(&mut self, w: &str, v: Value) -> Option<Value> {
            if self.b[self.i..].starts_with(w.as_bytes()) {
                self.i += w.len();
                Some(v)
            } else {
                None
            }
        }

        fn string(&mut self) -> Option<String> {
            self.i += 1;
            let mut buf = Vec::new();
            loop {
                let c = self.peek()?;
                self.i += 1;
                match c {
                    b'"' => return Some(String::from_utf8_lossy(&buf).into_owned()),
                    b'\\' => {
                        let e = self.peek()?;
                        self.i += 1;
                        match e {
                            b'n' => buf.push(b'\n'),
                            b't' => buf.push(b'\t'),
                            b'r' => buf.push(b'\r'),
                            b'b' => buf.push(8),
                            b'f' => buf.push(12),
                            b'u' => {
                                let hex = std::str::from_utf8(self.b.get(self.i..self.i + 4)?).ok()?;
                                self.i += 4;
                                let ch = char::from_u32(u32::from_str_radix(hex, 16).ok()?).unwrap_or('\u{fffd}');
                                let mut tmp = [0u8; 4];
                                buf.extend_from_slice(ch.encode_utf8(&mut tmp).as_bytes());
                            }
                            other => buf.push(other),
                        }
                    }
                    _ => buf.push(c),
                }
            }
        }
    }
}

/// Windows Terminal's window opacity from its settings.json: the default profile's `opacity`
/// (0–100), falling back to `profiles.defaults`; acrylic without an explicit opacity = its legacy
/// `acrylicOpacity` or 50 %. `unfocusedAppearance` is a nested object and so never read.
/// Also whether it is acrylic: `(opacity, acrylic)`.
fn terminal_settings_look(s: &str) -> Option<(f32, bool)> {
    let root = json::parse(s)?;
    let profiles = root.get("profiles");
    let (defaults, list) = match profiles {
        Some(p @ json::Value::Obj(_)) => (p.get("defaults"), p.get("list").and_then(|l| l.arr())),
        Some(p) => (None, p.arr()),
        None => (None, None),
    };
    let guid = root.get("defaultProfile").and_then(|g| g.str());
    let profile = guid.and_then(|g| list?.iter().find(|p| p.get("guid").and_then(|v| v.str()).is_some_and(|v| v.eq_ignore_ascii_case(g))));
    let get = |k: &str| profile.and_then(|p| p.get(k)).or_else(|| defaults.and_then(|d| d.get(k)));
    let acrylic = get("useAcrylic").and_then(|v| v.bool()).unwrap_or(false);
    let o = match get("opacity").and_then(|v| v.num()) {
        Some(v) if v < 100.0 => Some(v / 100.0),
        Some(_) => None,
        None if acrylic => Some(get("acrylicOpacity").and_then(|v| v.num()).unwrap_or(0.5)),
        None => None,
    };
    o.map(|o| ((o as f32).clamp(0.05, 1.0), acrylic))
}

/// Last parsed Terminal settings: (file, modified time, (opacity, acrylic)).
type TermCache = Option<(std::path::PathBuf, Option<std::time::SystemTime>, Option<(f32, bool)>)>;

fn terminal_opacity(cache: &mut TermCache) -> Option<(f32, bool)> {
    let base = std::env::var("LOCALAPPDATA").ok()?;
    for rel in [
        r"Packages\Microsoft.WindowsTerminal_8wekyb3d8bbwe\LocalState\settings.json",
        r"Packages\Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe\LocalState\settings.json",
        r"Microsoft\Windows Terminal\settings.json",
    ] {
        let path = std::path::Path::new(&base).join(rel);
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        let mtime = meta.modified().ok();
        if let Some((p, t, v)) = cache {
            if *p == path && *t == mtime {
                return *v;
            }
        }
        let v = std::fs::read_to_string(&path).ok().and_then(|s| terminal_settings_look(&s));
        *cache = Some((path, mtime, v));
        return v;
    }
    None
}

fn unpremul(p: u32) -> [i32; 3] {
    let a = (p >> 24) as i32;
    if a == 255 {
        return [((p >> 16) & 0xff) as i32, ((p >> 8) & 0xff) as i32, (p & 0xff) as i32];
    }
    if a == 0 {
        return [0; 3];
    }
    let c = |s: u32| (((p >> s) & 0xff) as i32 * 255 / a).min(255);
    [c(16), c(8), c(0)]
}

/// Background colours of a see-through app: the dominant colour of the whole window, plus the
/// dominant colour of its top band (tab row).
fn background_colors(px: &[u32], w: usize, h: usize) -> Vec<[i32; 3]> {
    let dominant = |y0: usize, y1: usize| -> Option<[i32; 3]> {
        let key = |c: [i32; 3]| ((c[0] >> 4) << 8 | (c[1] >> 4) << 4 | (c[2] >> 4)) as usize;
        let mut hist = vec![0u32; 4096];
        let mut best = (0u32, 0usize);
        for y in (y0..y1).step_by(2) {
            for &p in px[y * w..][..w].iter().step_by(2) {
                if p >> 24 < 200 {
                    continue;
                }
                let k = key(unpremul(p));
                hist[k] += 1;
                if hist[k] > best.0 {
                    best = (hist[k], k);
                }
            }
        }
        if best.0 == 0 {
            return None;
        }
        // Mean exact colour of that bucket.
        let (mut sum, mut n) = ([0i64; 3], 0i64);
        for y in (y0..y1).step_by(2) {
            for &p in px[y * w..][..w].iter().step_by(2) {
                let c = unpremul(p);
                if p >> 24 >= 200 && key(c) == best.1 {
                    for i in 0..3 {
                        sum[i] += c[i] as i64;
                    }
                    n += 1;
                }
            }
        }
        Some([(sum[0] / n) as i32, (sum[1] / n) as i32, (sum[2] / n) as i32])
    };
    let band = (h / 14).max(8).min(h);
    [dominant(0, h), dominant(0, band)].into_iter().flatten().collect()
}

/// How much a colour is foreground (text, tabs, highlights): 0 = background, 1 = clearly not
/// (antialiased text edges blend smoothly in between).
fn foreground(c: [i32; 3], bgs: &[[i32; 3]]) -> f32 {
    let d = bgs.iter().map(|b| (c[0] - b[0]).abs().max((c[1] - b[1]).abs()).max((c[2] - b[2]).abs())).min().unwrap_or(255) as f32;
    ((d - 6.0) / 50.0).clamp(0.0, 1.0)
}

/// Run `f(first_row, rows)` over horizontal bands of a `w`-wide image on up to `threads` cores.
fn par_rows<T: Send>(px: &mut [T], w: usize, threads: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let h = px.len() / w.max(1);
    let band = h.div_ceil(threads.max(1)).max(1);
    std::thread::scope(|s| {
        for (i, chunk) in px.chunks_mut(band * w).enumerate() {
            let f = &f;
            s.spawn(move || f(i * band, chunk));
        }
    });
}

/// Make the background of a see-through app transparent at opacity `o`, keep everything else
/// (text, tabs, highlights) solid.
fn key_background(px: &mut [u32], w: usize, h: usize, o: f32, threads: usize) {
    let bgs = background_colors(px, w, h);
    if bgs.is_empty() {
        return;
    }
    par_rows(px, w, threads, |_, rows| {
        for p in rows.iter_mut() {
            let a0 = (*p >> 24) as f32 / 255.0;
            if a0 <= 0.0 {
                continue;
            }
            let c = unpremul(*p);
            let a = (o + (1.0 - o) * foreground(c, &bgs)) * a0;
            let k = |v: i32| ((v as f32 * a) + 0.5) as u32;
            *p = ((a * 255.0 + 0.5) as u32) << 24 | k(c[0]) << 16 | k(c[1]) << 8 | k(c[2]);
        }
    });
}

// ---------------------------------------------------------------- canvas

/// The overlay's pixels: a DIB pushed with UpdateLayeredWindowIndirect (dirty area only).
struct Canvas {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    /// Area drawn last frame (cleared this frame).
    last: Option<RECT>,
    fresh: bool,
    /// The warp's helper threads, made on its first frame and kept for this animation.
    workers: Option<Workers>,
}

impl Canvas {
    fn new(r: RECT) -> Option<Canvas> {
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w < 1 || h < 1 {
            return None;
        }
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            if bits.is_null() {
                let _ = DeleteObject(bmp.into());
                let _ = DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp.into());
            Some(Canvas { dc, bmp, old, bits: bits as *mut u32, x: r.left, y: r.top, w, h, last: None, fresh: true, workers: None })
        }
    }

    fn present(&mut self, hwnd: HWND, dirty: RECT) {
        unsafe {
            let pt = POINT { x: self.x, y: self.y };
            let sz = SIZE { cx: self.w, cy: self.h };
            let zero = POINT::default();
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            let info = UPDATELAYEREDWINDOWINFO {
                cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                hdcDst: HDC::default(),
                pptDst: &pt,
                psize: &sz,
                hdcSrc: self.dc,
                pptSrc: &zero,
                crKey: COLORREF(0),
                pblend: &blend,
                dwFlags: ULW_ALPHA,
                // First frame: the whole surface (the window still has its old size).
                prcDirty: if self.fresh { std::ptr::null() } else { &dirty },
            };
            let _ = UpdateLayeredWindowIndirect(hwnd, &info);
        }
        self.fresh = false;
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Helper threads for the CPU warp, kept for one animation (they live in its canvas): a fresh set
/// of scoped threads every frame meant up to 7 thread creations per frame at 165 frames/s. Jobs
/// are handed out by index; `run` returns only when all of them are done.
struct Workers {
    shared: std::sync::Arc<WorkShared>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

struct WorkShared {
    state: std::sync::Mutex<WorkState>,
    go: std::sync::Condvar,
    done: std::sync::Condvar,
}

#[derive(Default)]
struct WorkState {
    /// The running job (lifetime erased: `run` waits until no worker uses it any more).
    job: Option<JobPtr>,
    /// Indices of this round: next to hand out, how many, how many not finished.
    next: usize,
    jobs: usize,
    left: usize,
    quit: bool,
}

#[derive(Clone, Copy)]
struct JobPtr(*const (dyn Fn(usize) + Sync));
// SAFETY: points at a Sync closure that outlives every call (see `Workers::run`).
unsafe impl Send for JobPtr {}

impl Workers {
    fn new(n: usize) -> Workers {
        let shared = std::sync::Arc::new(WorkShared { state: Default::default(), go: Default::default(), done: Default::default() });
        let threads = (0..n)
            .map(|_| {
                let sh = shared.clone();
                std::thread::spawn(move || loop {
                    let (job, i) = {
                        let mut st = sh.state.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if st.quit {
                                return;
                            }
                            if let Some(job) = st.job.filter(|_| st.next < st.jobs) {
                                st.next += 1;
                                break (job, st.next - 1);
                            }
                            st = sh.go.wait(st).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    // SAFETY: `run` keeps the closure alive until `left` reaches 0.
                    unsafe { (*job.0)(i) };
                    sh.finished();
                })
            })
            .collect();
        Workers { shared, threads }
    }

    /// Run `f(0..n)` on the workers and the calling thread; returns when all are done.
    fn run(&self, n: usize, f: &(dyn Fn(usize) + Sync)) {
        let sh = &*self.shared;
        // SAFETY: only the lifetime is erased; the pointer is dropped below before `f` can end.
        let job = JobPtr(unsafe { std::mem::transmute::<&(dyn Fn(usize) + Sync), &'static (dyn Fn(usize) + Sync)>(f) } as *const _);
        {
            let mut st = sh.state.lock().unwrap_or_else(|e| e.into_inner());
            *st = WorkState { job: Some(job), next: 0, jobs: n, left: n, quit: false };
        }
        sh.go.notify_all();
        // The calling thread takes jobs too.
        loop {
            let i = {
                let mut st = sh.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.next >= st.jobs {
                    break;
                }
                st.next += 1;
                st.next - 1
            };
            f(i);
            sh.finished();
        }
        let mut st = sh.state.lock().unwrap_or_else(|e| e.into_inner());
        while st.left > 0 {
            st = sh.done.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        st.job = None;
    }
}

impl WorkShared {
    fn finished(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.left -= 1;
        if st.left == 0 {
            self.done.notify_all();
        }
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).quit = true;
        self.shared.go.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

// ---------------------------------------------------------------- animation

enum Kind {
    /// Mesh warp of a captured snapshot (+ its mip levels).
    Warp { snap: Rc<Snapshot>, mips: Vec<Level> },
    /// Fallback without a snapshot: one DWM thumbnail zooming between window and icon.
    Zoom { sw: f32, sh: f32 },
}

struct Anim {
    src: HWND,
    kind: Kind,
    win: [f32; 4],
    icon: [f32; 4],
    start: Instant,
    minimize: bool,
    landed: bool,
    landed_at: Option<Instant>,
    /// Held at its first frame while the capture view still covers it (see Genie::step).
    frozen: bool,
    /// The icon is above the window (window on a monitor below the dock's): the top edge leads.
    up: bool,
}

impl Anim {
    fn duration(&self) -> f32 {
        if self.minimize {
            MINIMIZE_SECS
        } else {
            RESTORE_SECS
        }
    }

    /// (p, done): p 0 = the window, 1 = inside the icon.
    fn progress(&self) -> (f32, bool) {
        let t = if self.frozen { 0.0 } else { (self.start.elapsed().as_secs_f32() / self.duration()).min(1.0) };
        (if self.minimize { t } else { 1.0 - t }, t >= 1.0)
    }

    /// Turn around where it is (macOS does this): a restore clicked during the minimize (or the
    /// other way round) continues from the current shape instead of jumping.
    fn reverse(&mut self) {
        let (p, _) = self.progress();
        self.minimize = !self.minimize;
        self.frozen = false;
        self.landed = false;
        self.landed_at = None;
        let t = if self.minimize { p } else { 1.0 - p };
        self.start = Instant::now() - Duration::from_secs_f32(t.clamp(0.0, 1.0) * self.duration());
    }

    /// Screen y of the source row `v` (0 = top edge, 1 = bottom edge) at progress `p`.
    /// The edge nearest the icon leaves first (the bottom one, normally), the other follows.
    fn row_y(&self, v: f32, p: f32) -> f32 {
        let [_, t, _, b] = self.win;
        let [_, it, _, ib] = self.icon;
        let lag = if self.up { v } else { 1.0 - v };
        let s = ease_in_out((p - DELAY * lag) / (1.0 - DELAY));
        lerp(lerp(t, b, v), lerp(it, ib, v), s)
    }

    /// Horizontal span at screen y: an S-curve from the window's width at its far edge to the
    /// icon's width at the icon; `q` bends the funnel in.
    fn span(&self, y: f32, q: f32) -> (f32, f32) {
        let [l, t, r, b] = self.win;
        let [il, it, ir, ib] = self.icon;
        let f = if self.up { (b - y) / (b - ib).max(1.0) } else { (y - t) / (it - t).max(1.0) };
        let k = q * ease_sine(f);
        (lerp(l, il, k), lerp(r, ir, k))
    }

    fn opacity(p: f32) -> f32 {
        1.0 - smoothstep(0.82, 1.0, p)
    }
}

/// Mip chain of a snapshot for the CPU warp (level 0 is the snapshot itself).
fn build_mips(s: &Snapshot) -> Vec<Level> {
    let mut mips: Vec<Level> = Vec::new();
    loop {
        let (w, h, px) = match mips.last() {
            Some(m) => (m.w, m.h, &m.px[..]),
            None => (s.w, s.h, &s.px[..]),
        };
        if w.max(h) <= 24 || mips.len() >= 7 {
            return mips;
        }
        let next = half(w, h, px);
        mips.push(next);
    }
}

/// GPU mesh of one frame: for each source row sample, the screen row it reaches and that row's
/// span, as a triangle strip (canvas pixels, texture uv).
fn warp_vertices(a: &Anim, p: f32, origin: (i32, i32)) -> Vec<crate::ui::genie_gpu::Vertex> {
    use crate::ui::genie_gpu::Vertex;
    let q = ease_in_out(p / BEND);
    let (ox, oy) = (origin.0 as f32, origin.1 as f32);
    let n = ROWS * 2;
    let mut out = Vec::with_capacity((n + 1) * 2);
    let mut last_y = f32::MIN;
    for k in 0..=n {
        let v = k as f32 / n as f32;
        let y = a.row_y(v, p).max(last_y);
        last_y = y;
        let (l, r) = a.span(y, q);
        out.push(Vertex { x: l - ox, y: y - oy, u: 0.0, v });
        out.push(Vertex { x: r - ox, y: y - oy, u: 1.0, v });
    }
    out
}

/// Draw one warp frame into the canvas; returns the dirty area (canvas coordinates).
fn render_warp(a: &Anim, snap: &Snapshot, mips: &[Level], c: &mut Canvas, p: f32, threads: usize) -> Option<RECT> {
    let q = ease_in_out(p / BEND);
    let alpha = Anim::opacity(p);
    let (ox, oy) = (c.x as f32, c.y as f32);
    // Vertical mapping (canvas y per source sample), forced monotonic.
    let mut ys = [0f32; ROWS + 1];
    for (k, y) in ys.iter_mut().enumerate() {
        *y = a.row_y(k as f32 / ROWS as f32, p) - oy;
    }
    for k in 1..=ROWS {
        ys[k] = ys[k].max(ys[k - 1]);
    }
    let (ytop, ybot) = (ys[0], ys[ROWS]);
    let ry0 = (ytop.floor().max(0.0) as i32).min(c.h);
    let ry1 = (ybot.ceil().max(0.0) as i32).min(c.h);
    let mut rows: Vec<Option<Row>> = Vec::with_capacity((ry1 - ry0).max(0) as usize);
    let (mut bx0, mut bx1) = (i32::MAX, i32::MIN);
    let mut k = 0;
    for y in ry0..ry1 {
        let yc = y as f32 + 0.5;
        while k + 1 < ROWS && ys[k + 1] <= yc {
            k += 1;
        }
        let seg = ys[k + 1] - ys[k];
        let (frac, sy) = if seg > 1e-4 {
            (((yc - ys[k]) / seg).clamp(0.0, 1.0), snap.h as f32 / ROWS as f32 / seg)
        } else {
            (0.5, snap.h as f32)
        };
        let v = (k as f32 + frac) / ROWS as f32;
        let (l, r) = a.span(yc + oy, q);
        let (l, r) = (l - ox, r - ox);
        let cov = ((y as f32 + 1.0).min(ybot) - (y as f32).max(ytop)).clamp(0.0, 1.0) * alpha;
        if cov <= 0.0 || r - l < 0.05 {
            rows.push(None);
            continue;
        }
        bx0 = bx0.min(l.floor() as i32);
        bx1 = bx1.max(r.ceil() as i32);
        rows.push(Some(Row { v, sy, l, r, cov }));
    }
    let cur = (bx1 > bx0).then(|| RECT { left: bx0.clamp(0, c.w), top: ry0, right: bx1.clamp(0, c.w), bottom: ry1 });
    let dirty = match (cur, c.last) {
        (Some(a), Some(b)) => RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) },
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => return None,
    };
    c.last = cur;
    if dirty.right <= dirty.left || dirty.bottom <= dirty.top {
        return None;
    }

    let mut tex = Vec::with_capacity(mips.len() + 1);
    tex.push(Tex { w: snap.w, h: snap.h, px: &snap.px });
    tex.extend(mips.iter().map(|m| Tex { w: m.w, h: m.h, px: &m.px }));
    let stride = c.w as usize;
    // SAFETY: the DIB holds w*h pixels and lives as long as the canvas.
    let buf = unsafe { std::slice::from_raw_parts_mut(c.bits, stride * c.h as usize) };
    let (uy0, uy1) = (dirty.top as usize, dirty.bottom as usize);
    let (ux0, ux1) = (dirty.left as usize, dirty.right as usize);
    let band = &mut buf[uy0 * stride..uy1 * stride];
    let n = uy1 - uy0;
    let t = threads.min(n / 64 + 1).max(1);
    let per = n.div_ceil(t);
    let row_at = |y: usize| -> Option<Row> {
        let y = y as i32;
        if y >= ry0 && y < ry1 {
            rows[(y - ry0) as usize]
        } else {
            None
        }
    };
    let (tex, row_at) = (&tex[..], &row_at);
    let work = move |first: usize, chunk: &mut [u32]| {
        for (j, line) in chunk.chunks_mut(stride).enumerate() {
            fill_row(line, ux0, ux1, row_at(first + j), tex);
        }
    };
    // Same bands as before; each is filled by exactly one thread.
    let chunks: Vec<std::sync::Mutex<(usize, &mut [u32])>> = band.chunks_mut(per * stride).enumerate().map(|(i, ch)| std::sync::Mutex::new((uy0 + i * per, ch))).collect();
    let job = |k: usize| {
        let mut g = chunks[k].lock().unwrap_or_else(|e| e.into_inner());
        let (first, ch) = &mut *g;
        work(*first, ch);
    };
    if chunks.len() > 1 {
        let workers = c.workers.get_or_insert_with(|| Workers::new(threads.saturating_sub(1)));
        workers.run(chunks.len(), &job);
    } else if !chunks.is_empty() {
        job(0);
    }
    Some(dirty)
}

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

/// Matte classification of a window (Opaque / Alpha), re-done when the window changes.
struct LookEntry {
    hwnd: isize,
    look: Look,
    size: (i32, i32),
    style: (u32, u32),
    at: Instant,
}

fn window_style(src: HWND) -> (u32, u32) {
    unsafe { (GetWindowLongW(src, GWL_STYLE) as u32, GetWindowLongW(src, GWL_EXSTYLE) as u32) }
}

/// A landed restore waiting for its window's content to be on screen (see `Genie::settled`).
#[derive(Default)]
struct Settle {
    /// The snapshot's samples, where it can be compared with the screen (opaque, same frame).
    want: Option<Vec<[u8; 3]>>,
    rect: RECT,
    last: Option<Vec<[u8; 3]>>,
    still_since: Option<Instant>,
    reads: u32,
}

/// Middle of a window frame that the settle check samples.
fn sample_rect(f: RECT) -> RECT {
    let (w, h) = (f.right - f.left, f.bottom - f.top);
    let (sw, sh) = ((w * 3 / 4).min(SAMPLE_MAX.0), (h * 3 / 4).min(SAMPLE_MAX.1));
    let (x, y) = (f.left + (w - sw) / 2, f.top + (h - sh) / 2);
    RECT { left: x, top: y, right: x + sw, bottom: y + sh }
}

/// Block averages (RGB) of the region `(x0, y0, rw, rh)` of a `w`-wide BGRA image.
fn blocks(px: &[u32], w: usize, x0: usize, y0: usize, rw: usize, rh: usize) -> Vec<[u8; 3]> {
    let (gw, gh) = SAMPLE_GRID;
    let mut out = Vec::with_capacity(gw * gh);
    for by in 0..gh {
        let (ya, yb) = (y0 + by * rh / gh, y0 + ((by + 1) * rh / gh).max(by * rh / gh + 1));
        for bx in 0..gw {
            let (xa, xb) = (x0 + bx * rw / gw, x0 + ((bx + 1) * rw / gw).max(bx * rw / gw + 1));
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for y in (ya..yb).step_by(2) {
                for &p in px.get(y * w + xa..y * w + xb).unwrap_or(&[]).iter().step_by(2) {
                    r += (p >> 16) & 255;
                    g += (p >> 8) & 255;
                    b += p & 255;
                    n += 1;
                }
            }
            let n = n.max(1);
            out.push([(r / n) as u8, (g / n) as u8, (b / n) as u8]);
        }
    }
    out
}

/// Mean difference of two sample sets (0-255).
fn sample_diff(a: &[[u8; 3]], b: &[[u8; 3]]) -> f32 {
    let sum: u32 = a.iter().zip(b).map(|(x, y)| (0..3).map(|i| x[i].abs_diff(y[i]) as u32).sum::<u32>()).sum();
    sum as f32 / (a.len().max(1) * 3) as f32
}

/// One flat colour (no content drawn yet).
fn flat(a: &[[u8; 3]]) -> bool {
    let l = a.iter().map(|c| c[0] as u16 + c[1] as u16 + c[2] as u16);
    l.clone().max().unwrap_or(0) - l.min().unwrap_or(0) < 12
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
        }
    }

    pub fn active(&self) -> bool {
        self.anim.is_some() || self.hold > 0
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

    /// Render the window's thumbnail twice, over black and over white, in an off-screen window
    /// (never visible), read it back with PrintWindow and recover the per-pixel alpha.
    unsafe fn matte(&mut self, src: HWND, win: RECT, frame: RECT, cap: RECT) -> Option<Vec<u32>> {
        self.matte_sized(src, win, frame, cap, cap.right - cap.left, cap.bottom - cap.top)
    }

    /// matte, scaled to cw x ch.
    unsafe fn matte_sized(&mut self, src: HWND, win: RECT, frame: RECT, cap: RECT, cw: i32, ch: i32) -> Option<Vec<u32>> {
        let out = self.print_thumb_with(src, win, frame, cap, cw, ch, 2, |both| unmatte(both, cw as usize, ch as usize))?;
        // Nothing drawn at all = the thumbnail didn't render: use the fallback.
        Some(out).filter(|px: &Vec<u32>| px.iter().step_by(97).any(|p| p >> 24 > 16))
    }

    /// The window's thumbnail rendered off-screen (never visible) `copies` times side by side,
    /// each cw x ch, over the matte window's black | white halves (2 copies: one on each). One copy
    /// is taken as opaque (for a thumbnail without alpha).
    unsafe fn print_thumb(&mut self, src: HWND, win: RECT, frame: RECT, cap: RECT, cw: i32, ch: i32, copies: i32) -> Option<Vec<u32>> {
        let opaque = copies == 1;
        self.print_thumb_with(src, win, frame, cap, cw, ch, copies, |px| if opaque { px.iter().map(|p| p | 0xff00_0000).collect() } else { px.to_vec() })
    }

    /// print_thumb, with `read` taking the pixels straight from the DIB.
    #[allow(clippy::too_many_arguments)]
    unsafe fn print_thumb_with<R>(&mut self, src: HWND, win: RECT, frame: RECT, cap: RECT, cw: i32, ch: i32, copies: i32, read: impl FnOnce(&[u32]) -> R) -> Option<R> {
        let m = self.matte_hwnd;
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN) - copies * cw - 64;
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let t0 = Instant::now();
        let _ = SetWindowPos(m, None, x, y, copies * cw, ch, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW);
        let mut rc = RECT::default();
        let _ = GetClientRect(m, &mut rc);
        let mut out = None;
        if rc.right >= copies * cw && rc.bottom >= ch {
            let _ = RedrawWindow(Some(m), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
            let mut ths = Vec::with_capacity(copies as usize);
            for i in 0..copies {
                if let Ok(th) = DwmRegisterThumbnail(m, src) {
                    ths.push(th);
                    place_thumb(th, win, frame, cap, RECT { left: i * cw, top: 0, right: (i + 1) * cw, bottom: ch }, true);
                }
            }
            if ths.len() == copies as usize {
                let t = Instant::now();
                out = print_window(m, copies * cw, ch, read);
                if crate::util::debug() {
                    crate::util::log(&format!(
                        "genie: print {copies}x {cw}x{ch}: setup {:.1} ms, print {:.1} ms",
                        (t - t0).as_secs_f32() * 1000.0,
                        t.elapsed().as_secs_f32() * 1000.0
                    ));
                }
            }
            for th in ths {
                let _ = DwmUnregisterThumbnail(th);
            }
        }
        let _ = ShowWindow(m, SW_HIDE);
        out
    }

    /// Keep the capture view ready for the active window: shown (fully transparent, its thumbnail
    /// hidden) right below that window, at its frame. When the window minimizes, the event hook
    /// only flips the thumbnail visible (`reveal_prepared`): it fills the window's place in the
    /// very next composition, without a gap where the desktop would blink through.
    pub fn prepare(&mut self, src: HWND, win: RECT, frame: RECT, radius: f32) {
        // Revealed by the hook, its minimize not handled yet: keep it where it is (1 s safety limit).
        let revealed = PREP_REVEALED.load(Ordering::Relaxed);
        if revealed != 0 && tick().wrapping_sub(revealed) < 1000 {
            return;
        }
        // Busy: an animation runs, or the view holds a capture that is about to start one.
        if self.anim.is_some() || self.hold > 0 || (self.snap_shown && self.prepared.is_none()) {
            if crate::util::debug() {
                crate::util::log(&format!(
                    "genie: prepare {:?} skipped (anim={} hold={} shown={} prepared={:?})",
                    src.0,
                    self.anim.is_some(),
                    self.hold,
                    self.snap_shown,
                    self.prepared.map(|p| p.0)
                ));
            }
            return;
        }
        let cap = capture_rect(frame);
        let (cw, ch) = (cap.right - cap.left, cap.bottom - cap.top);
        if cw < 16 || ch < 16 || win.right - win.left < 16 || win.bottom - win.top < 16 {
            return;
        }
        let key = (src.0 as isize, cap);
        unsafe {
            if self.prepared == Some(key) {
                // Same place: only keep it directly under the window (z-order may have changed).
                if GetWindow(src, GW_HWNDNEXT).ok() != Some(self.snap_hwnd) {
                    let _ = SetWindowPos(self.snap_hwnd, Some(src), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
                }
                return;
            }
            if self.prepared.map(|p| p.0) != Some(key.0) || self.snap_thumb == 0 {
                if self.snap_thumb != 0 {
                    let _ = DwmUnregisterThumbnail(self.snap_thumb);
                    self.snap_thumb = 0;
                }
                let Ok(th) = DwmRegisterThumbnail(self.snap_hwnd, src) else {
                    self.hide_snap();
                    return;
                };
                self.snap_thumb = th;
            }
            if !place_thumb(self.snap_thumb, win, frame, cap, size_rect(cap), false) {
                self.hide_snap();
                return;
            }
            let _ = SetWindowPos(self.snap_hwnd, Some(src), cap.left, cap.top, cw, ch, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            let _ = UpdateWindow(self.snap_hwnd);
        }
        self.snap_shown = true;
        self.snap_origin = (cap.left, cap.top);
        self.set_prepared(Some(key));
        let look = self.classify(src, win, frame, cap, false);
        let Some(o) = look.see_through() else { return };
        // A see-through app. Its thumbnail renders it solid (Terminal acrylic / a layered window's
        // alpha aren't in it), so the waiting view shows it at the opacity its background really
        // has, and for acrylic with the live blur under it (shown by the hook).
        unsafe { set_thumb_opacity(self.snap_thumb, o) };
        if look.blurred() {
            if let Some(g) = self.view_glass.as_mut().filter(|_| !crate::ui::backdrop::solid()) {
                g.place(cap.left, cap.top, cw, ch, radius, false);
                PREP_GLASS.store(g.hwnd.0 as isize, Ordering::Relaxed);
            }
        }
    }

    /// The prepared window minimized without a genie (hook already revealed it): hide it again.
    pub fn unreveal(&mut self, src: HWND) {
        if self.prepared.is_some_and(|p| p.0 == src.0 as isize) {
            self.hide_snap();
        }
    }

    fn set_prepared(&mut self, p: Option<(isize, RECT)>) {
        self.prepared = p;
        PREP_REVEALED.store(0, Ordering::Relaxed);
        PREP_GLASS.store(0, Ordering::Relaxed);
        PREP_VIEW.store(self.snap_hwnd.0 as isize, Ordering::Relaxed);
        PREP_SRC.store(p.map_or(0, |p| p.0), Ordering::Relaxed);
        PREP_THUMB.store(if p.is_some() { self.snap_thumb } else { 0 }, Ordering::Relaxed);
    }

    fn cached(&self, src: HWND) -> Option<Rc<Snapshot>> {
        self.cache.iter().rev().find(|s| s.hwnd == src.0 as isize).cloned()
    }

    fn store(&mut self, s: Snapshot) {
        let id = s.hwnd;
        self.cache.retain(|c| c.hwnd != id && unsafe { IsWindow(Some(HWND(c.hwnd as *mut _))).as_bool() });
        self.cache.push(Rc::new(s));
        // Oldest first, but never the one just taken (it is about to be used).
        while self.cache.len() > 1 && (self.cache.len() > CACHE_MAX || self.cache.iter().map(|s| s.px.len() * 4).sum::<usize>() > CACHE_BYTES) {
            self.cache.remove(0);
        }
    }

    /// The opacity a window is drawn with, when the app tells it: a layered window's alpha, or
    /// Windows Terminal's settings (see `terminal_settings_look`).
    fn known_opacity(&mut self, src: HWND) -> Option<Look> {
        if let Some(o) = layered_opacity(src) {
            return Some(Look::Keyed(o));
        }
        if crate::system::sysinfo::class_name(src) == "CASCADIA_HOSTING_WINDOW_CLASS" {
            return terminal_opacity(&mut self.term).map(|(o, acrylic)| Look::Tinted(o, acrylic));
        }
        None
    }

    /// How a window's pixels are taken (see `Look`). The app's own opacity is read every time
    /// (cheap); the matte test (does its thumbnail have real alpha?) is cached per window and
    /// redone when its style or size changes, or (`strict`, at a minimize) after 30 s. While it
    /// is only being prepared (`strict` = false) a recent result survives a live resize for 2 s.
    fn classify(&mut self, src: HWND, win: RECT, frame: RECT, cap: RECT, strict: bool) -> Look {
        match self.known_opacity(src) {
            Some(look) => look,
            None => self.matte_look(src, win, frame, cap, strict),
        }
    }

    /// Does the window's thumbnail carry real per-pixel alpha (`Alpha`) or not (`Opaque`)?
    /// A small matte, cached per window (see `classify` for when it is redone).
    fn matte_look(&mut self, src: HWND, win: RECT, frame: RECT, cap: RECT, strict: bool) -> Look {
        let size = (win.right - win.left, win.bottom - win.top);
        let style = window_style(src);
        if let Some(e) = self.looks.iter().find(|e| e.hwnd == src.0 as isize) {
            let age = e.at.elapsed();
            // While preparing (focus / move changes, UI thread) only a style or size change
            // re-runs the test; the periodic re-check waits for the next minimize.
            let fresh = e.style == style
                && if strict {
                    e.size == size && age < Duration::from_secs(30)
                } else {
                    e.size == size || age < Duration::from_secs(2)
                };
            if fresh {
                return e.look;
            }
        }
        // Small matte of the thumbnail: does it have real per-pixel alpha?
        let (cw, ch) = (cap.right - cap.left, cap.bottom - cap.top);
        let k = (160.0 / cw.max(1) as f32).min(1.0);
        let (sw, sh) = (((cw as f32 * k) as i32).max(8), ((ch as f32 * k) as i32).max(8));
        let px = unsafe { self.matte_sized(src, win, frame, cap, sw, sh) };
        let see_through = px.is_some_and(|px| see_through(&px, sw as usize, sh as usize));
        let look = if see_through { Look::Alpha } else { Look::Opaque };
        self.remember_look(src, look, size, style);
        look
    }

    fn remember_look(&mut self, src: HWND, look: Look, size: (i32, i32), style: (u32, u32)) {
        self.looks.retain(|e| e.hwnd != src.0 as isize);
        if self.looks.len() >= 64 {
            self.looks.remove(0);
        }
        self.looks.push(LookEntry { hwnd: src.0 as isize, look, size, style, at: Instant::now() });
        if crate::util::debug() {
            crate::util::log(&format!("genie: {:?} look={look:?}", src.0));
        }
    }

    /// Finish a snapshot (crop, see-through background, corners, size cap) and cache it.
    /// `cap` = the screen rect the pixels cover.
    fn keep_snapshot(&mut self, src: HWND, place: &Place, look: Look, mut px: Vec<u32>, cap: RECT, matted: bool) {
        let (mut w, mut h, mut shot) = ((cap.right - cap.left) as usize, (cap.bottom - cap.top) as usize, cap);
        if crate::util::debug() {
            // What the genie took (tests): APPDATA/aroot/shots/genie.raw = w, h (u32 LE), BGRA rows.
            if let Some(dir) = std::env::var_os("APPDATA").map(|a| std::path::PathBuf::from(a).join("aroot").join("shots")) {
                let mut b: Vec<u8> = Vec::with_capacity(8 + px.len() * 4);
                b.extend_from_slice(&(w as u32).to_le_bytes());
                b.extend_from_slice(&(h as u32).to_le_bytes());
                px.iter().for_each(|p| b.extend_from_slice(&p.to_le_bytes()));
                let _ = std::fs::write(dir.join("genie.raw"), b);
            }
        }
        if matted && !place.frame_known {
            // Frame unknown (window never seen on screen): drop its invisible resize border.
            if let Some((l, t, r, b)) = border_trim(&px, w, h, invisible_border(src)) {
                let (nw, nh) = (w - l - r, h - t - b);
                px = (t..t + nh).flat_map(|y| px[y * w + l..y * w + l + nw].to_vec()).collect();
                shot = RECT { left: cap.left + l as i32, top: cap.top + t as i32, right: cap.right - r as i32, bottom: cap.bottom - b as i32 };
                (w, h) = (nw, nh);
            }
        }
        if let Some(o) = look.see_through() {
            key_background(&mut px, w, h, o, self.threads);
        }
        round_corners(&mut px, w, h, place.radius);
        let (px, w, h) = downscale(px, w, h, self.threads);
        self.store(Snapshot { hwnd: src.0 as isize, frame: shot, w, h, px, look });
    }

    /// Snapshot a window that was just minimized (see `Place`). The capture view stays on
    /// screen until the animation's first frame replaces it.
    pub fn capture(&mut self, src: HWND, place: &Place) -> bool {
        let place = &checked(src, place);
        let (win, frame) = (place.win, place.frame);
        let cap = capture_rect(frame);
        let (cw, ch) = (cap.right - cap.left, cap.bottom - cap.top);
        let (ww, wh) = (win.right - win.left, win.bottom - win.top);
        // Prepared right behind the window (see `prepare`): already on screen, no gap at all.
        let ready = self.anim.is_none() && self.hold == 0 && self.snap_thumb != 0 && self.prepared == Some((src.0 as isize, cap));
        if !ready {
            if crate::util::debug() {
                crate::util::log(&format!(
                    "genie: not prepared: anim={} hold={} thumb={} prepared={:?} want={:?}",
                    self.anim.is_some(),
                    self.hold,
                    self.snap_thumb,
                    self.prepared,
                    (src.0 as isize, cap)
                ));
            }
            self.cancel_all();
        }
        self.forget(src);
        self.set_prepared(None);
        if cw < 16 || ch < 16 || ww < 16 || wh < 16 {
            self.hide_snap();
            return false;
        }
        let t0 = Instant::now();
        self.captured_at = Some(t0);
        let mut matted = true;
        let look;
        unsafe {
            // 1. Cover the spot the window left (the hook usually did this already).
            if ready {
                // Placed by `prepare` (same window and rect), shown by the hook: only make sure it
                // is visible. Never re-place it here: that resets its opacity to full for a frame.
                let props = DWM_THUMBNAIL_PROPERTIES { dwFlags: DWM_TNP_VISIBLE, fVisible: true.into(), ..Default::default() };
                let _ = DwmUpdateThumbnailProperties(self.snap_thumb, &props);
            } else {
                let Ok(th) = DwmRegisterThumbnail(self.snap_hwnd, src) else { return false };
                self.snap_thumb = th;
                if !place_thumb(th, win, frame, cap, size_rect(cap), true) {
                    self.hide_snap();
                    return false;
                }
                let _ = SetWindowPos(self.snap_hwnd, Some(HWND_TOPMOST), cap.left, cap.top, cw, ch, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                // Paint it now (black = keyed out): DWM holds back a newly shown window until its
                // first paint, and its thumbnail with it.
                let _ = UpdateWindow(self.snap_hwnd);
                self.snap_shown = true;
                self.snap_origin = (cap.left, cap.top);
            }
            // Cover first, then decide how to take the pixels (a see-through app keeps its opacity).
            look = self.classify(src, win, frame, cap, true);
            if let Some(o) = look.see_through() {
                set_thumb_opacity(self.snap_thumb, o);
            }
            // 2. Opaque window with a known frame: the capture view on screen *is* the window, read
            //    it back (fastest for big windows). See-through windows: their own pixels only, never
            //    the screen: that would freeze the (maybe animated) wallpaper behind them into the
            //    genie. The genie draws the live blur under them instead. Terminal's thumbnail is
            //    solid, so one off-screen render is enough; its background is keyed out afterwards.
            let screen = |me: &mut Self| {
                use windows::Win32::UI::WindowsAndMessaging::{GetWindowDisplayAffinity, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE};
                let _ = SetWindowPos(me.snap_hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
                // With Liquid Glass the capture view is excluded from capture (the glass must never
                // see it), so a screen read went straight through it and took whatever is behind the
                // window (Apple Music minimized over Opera GX gave a genie of Opera). Show it to this
                // one read only.
                let mut aff = 0u32;
                let hidden = GetWindowDisplayAffinity(me.snap_hwnd, &mut aff).is_ok() && aff != WDA_NONE.0;
                if hidden {
                    let _ = SetWindowDisplayAffinity(me.snap_hwnd, WDA_NONE);
                    let _ = DwmFlush();
                }
                let _ = DwmFlush();
                let px = read_screen(cap);
                if hidden {
                    let _ = SetWindowDisplayAffinity(me.snap_hwnd, WDA_EXCLUDEFROMCAPTURE);
                }
                px
            };
            let px = if look == Look::Opaque && place.frame_known {
                matted = false;
                screen(self)
            } else if matches!(look, Look::Tinted(..)) && self.matte_look(src, win, frame, cap, true) == Look::Opaque {
                match self.print_thumb(src, win, frame, cap, cw, ch, 1) {
                    Some(px) => Some(px),
                    None => self.matte(src, win, frame, cap),
                }
            } else {
                match self.matte(src, win, frame, cap) {
                    Some(px) => Some(px),
                    None if look == Look::Opaque => {
                        matted = false;
                        screen(self)
                    }
                    None => None,
                }
            };
            let Some(px) = px else {
                self.hide_snap();
                return false;
            };
            self.keep_snapshot(src, place, look, px, cap, matted);
        }
        if crate::util::debug() {
            crate::util::log(&format!(
                "genie: captured {:?} (prepared={ready}, matte={matted}, look={look:?}) {}x{} in {:.1} ms",
                src.0,
                cw,
                ch,
                t0.elapsed().as_secs_f32() * 1000.0
            ));
        }
        true
    }

    /// aroot minimizes the window itself (its dock icon clicked): take it while it is still
    /// there, put the genie's first frame over it, and only then minimize it (right away, or after
    /// a few frames in glass mode, whose frames reach the screen with the next commit): no
    /// stand-in, no capture pause. false = not possible (the caller minimizes it the normal way).
    pub fn minimize_live(&mut self, src: HWND, place: &Place, icon: RECT, below: HWND) -> bool {
        let place = &checked(src, place);
        let cap = capture_rect(place.frame);
        let (cw, ch) = (cap.right - cap.left, cap.bottom - cap.top);
        if !place.frame_known || cw < 16 || ch < 16 {
            return false;
        }
        let t0 = Instant::now();
        // Another genie first (one at a time), and the waiting capture view away: the minimize
        // event must not reveal it over this genie.
        self.finish();
        self.hold = 0;
        self.hide_snap();
        // A see-through app: its own pixels, keyed (the genie draws the live blur under it);
        // reading the screen would freeze the wallpaper behind it into the genie.
        let look = match self.known_opacity(src) {
            Some(look) => look,
            None => Look::Opaque,
        };
        let px = unsafe {
            match look {
                Look::Opaque => read_screen(cap),
                _ if self.matte_look(src, place.win, place.frame, cap, true) == Look::Opaque => self.print_thumb(src, place.win, place.frame, cap, cw, ch, 1),
                _ => self.matte(src, place.win, place.frame, cap),
            }
        };
        let Some(px) = px else { return false };
        self.forget(src);
        self.keep_snapshot(src, place, look, px, cap, look != Look::Opaque);
        if !self.start(src, place, icon, true, below) {
            self.forget(src);
            return false;
        }
        // The first frame must be on screen before the window leaves.
        if self.on_gpu && self.gpu.as_ref().is_some_and(|g| g.glass_mode()) {
            self.pending_min = Some((src, 3));
        } else {
            unsafe {
                let _ = DwmFlush();
                if self.on_gpu {
                    let _ = DwmFlush();
                }
            }
            crate::system::shell::minimize_window(src);
        }
        if crate::util::debug() {
            crate::util::log(&format!("genie: live minimize {:?} {cw}x{ch}, on screen in {:.1} ms", src.0, t0.elapsed().as_secs_f32() * 1000.0));
        }
        true
    }

    /// A minimized window without a snapshot (minimized in a burst, or before aroot started):
    /// take DWM's last frame of it off-screen (matte, never shown). ~25–35 ms.
    fn capture_minimized(&mut self, src: HWND, place: &Place) -> bool {
        let place = &checked(src, place);
        let cap = capture_rect(place.frame);
        let (cw, ch) = (cap.right - cap.left, cap.bottom - cap.top);
        if cw < 16 || ch < 16 || place.win.right - place.win.left < 16 || place.win.bottom - place.win.top < 16 {
            return false;
        }
        let t0 = Instant::now();
        // One full matte only (UI thread, a click is waiting): the app's own opacity if it tells
        // it, otherwise the look comes from the matte's own alpha (no separate small matte).
        let known = self.known_opacity(src);
        // Terminal (solid thumbnail): one off-screen render, keyed; the genie draws the live blur.
        if let Some(look @ Look::Tinted(..)) = known {
            if self.matte_look(src, place.win, place.frame, cap, true) == Look::Opaque {
                if let Some(px) = unsafe { self.print_thumb(src, place.win, place.frame, cap, cw, ch, 1) } {
                    self.keep_snapshot(src, place, look, px, cap, true);
                    if crate::util::debug() {
                        crate::util::log(&format!("genie: captured minimized {:?} (look={look:?}) {cw}x{ch} in {:.1} ms", src.0, t0.elapsed().as_secs_f32() * 1000.0));
                    }
                    return true;
                }
            }
        }
        let Some(px) = (unsafe { self.matte(src, place.win, place.frame, cap) }) else { return false };
        let look = match known {
            Some(look) => look,
            None => {
                let look = if see_through(&px, cw as usize, ch as usize) { Look::Alpha } else { Look::Opaque };
                let size = (place.win.right - place.win.left, place.win.bottom - place.win.top);
                self.remember_look(src, look, size, window_style(src));
                look
            }
        };
        self.keep_snapshot(src, place, look, px, cap, true);
        if crate::util::debug() {
            crate::util::log(&format!("genie: captured minimized {:?} (look={look:?}) {cw}x{ch} in {:.1} ms", src.0, t0.elapsed().as_secs_f32() * 1000.0));
        }
        true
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

    /// Advance one frame. Returns the windows whose restore just landed (the caller shows them).
    pub fn step(&mut self) -> Vec<HWND> {
        let mut landed = Vec::new();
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
        landed
    }

    /// A landed restore: does the real window under the overlay show its content yet? Read from
    /// the screen (the overlay is excluded from capture, so the read sees the window itself): a
    /// small block-averaged sample of its middle that matches the snapshot, or stopped changing.
    fn settled(&mut self, since: f32) -> bool {
        let Some(src) = self.anim.as_ref().map(|a| a.src) else { return true };
        let why = if since >= SETTLE_MAX {
            Some("timeout")
        } else if unsafe { IsIconic(src).as_bool() || !IsWindowVisible(src).as_bool() } || crate::system::sysinfo::is_cloaked(src) {
            None
        } else {
            let host = if self.on_gpu { self.gpu_hwnd } else { self.hwnd };
            let mut aff = 0u32;
            let excluded = unsafe { GetWindowDisplayAffinity(host, &mut aff).is_ok() } && aff == WDA_EXCLUDEFROMCAPTURE.0;
            if excluded {
                self.sample_settled(src, since)
            } else {
                // A read would see the overlay itself: a fixed hold instead.
                (since >= 0.15).then_some("fixed")
            }
        };
        let Some(why) = why else { return false };
        if crate::util::debug() {
            crate::util::log(&format!("genie: {:?} restore shown after {:.0} ms ({why}, {} reads)", src.0, since * 1000.0, self.settle.reads));
        }
        self.settle = Settle::default();
        true
    }

    fn sample_settled(&mut self, src: HWND, since: f32) -> Option<&'static str> {
        let mut f = RECT::default();
        unsafe {
            if DwmGetWindowAttribute(src, DWMWA_EXTENDED_FRAME_BOUNDS, &mut f as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32).is_err() {
                let _ = GetWindowRect(src, &mut f);
            }
        }
        let r = sample_rect(f);
        let (rw, rh) = ((r.right - r.left).max(0) as usize, (r.bottom - r.top).max(0) as usize);
        if rw < SAMPLE_GRID.0 * 2 || rh < SAMPLE_GRID.1 * 2 {
            return (since >= 0.15).then_some("small");
        }
        if self.settle.reads == 0 || self.settle.rect != r {
            // The snapshot, where it shows what the screen will: an opaque window at the same
            // frame (a see-through one shows what is behind it as well).
            let want = match self.anim.as_ref().map(|a| &a.kind) {
                Some(Kind::Warp { snap: s, .. }) if s.look == Look::Opaque && s.frame == f && s.w > 0 && s.h > 0 => {
                    let (fw, fh) = ((f.right - f.left).max(1) as usize, (f.bottom - f.top).max(1) as usize);
                    let sx = |x: i32| (x - f.left).max(0) as usize * s.w / fw;
                    let sy = |y: i32| (y - f.top).max(0) as usize * s.h / fh;
                    let (x0, y0) = (sx(r.left), sy(r.top));
                    let (w, h) = (sx(r.right).saturating_sub(x0).max(1), sy(r.bottom).saturating_sub(y0).max(1));
                    (s.px.len() >= s.w * s.h && x0 + w <= s.w && y0 + h <= s.h).then(|| blocks(&s.px, s.w, x0, y0, w, h))
                }
                _ => None,
            };
            self.settle = Settle { want, rect: r, ..Settle::default() };
        }
        let cur = unsafe { read_screen(r) }.map(|px| blocks(&px, rw, 0, 0, rw, rh))?;
        let st = &mut self.settle;
        st.reads += 1;
        if crate::util::debug() {
            let want = st.want.as_ref().map(|w| sample_diff(w, &cur));
            let last = st.last.as_ref().map(|l| sample_diff(l, &cur));
            crate::util::log(&format!("genie: settle read {}: vs snapshot {want:?}, vs last {last:?}, flat {}", st.reads, flat(&cur)));
        }
        // Shown = unchanged for SETTLE_STILL, after SETTLE_MIN; a flat colour only when it is the
        // snapshot too (an empty page), else not before SETTLE_FLAT (a backdrop before content).
        let now = Instant::now();
        let mut out = None;
        if st.last.as_ref().is_some_and(|l| sample_diff(l, &cur) < 1.5) {
            let t = now.duration_since(*st.still_since.get_or_insert(now)).as_secs_f32();
            let matched = st.want.as_ref().is_some_and(|w| sample_diff(w, &cur) < 6.0);
            if since >= SETTLE_MIN && t >= SETTLE_STILL && (matched || !flat(&cur) || since >= SETTLE_FLAT) {
                out = Some(if matched { "match" } else if flat(&cur) { "flat" } else { "still" });
            }
        } else {
            st.still_since = None;
        }
        st.last = Some(cur);
        out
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
                if !a.landed && activate && unsafe { IsWindow(Some(a.src)).as_bool() } {
                    crate::system::shell::activate_window(a.src);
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
        if !self.on_gpu && self.gpu.as_ref().is_some_and(gpu_stale) {
            self.gpu = None;
        }
        if self.gpu.is_some() || self.gpu_pending.is_some() || self.gpu_failed {
            return;
        }
        let hwnd = self.gpu_hwnd.0 as isize;
        // Read here: the Liquid Glass engine lives on this (the UI) thread.
        let shared = SendDevice(crate::ui::liquid::device());
        self.gpu_pending = Some(std::thread::spawn(move || {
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
        }));
    }

    /// Create the GPU renderer on first use and load this animation into it.
    fn gpu_begin(&mut self, s: &Snapshot, b: RECT) -> bool {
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
        // See-through app at a known opacity: real acrylic blur under its shape.
        let comp = self.comp.clone();
        let glass = match (s.look, comp.as_ref()) {
            (look, Some(comp)) if look.blurred() => Some(crate::ui::genie_gpu::GlassReq { comp }),
            _ => None,
        };
        let Some(g) = &mut self.gpu else { return false };
        let (w, h) = ((b.right - b.left) as u32, (b.bottom - b.top) as u32);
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

    /// End everything now (a restore that hasn't landed still brings its window back).
    pub fn cancel_all(&mut self) {
        self.end_anim(true);
        self.hold = 0;
        self.hide_snap();
    }

    /// End everything now without bringing any window forward (game mode: never pull a window
    /// in front of a game).
    pub fn abort(&mut self) {
        self.end_anim(false);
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

/// A "known" frame equal to the window rect of a window that has an invisible border means DWM
/// didn't answer when it was recorded: treat it as unknown (matte + border trim, no screen read).
fn checked(src: HWND, place: &Place) -> Place {
    let mut p = *place;
    if p.frame_known && p.win == p.frame && invisible_border(src) > 0 {
        p.frame_known = false;
    }
    p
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
    use super::*;

    #[test]
    fn terminal_settings() {
        let s = r#"
        // comment
        {
            "defaultProfile": "{B}",
            "profiles": {
                "defaults": { "opacity": 90, "unfocusedAppearance": { "opacity": 10 }, },
                "list": [
                    { "guid": "{a}", "opacity": 20 },
                    /* block */ { "guid": "{b}", "useAcrylic": true, "opacity": 70 },
                ],
            },
            "schemes": [ { "name": "x", "opacity": 5 } ]
        }"#;
        assert_eq!(terminal_settings_look(s), Some((0.7, true)));
        let d = r#"{ "defaultProfile": "{c}", "profiles": { "defaults": { "opacity": 80 }, "list": [] } }"#;
        assert_eq!(terminal_settings_look(d), Some((0.8, false)));
        let a = r#"{ "defaultProfile": "{c}", "profiles": { "defaults": { "useAcrylic": true } } }"#;
        assert_eq!(terminal_settings_look(a), Some((0.5, true)));
        let n = r#"{ "profiles": { "defaults": { "unfocusedAppearance": { "opacity": 30 } } } }"#;
        assert_eq!(terminal_settings_look(n), None);
    }

    #[test]
    fn border_trim_needs_the_pattern() {
        // 20x20 opaque white with a 3 px transparent border on left/right/bottom.
        let (w, h) = (20, 20);
        let mut px = vec![0xffff_ffffu32; w * h];
        for y in 0..h {
            for x in 0..w {
                if x < 3 || x >= w - 3 || y >= h - 3 {
                    px[y * w + x] = 0;
                }
            }
        }
        assert_eq!(border_trim(&px, w, h, 3), Some((3, 0, 3, 3)));
        // Frameless window: never trimmed.
        assert_eq!(border_trim(&px, w, h, 0), None);
        // Only one dark side: real content, not a border.
        let mut one = vec![0xffff_ffffu32; w * h];
        for y in 0..h {
            for x in 0..3 {
                one[y * w + x] = 0xff00_0000;
            }
        }
        assert_eq!(border_trim(&one, w, h, 3), None);
    }

    #[test]
    fn acrylic_opacity_and_keying() {
        // Effective acrylic opacity: 30 % tint looks like 46 %.
        let o = Look::Tinted(0.3, true).see_through().unwrap();
        assert!((o - 0.461).abs() < 0.01, "{o}");
        assert_eq!(Look::Tinted(0.3, false).see_through(), Some(0.3));
        assert_eq!(Look::Opaque.see_through(), None);
        // Keying: background at o (premultiplied), text stays solid.
        let (w, h) = (16, 16);
        let mut px = vec![0xff10_1010u32; w * h];
        px[5 * w + 5] = 0xfff0_f0f0;
        key_background(&mut px, w, h, 0.5, 3);
        assert_eq!(px[0] >> 24, 128);
        assert_eq!(px[5 * w + 5], 0xfff0_f0f0);
    }
}
