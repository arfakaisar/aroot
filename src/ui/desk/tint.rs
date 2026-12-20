//! The wallpaper's colour under each widget (vault: HIG Widgets): the Tinted style and the dimmed
//! look take it, like macOS 27. The wallpaper is decoded once, small, on a short-lived thread when
//! it changes (file, fit mode, desktop colour); each widget then averages 64 points of it under its
//! cell, on the UI thread, when its cell changes. Nothing is read per frame or on a timer, and
//! never while the widgets are hidden (game mode).

use std::sync::Mutex;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, GetSysColor, MonitorFromRect, COLOR_DESKTOP, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::system::shell;

/// Posted to a widget's window when a decode finished (`take` has it).
pub(super) const WM_APP_WALL: u32 = WM_APP + 81;

/// A colour, gamma-encoded sRGB, 0..1.
pub(super) type Rgb = [f32; 3];

/// The wallpaper, small, with how Windows fits it on a monitor.
pub(super) struct Wall {
    /// BGRA (premultiplied, opaque in practice), top-down; empty = a plain desktop colour.
    px: Vec<u8>,
    w: u32,
    h: u32,
    /// The image's own size (the fit is computed with it).
    iw: f32,
    ih: f32,
    style: u32,
    tile: bool,
    /// The desktop colour (letterboxes, no wallpaper).
    solid: Rgb,
}

impl Wall {
    /// A plain desktop colour (no wallpaper; also the off-screen renders' stand-in).
    pub(super) fn solid(c: Rgb) -> Wall {
        Wall { px: Vec::new(), w: 0, h: 0, iw: 1.0, ih: 1.0, style: 10, tile: false, solid: c }
    }

    /// The average colour of what lies under `r` (screen pixels) on the monitor `mon` (its whole
    /// rect, pixels): 8 x 8 points, mapped by the fit mode like Windows draws the wallpaper.
    pub(super) fn under(&self, mon: RECT, r: RECT) -> Rgb {
        if self.px.is_empty() || self.w == 0 || self.h == 0 {
            return self.solid;
        }
        let (sw, sh) = (((mon.right - mon.left).max(1)) as f32, ((mon.bottom - mon.top).max(1)) as f32);
        let (iw, ih) = (self.iw, self.ih);
        // Screen -> image: image x = (screen x - ox) / kx (as the menu bar's tone does).
        let (kx, ky, ox, oy, wrap) = match (self.style, self.tile) {
            (0, true) => (1.0, 1.0, 0.0, 0.0, true),
            (0, false) => (1.0, 1.0, (sw - iw) / 2.0, (sh - ih) / 2.0, false),
            (2, _) => (sw / iw, sh / ih, 0.0, 0.0, false),
            (6, _) => {
                let k = (sw / iw).min(sh / ih);
                (k, k, (sw - iw * k) / 2.0, (sh - ih * k) / 2.0, false)
            }
            // 10 = fill, 22 = span (taken as fill on each monitor), anything else.
            _ => {
                let k = (sw / iw).max(sh / ih);
                (k, k, (sw - iw * k) / 2.0, (sh - ih * k) / 2.0, false)
            }
        };
        let (px_k, py_k) = (self.w as f32 / iw, self.h as f32 / ih);
        let n = 8;
        let mut sum = [0.0f32; 3];
        for j in 0..n {
            let y = r.top as f32 + (j as f32 + 0.5) / n as f32 * (r.bottom - r.top) as f32 - mon.top as f32;
            for i in 0..n {
                let x = r.left as f32 + (i as f32 + 0.5) / n as f32 * (r.right - r.left) as f32 - mon.left as f32;
                let (mut ix, mut iy) = ((x - ox) / kx, (y - oy) / ky);
                if wrap {
                    ix = ix.rem_euclid(iw);
                    iy = iy.rem_euclid(ih);
                }
                let c = if ix >= 0.0 && iy >= 0.0 && ix < iw && iy < ih {
                    let (u, v) = (((ix * px_k) as u32).min(self.w - 1), ((iy * py_k) as u32).min(self.h - 1));
                    let k = ((v * self.w + u) * 4) as usize;
                    [self.px[k + 2] as f32 / 255.0, self.px[k + 1] as f32 / 255.0, self.px[k] as f32 / 255.0]
                } else {
                    self.solid
                };
                for (s, c) in sum.iter_mut().zip(c) {
                    *s += c;
                }
            }
        }
        sum.map(|s| s / (n * n) as f32)
    }
}

/// The whole rect of the monitor `area` lies on (the wallpaper covers it, menu bar and Dock too).
pub(super) fn monitor_rect(area: RECT) -> RECT {
    unsafe {
        let hm = MonitorFromRect(&area, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(hm, &mut mi).as_bool() {
            mi.rcMonitor
        } else {
            area
        }
    }
}

fn reg_string(name: PCWSTR) -> Option<String> {
    unsafe {
        let mut buf = [0u16; 64];
        let mut size = (buf.len() * 2) as u32;
        let r = RegGetValueW(HKEY_CURRENT_USER, w!("Control Panel\\Desktop"), name, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size));
        (r == ERROR_SUCCESS).then(|| crate::util::from_wide(&buf))
    }
}

