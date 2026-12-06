//! Moves the Windows flyouts (Quick Settings, Notifications & Calendar, Search)
//! from the bottom corner to macOS-style positions: top right under the menu bar,
//! and Search at the top center (like Spotlight).
//!
//! A flyout's host window is much larger than the visible panel (the rest is transparent).
//! The panel box is measured with PrintWindow (render just that window into a bitmap,
//! then find the non-transparent area) — no injection, no hooks. The result is cached
//! per window, so the next time the flyout opens it is placed correctly right away.
//! Only runs while a flyout is open (never during games), and measuring backs off once the
//! size is stable (a full-window capture is not free on a 4K screen).

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::system::sysinfo;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    TopRight,
    TopCenter,
}

/// Equal measurements in a row after which the size counts as stable.
const STABLE_AFTER: u32 = 3;
/// Give up following a flyout after this many timer ticks (~1.5 min); a new show restarts it.
const MAX_TICKS: u32 = 140;

#[derive(Default)]
pub struct Flyouts {
    pub active: Option<(HWND, Place)>,
    pub ticks: u32,
    /// Panel box relative to its host window, per window.
    cache: Vec<(isize, RECT)>,
    /// Equal-size measurements in a row (for the active flyout).
    stable: u32,
    /// Host window rect at the last placement (cheap change check).
    last_wr: RECT,
    /// Capture bitmap of the active flyout, reused while it keeps its size.
    canvas: Option<Canvas>,
}

/// A full-window DIB selected into a memory DC (tens of MB on a 4K screen): made once per
/// followed flyout instead of per measurement, freed by `Flyouts::stop`.
struct Canvas {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut core::ffi::c_void,
    w: i32,
    h: i32,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Option<Canvas> {
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            ReleaseDC(None, screen);
            if dc.is_invalid() {
                return None;
            }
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
            let bmp = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !bits.is_null() => b,
                Ok(b) => {
                    let _ = DeleteObject(b.into());
                    let _ = DeleteDC(dc);
                    return None;
                }
                Err(_) => {
                    let _ = DeleteDC(dc);
                    return None;
                }
            };
            let old = SelectObject(dc, bmp.into());
            Some(Canvas { dc, bmp, old, bits, w, h })
        }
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

/// The monitor a window is on: (monitor rect, work area, scale).
pub fn monitor_of(hwnd: HWND) -> Option<(RECT, RECT, f32)> {
    unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if hmon.is_invalid() {
            return None;
        }
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return None;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        Some((mi.rcMonitor, mi.rcWork, dx as f32 / 96.0))
    }
}

/// Is this window a system flyout that should be moved?
/// `proc_name` is only called when the window class is a candidate (cheap).
pub fn classify(hwnd: HWND, proc_name: impl FnOnce() -> Option<String>) -> Option<Place> {
    let class = sysinfo::class_name(hwnd);
    if class == "ControlCenterWindow" {
        return Some(Place::TopRight);
    }
    if class != "Windows.UI.Core.CoreWindow" && !class.contains("Notification") {
        return None;
    }
    let p = proc_name()?.to_ascii_lowercase();
    match p.as_str() {
        "shellhost.exe" | "shellexperiencehost.exe" => Some(Place::TopRight),
        "searchhost.exe" | "searchapp.exe" => Some(Place::TopCenter),
        _ => None,
    }
}

/// Render the window into a DIB (PrintWindow can't do half resolution, so scan sparsely)
/// and return the non-transparent content box, relative to the window. `canvas` is reused
/// while the window keeps its size.
fn measure(hwnd: HWND, canvas: &mut Option<Canvas>) -> Option<RECT> {
    unsafe {
        let mut wr = RECT::default();
        GetWindowRect(hwnd, &mut wr).ok()?;
        let (w, h) = (wr.right - wr.left, wr.bottom - wr.top);
        if w <= 0 || h <= 0 || w > 8192 || h > 8192 {
            return None;
        }
        if canvas.as_ref().is_none_or(|c| c.w != w || c.h != h) {
            *canvas = None;
            *canvas = Some(Canvas::new(w, h)?);
        }
        let c = canvas.as_ref()?;
        if !PrintWindow(hwnd, c.dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool() {
            return None;
        }
        let _ = GdiFlush();
        let px = std::slice::from_raw_parts(c.bits as *const u8, (w * h * 4) as usize);
        let lit = |x: i32, y: i32| {
            let i = ((y * w + x) * 4) as usize;
            px[i] as u32 + px[i + 1] as u32 + px[i + 2] as u32 > 24
        };
        let (mut l, mut t, mut r, mut b) = (w, h, -1, -1);
        let step = 3;
        let mut y = 0;
        while y < h {
            let mut x = 0;
            while x < w {
                if lit(x, y) {
                    l = l.min(x);
                    r = r.max(x);
                    t = t.min(y);
                    b = b.max(y);
                }
                x += step;
            }
            y += step;
        }
        (r > l && b > t && (r - l) > 100 && (b - t) > 60).then_some(RECT { left: l, top: t, right: r + 1, bottom: b + 1 })
    }
}

fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut wr = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut wr).ok().map(|_| wr) }
}

