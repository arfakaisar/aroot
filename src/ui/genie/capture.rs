//! Taking a window's pixels: the capture view (a DWM thumbnail waiting behind the active window),
//! screen reads, off-screen mattes, how a window is see-through (`Look`), and the snapshot cache.

use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::pixels::{crop, downscale, key_background, round_corners, see_through, unmatte};
use super::terminal::terminal_opacity;
use super::Genie;

/// Snapshot cache: only minimized windows, freed when they come back. The newest one is never
/// evicted (a single snapshot is at most MAX_SNAP_PX * 4 = 33 MB).
const CACHE_MAX: usize = 6;
const CACHE_BYTES: usize = 48 << 20;

pub(super) struct Snapshot {
    pub(super) hwnd: isize,
    /// Screen rect the pixels came from (the window's visible frame).
    pub(super) frame: RECT,
    pub(super) w: usize,
    pub(super) h: usize,
    pub(super) px: Vec<u32>,
    /// How it was taken (decides the acrylic layer under it).
    pub(super) look: Look,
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
/// monitors they are on (the window's, which may be two, and the dock's) and the virtual screen.
/// Never a whole monitor: for every monitor it would cover, one edge row/column is left out.
pub(super) fn anim_area(from: RECT, icon: RECT) -> RECT {
    let all = monitors();
    let mons = all.iter().filter(|&&m| rect_area(intersect(m, from)) > 0).fold(union(monitor_of(from), monitor_of(icon)), |a, &m| union(a, m));
    let b = intersect(intersect(union(from, icon), mons), virtual_screen());
    no_whole_monitor(b, &[from, icon], &all)
}

/// `b` shaved so it covers no monitor of `mons` whole: a topmost monitor-sized window makes the
/// shell report a "fullscreen app". An edge that coincides with the monitor's loses one pixel
/// row; when `b` reaches past a monitor on every side, the cut along that monitor's edge that
/// takes the least of `keep` away.
fn no_whole_monitor(mut b: RECT, keep: &[RECT], mons: &[RECT]) -> RECT {
    for &m in mons {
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
                // the monitor edge that takes the least of `keep` (window, icon) away.
                let cuts = [
                    RECT { bottom: m.top + 1, ..b },
                    RECT { top: m.bottom - 1, ..b },
                    RECT { right: m.left + 1, ..b },
                    RECT { left: m.right - 1, ..b },
                ];
                let loss = |s: RECT| (keep.iter().map(|&k| rect_area(intersect(k, s))).sum::<i64>(), rect_area(s));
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

fn size_rect(r: RECT) -> RECT {
    RECT { left: 0, top: 0, right: r.right - r.left, bottom: r.bottom - r.top }
}

/// Screen area captured for a window frame: clipped to the virtual screen (a window across two
/// monitors keeps both parts), never a whole monitor.
fn capture_rect(frame: RECT) -> RECT {
    no_whole_monitor(intersect(frame, virtual_screen()), &[frame], &monitors())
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

/// Read a screen area (the composed desktop) into opaque BGRA pixels.
/// A window of another app lies over `r` above `top` in the window order (a picture-in-picture
/// player, a call's overlay, any always-on-top window): a screen read would bake it into the
/// snapshot, so the window's own pixels are taken instead. Click-through layered overlays
/// (game bars, recorders) are left out: they are see-through and mostly empty.
fn foreign_over(top: HWND, r: RECT) -> bool {
    use windows::Win32::System::Threading::GetCurrentProcessId;
    unsafe {
        let me = GetCurrentProcessId();
        let through = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
        let mut h = GetWindow(top, GW_HWNDPREV);
        let mut n = 0;
        while let Ok(x) = h {
            n += 1;
            if x.is_invalid() || n > 1024 {
                break;
            }
            let mut wr = RECT::default();
            if IsWindowVisible(x).as_bool()
                && !IsIconic(x).as_bool()
                && GetWindowLongW(x, GWL_EXSTYLE) as u32 & through != through
                && GetWindowRect(x, &mut wr).is_ok()
                && wr.left < r.right
                && r.left < wr.right
                && wr.top < r.bottom
                && r.top < wr.bottom
                && crate::system::sysinfo::window_pid(x) != me
                && !crate::system::sysinfo::is_cloaked(x)
            {
                return true;
            }
            h = GetWindow(x, GW_HWNDPREV);
        }
    }
    false
}

fn read_screen(r: RECT) -> Option<Vec<u32>> {
    crate::ui::gfx::read_screen(r.left, r.top, r.right - r.left, r.bottom - r.top, true, |px| px.iter().map(|p| p | 0xff00_0000).collect())
}

/// Render a window the way DWM composes it (PW_RENDERFULLCONTENT: includes its DWM thumbnails),
/// even when it is off-screen; `read` turns the pixels into the result in place (a matte reads
/// the black | white DIB straight into the snapshot).
unsafe fn print_window<R>(hwnd: HWND, w: i32, h: i32, read: impl FnOnce(&[u32]) -> R) -> Option<R> {
    crate::ui::gfx::read_dib(w, h, |mdc| PrintWindow(hwnd, mdc, PRINT_WINDOW_FLAGS(2)).as_bool(), read)
}

/// How a window's pixels are taken for the genie.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Look {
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
    pub(super) fn see_through(self) -> Option<f32> {
        match self {
            Look::Keyed(o) | Look::Tinted(o, false) => Some(o),
            Look::Tinted(o, true) => Some(o + (1.0 - o) * 0.23),
            _ => None,
        }
    }

    /// Blurred behind (acrylic).
    pub(super) fn blurred(self) -> bool {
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

/// Matte classification of a window (Opaque / Alpha), re-done when the window changes.
pub(super) struct LookEntry {
    pub(super) hwnd: isize,
    pub(super) look: Look,
    pub(super) size: (i32, i32),
    style: (u32, u32),
    pub(super) at: Instant,
}

fn window_style(src: HWND) -> (u32, u32) {
    unsafe { (GetWindowLongW(src, GWL_STYLE) as u32, GetWindowLongW(src, GWL_EXSTYLE) as u32) }
}

/// A window to take pixels of: its window rect, visible frame, and the screen area taken.
#[derive(Clone, Copy)]
struct Shot {
    src: HWND,
    win: RECT,
    frame: RECT,
    cap: RECT,
}

impl Genie {
    /// Render the window's thumbnail twice, over black and over white, in an off-screen window
    /// (never visible), read it back with PrintWindow and recover the per-pixel alpha.
    unsafe fn matte(&mut self, s: Shot) -> Option<Vec<u32>> {
        self.matte_sized(s, s.cap.right - s.cap.left, s.cap.bottom - s.cap.top)
    }

    /// matte, scaled to cw x ch.
    unsafe fn matte_sized(&mut self, s: Shot, cw: i32, ch: i32) -> Option<Vec<u32>> {
        let out = self.print_thumb_with(s, cw, ch, 2, |both| unmatte(both, cw as usize, ch as usize))?;
        // Nothing drawn at all = the thumbnail didn't render: use the fallback.
        Some(out).filter(|px: &Vec<u32>| px.iter().step_by(97).any(|p| p >> 24 > 16))
    }

    /// The window's thumbnail rendered off-screen (never visible) `copies` times side by side,
    /// each cw x ch, over the matte window's black | white halves (2 copies: one on each). One copy
    /// is taken as opaque (for a thumbnail without alpha).
    unsafe fn print_thumb(&mut self, s: Shot, cw: i32, ch: i32, copies: i32) -> Option<Vec<u32>> {
        let opaque = copies == 1;
        self.print_thumb_with(s, cw, ch, copies, |px| if opaque { px.iter().map(|p| p | 0xff00_0000).collect() } else { px.to_vec() })
    }

    /// print_thumb, with `read` taking the pixels straight from the DIB.
    unsafe fn print_thumb_with<R>(&mut self, s: Shot, cw: i32, ch: i32, copies: i32, read: impl FnOnce(&[u32]) -> R) -> Option<R> {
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
                if let Ok(th) = DwmRegisterThumbnail(m, s.src) {
                    ths.push(th);
                    place_thumb(th, s.win, s.frame, s.cap, RECT { left: i * cw, top: 0, right: (i + 1) * cw, bottom: ch }, true);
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
        let look = self.classify(Shot { src, win, frame, cap }, false);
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

    pub(super) fn set_prepared(&mut self, p: Option<(isize, RECT)>) {
        self.prepared = p;
        PREP_REVEALED.store(0, Ordering::Relaxed);
        PREP_GLASS.store(0, Ordering::Relaxed);
        PREP_VIEW.store(self.snap_hwnd.0 as isize, Ordering::Relaxed);
        PREP_SRC.store(p.map_or(0, |p| p.0), Ordering::Relaxed);
        PREP_THUMB.store(if p.is_some() { self.snap_thumb } else { 0 }, Ordering::Relaxed);
    }

    pub(super) fn cached(&self, src: HWND) -> Option<Rc<Snapshot>> {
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
    /// Windows Terminal's settings (see `terminal_settings_look`). A layered window's alpha is
    /// real at any setting; Terminal draws itself solid while transparency effects are off.
    fn known_opacity(&mut self, src: HWND) -> Option<Look> {
        if let Some(o) = layered_opacity(src) {
            return Some(Look::Keyed(o));
        }
        if !crate::ui::backdrop::solid() && crate::system::sysinfo::class_name(src) == "CASCADIA_HOSTING_WINDOW_CLASS" {
            return terminal_opacity(&mut self.term).map(|(o, acrylic)| Look::Tinted(o, acrylic));
        }
        None
    }

    /// How a window's pixels are taken (see `Look`). The app's own opacity is read every time
    /// (cheap); the matte test (does its thumbnail have real alpha?) is cached per window and
    /// redone when its style or size changes, or (`strict`, at a minimize) after 30 s. While it
    /// is only being prepared (`strict` = false) a recent result survives a live resize for 2 s.
    fn classify(&mut self, s: Shot, strict: bool) -> Look {
        match self.known_opacity(s.src) {
            Some(look) => look,
            None => self.matte_look(s, strict),
        }
    }

    /// Does the window's thumbnail carry real per-pixel alpha (`Alpha`) or not (`Opaque`)?
    /// A small matte, cached per window (see `classify` for when it is redone).
    fn matte_look(&mut self, s: Shot, strict: bool) -> Look {
        let Shot { src, win, cap, .. } = s;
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
        let px = unsafe { self.matte_sized(s, sw, sh) };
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
                crop(&mut px, w, l, t, nw, nh);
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
        let shot = Shot { src, win, frame, cap };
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
            look = self.classify(shot, true);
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
            // On top of the topmost band first: what is still above it (another app's always-on-top
            // window over the spot) would be read too.
            let _ = SetWindowPos(self.snap_hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
            let covered = look == Look::Opaque && foreign_over(self.snap_hwnd, cap);
            let px = if look == Look::Opaque && place.frame_known && !covered {
                matted = false;
                screen(self)
            } else if matches!(look, Look::Tinted(..)) && self.matte_look(shot, true) == Look::Opaque {
                match self.print_thumb(shot, cw, ch, 1) {
                    Some(px) => Some(px),
                    None => self.matte(shot),
                }
            } else {
                match self.matte(shot) {
                    Some(px) => Some(px),
                    None if look == Look::Opaque && !covered => {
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
        // A hung window only minimizes once it answers again: no genie that plays while it stays.
        if unsafe { IsHungAppWindow(src).as_bool() } {
            return false;
        }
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
        // A see-through app (a known opacity, or real alpha in its thumbnail such as Mica / in-app
        // acrylic): its own pixels, keyed or matted (the genie draws the live blur under acrylic);
        // reading the screen would freeze the wallpaper behind it into the genie.
        let shot = Shot { src, win: place.win, frame: place.frame, cap };
        let look = self.classify(shot, true);
        // The screen shows the window, unless another app's window lies over it.
        let from_screen = look == Look::Opaque && !foreign_over(src, cap);
        let px = unsafe {
            match look {
                Look::Opaque if from_screen => read_screen(cap),
                Look::Opaque | Look::Alpha => self.matte(shot),
                _ if self.matte_look(shot, true) == Look::Opaque => self.print_thumb(shot, cw, ch, 1),
                _ => self.matte(shot),
            }
        };
        let Some(px) = px else { return false };
        self.forget(src);
        self.keep_snapshot(src, place, look, px, cap, !from_screen);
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
    pub(super) fn capture_minimized(&mut self, src: HWND, place: &Place) -> bool {
        let place = &checked(src, place);
        let cap = capture_rect(place.frame);
        let (cw, ch) = (cap.right - cap.left, cap.bottom - cap.top);
        if cw < 16 || ch < 16 || place.win.right - place.win.left < 16 || place.win.bottom - place.win.top < 16 {
            return false;
        }
        let t0 = Instant::now();
        let shot = Shot { src, win: place.win, frame: place.frame, cap };
        // One full matte only (UI thread, a click is waiting): the app's own opacity if it tells
        // it, otherwise the look comes from the matte's own alpha (no separate small matte).
        let known = self.known_opacity(src);
        // Terminal (solid thumbnail): one off-screen render, keyed; the genie draws the live blur.
        if let Some(look @ Look::Tinted(..)) = known {
            if self.matte_look(shot, true) == Look::Opaque {
                if let Some(px) = unsafe { self.print_thumb(shot, cw, ch, 1) } {
                    self.keep_snapshot(src, place, look, px, cap, true);
                    if crate::util::debug() {
                        crate::util::log(&format!("genie: captured minimized {:?} (look={look:?}) {cw}x{ch} in {:.1} ms", src.0, t0.elapsed().as_secs_f32() * 1000.0));
                    }
                    return true;
                }
            }
        }
        let Some(px) = (unsafe { self.matte(shot) }) else { return false };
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn no_whole_monitor_shaves_one_edge() {
        let m1 = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let m2 = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        // A maximized window: its top row goes.
        assert_eq!(no_whole_monitor(m1, &[m1], &[m1, m2]), RECT { top: 1, ..m1 });
        // A window across both monitors keeps both parts.
        let f = RECT { left: 1000, top: 100, right: 2800, bottom: 900 };
        assert_eq!(no_whole_monitor(f, &[f], &[m1, m2]), f);
        // Both monitors whole: each loses its top row (one shave covers both).
        let both = RECT { left: 0, top: 0, right: 3840, bottom: 1080 };
        assert_eq!(no_whole_monitor(both, &[both], &[m1, m2]), RECT { top: 1, ..both });
    }

    #[test]
    fn acrylic_opacity() {
        // Effective acrylic opacity: 30 % tint looks like 46 %.
        let o = Look::Tinted(0.3, true).see_through().unwrap();
        assert!((o - 0.461).abs() < 0.01, "{o}");
        assert_eq!(Look::Tinted(0.3, false).see_through(), Some(0.3));
        assert_eq!(Look::Opaque.see_through(), None);
    }
}