/// What a decode needs; `key` changes whenever the result could.
pub(super) struct Request {
    pub key: String,
    path: Option<String>,
    style: u32,
    tile: bool,
    solid: Rgb,
}

impl Request {
    /// Cheap: the registry, the desktop colour and the file's metadata (a network path is not
    /// stat'ed: a dead share would block the UI thread).
    pub(super) fn current() -> Request {
        let path = shell::wallpaper_path().filter(|p| !p.trim().is_empty());
        let style = reg_string(w!("WallpaperStyle")).and_then(|v| v.trim().parse().ok()).unwrap_or(10);
        let tile = reg_string(w!("TileWallpaper")).is_some_and(|v| v.trim() == "1");
        let c = unsafe { GetSysColor(COLOR_DESKTOP) };
        let solid = [(c & 0xFF) as f32 / 255.0, ((c >> 8) & 0xFF) as f32 / 255.0, ((c >> 16) & 0xFF) as f32 / 255.0];
        let local = path.as_deref().filter(|p| !p.starts_with("\\\\") && !p.starts_with("//"));
        let stamp = local
            .and_then(|p| std::fs::metadata(p).ok())
            .map(|m| {
                let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis()).unwrap_or(0);
                format!("{t}:{}", m.len())
            })
            .unwrap_or_default();
        let key = format!("{}|{stamp}|{style}|{tile}|{c:06x}", path.as_deref().unwrap_or(""));
        Request { key, path, style, tile, solid }
    }

    fn decode(&self) -> Wall {
        let mut wall = Wall::solid(self.solid);
        wall.style = self.style;
        wall.tile = self.tile;
        if let Some((px, iw, ih)) = self.path.as_deref().and_then(|p| crate::ui::icons::load_image_ex(p, 256, 256)) {
            if px.w > 0 && px.h > 0 && iw > 0 && ih > 0 {
                (wall.w, wall.h, wall.iw, wall.ih) = (px.w, px.h, iw as f32, ih as f32);
                wall.px = px.data;
            }
        }
        wall
    }
}

/// The last finished decode, until the UI thread takes it: (key, wallpaper).
static DONE: Mutex<Option<(String, Wall)>> = Mutex::new(None);
/// The latest decode asked for: an older one finishing late never overwrites its result.
static LATEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Decode on a short-lived thread; `notify` gets `WM_APP_WALL` when it is done.
pub(super) fn spawn(req: Request, notify: HWND) {
    use std::sync::atomic::Ordering::SeqCst;
    let target = notify.0 as isize;
    let me = LATEST.fetch_add(1, SeqCst) + 1;
    let _ = std::thread::Builder::new().name("aroot-desk-tint".into()).spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let wall = req.decode();
        let stored = match DONE.lock() {
            Ok(mut d) if LATEST.load(SeqCst) == me => {
                *d = Some((req.key, wall));
                true
            }
            _ => false,
        };
        unsafe {
            if !stored {
                CoUninitialize();
                return;
            }
            let _ = PostMessageW(Some(HWND(target as *mut _)), WM_APP_WALL, WPARAM(0), LPARAM(0));
            CoUninitialize();
        }
    });
}

/// The finished decode, if any.
pub(super) fn take() -> Option<(String, Wall)> {
    DONE.lock().ok().and_then(|mut d| d.take())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(w: u32, h: u32, f: impl Fn(u32, u32) -> Rgb) -> Wall {
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let c = f(x, y);
                px.extend_from_slice(&[(c[2] * 255.0) as u8, (c[1] * 255.0) as u8, (c[0] * 255.0) as u8, 255]);
            }
        }
        Wall { px, w, h, iw: w as f32 * 10.0, ih: h as f32 * 10.0, style: 10, tile: false, solid: [0.0; 3] }
    }

    #[test]
    fn the_colour_under_a_widget_follows_the_fill() {
        // Left half red, right half blue, on a 16:9 image filling a 16:9 monitor.
        let wall = img(32, 18, |x, _| if x < 16 { [1.0, 0.0, 0.0] } else { [0.0, 0.0, 1.0] });
        let mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let right = wall.under(mon, RECT { left: 1700, top: 40, right: 1864, bottom: 204 });
        assert!(right[2] > 0.99 && right[0] < 0.01);
        let left = wall.under(mon, RECT { left: 16, top: 40, right: 180, bottom: 204 });
        assert!(left[0] > 0.99 && left[2] < 0.01);
        // A second monitor at x 1920.. maps the same image onto itself.
        let m2 = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        let r2 = wall.under(m2, RECT { left: 3620, top: 40, right: 3784, bottom: 204 });
        assert!(r2[2] > 0.99);
        // No wallpaper: the desktop colour.
        assert_eq!(Wall::solid([0.2, 0.3, 0.4]).under(mon, RECT { left: 0, top: 0, right: 10, bottom: 10 }), [0.2, 0.3, 0.4]);
    }
}