impl Flyouts {
    pub fn known(&self, hwnd: HWND) -> bool {
        self.cache.iter().any(|(k, _)| *k == hwnd.0 as isize)
    }

    /// Start (or restart) following a flyout that was just shown.
    pub fn start(&mut self, hwnd: HWND, place: Place) {
        self.active = Some((hwnd, place));
        self.ticks = 0;
        self.stable = 0;
        self.last_wr = RECT::default();
    }

    /// Stop following (hidden, game mode, or followed long enough).
    pub fn stop(&mut self) {
        self.active = None;
        self.ticks = 0;
        self.stable = 0;
        self.canvas = None;
    }

    /// Timer tick: should this tick do a full (PrintWindow) measurement?
    /// After the size was stable a few times, only every 3rd tick does — unless the host
    /// window itself moved/resized (cheap GetWindowRect check).
    pub fn should_measure(&self, hwnd: HWND) -> bool {
        if self.stable < STABLE_AFTER {
            return true;
        }
        let moved = window_rect(hwnd).map(|r| r != self.last_wr).unwrap_or(true);
        moved || self.ticks.is_multiple_of(3)
    }

    /// Advance the schedule. Returns the delay until the next tick, or None = stop following.
    pub fn next_delay(&mut self) -> Option<u32> {
        self.ticks += 1;
        if self.ticks >= MAX_TICKS {
            self.stop();
            return None;
        }
        // Fast at first (slide-in animation), then slow while the flyout stays open
        // (its size can change, e.g. the Wi-Fi page inside Quick Settings).
        Some(match self.ticks {
            0..=4 => 70,
            5..=8 => 200,
            _ => 700,
        })
    }

    /// Move the flyout into place. `area` = where it may go (screen minus menu bar & dock),
    /// `top` = its top edge, `s` = that monitor's scale. `measure_now` = re-measure
    /// (otherwise use the cache).
    pub fn adjust(&mut self, hwnd: HWND, place: Place, area: RECT, top: i32, s: f32, measure_now: bool) -> bool {
        let key = hwnd.0 as isize;
        let cached = self.cache.iter().find(|(k, _)| *k == key).map(|(_, r)| *r);
        let rel = if measure_now || cached.is_none() {
            match measure(hwnd, &mut self.canvas) {
                Some(r) => {
                    let same = cached
                        .map(|c| ((c.right - c.left) - (r.right - r.left)).abs() <= 2 && ((c.bottom - c.top) - (r.bottom - r.top)).abs() <= 2)
                        .unwrap_or(false);
                    self.stable = if same { self.stable + 1 } else { 0 };
                    self.cache.retain(|(k, _)| *k != key);
                    // Handles get reused: keep the cache small.
                    if self.cache.len() >= 16 {
                        self.cache.remove(0);
                    }
                    self.cache.push((key, r));
                    Some(r)
                }
                None => cached,
            }
        } else {
            cached
        };
        let Some(rel) = rel else { return false };
        let Some(wr) = window_rect(hwnd) else { return false };
        let (cw, ch) = (rel.right - rel.left, rel.bottom - rel.top);
        let (tx, ty) = match place {
            Place::TopRight => (area.right - (8.0 * s) as i32 - cw, top),
            // Where aroot's Spotlight sits: the top ~22% down the monitor (ui::spotlight).
            Place::TopCenter => {
                let y = match monitor_of(hwnd) {
                    Some((m, _, _)) => m.top + ((m.bottom - m.top) as f32 * 0.22).round() as i32,
                    None => area.top + (area.bottom - area.top) * 22 / 100,
                };
                (area.left + ((area.right - area.left) - cw) / 2, y)
            }
        };
        // Never cover the dock when the panel is very tall (but stay below the menu bar).
        let ty = ty.min(area.bottom - ch - (8.0 * s) as i32).max(top);
        let (nx, ny) = (tx - rel.left, ty - rel.top);
        if crate::util::debug() {
            crate::util::log(&format!("flyout {:?} win=({},{}) rel={:?} -> ({nx},{ny})", hwnd.0, wr.left, wr.top, (rel.left, rel.top, rel.right, rel.bottom)));
        }
        if (nx - wr.left).abs() <= 1 && (ny - wr.top).abs() <= 1 {
            self.last_wr = wr;
            return false;
        }
        self.last_wr = RECT { left: nx, top: ny, right: nx + (wr.right - wr.left), bottom: ny + (wr.bottom - wr.top) };
        unsafe { SetWindowPos(hwnd, None, nx, ny, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS).is_ok() }
    }
}
