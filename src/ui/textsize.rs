//! Windows' text size (Settings > Accessibility > Text size, 100-225 %) for Aroot's surfaces.
//!
//! A surface scales as a whole: its text, rows, symbols and margins grow together (a larger
//! scale for its layout), so nothing clips or overlaps and the proportions stay the ones the
//! HIG notes measured. `zoom` caps that so the surface still fits its display; at 100 % every
//! function here returns exactly 1.0, so nothing changes by a pixel.
//!
//! Scaled: menus, status panels, System Settings, dialogs, notification banners, Mission Control's
//! desktop strip and labels.
//! Not scaled (fixed heights, as on macOS): the menu bar, the Dock and its labels.
//!
//! The factor comes from `UISettings` with its change event (no polling), read on a short-lived
//! thread at startup. Off-screen renders never read it, so their pixels do not depend on the PC;
//! `AROOT_TEXT_SCALE=1.25` sets it for them (development builds).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use windows::UI::ViewManagement::UISettings;

/// Posted to the app's window when the text size changed (`text_scale` has the new value).
pub const WM_APP_TEXT_SIZE: u32 = WM_APP + 230;

/// Windows' own range.
const MAX: f32 = 2.25;
/// The factor in thousandths (0 = not set yet).
static FACTOR: AtomicU32 = AtomicU32::new(0);

/// Windows' text size, 1.0..=2.25.
pub fn text_scale() -> f32 {
    match FACTOR.load(Ordering::Relaxed) {
        0 => initial(),
        // (Exactly 1.0 at 100 %.)
        v => v as f32 / 1000.0,
    }
}

#[cfg(aroot_dev)]
fn initial() -> f32 {
    static ENV: OnceLock<f32> = OnceLock::new();
    *ENV.get_or_init(|| std::env::var("AROOT_TEXT_SCALE").ok().and_then(|v| v.parse::<f32>().ok()).map_or(1.0, |f| thousandths(f as f64) as f32 / 1000.0))
}

#[cfg(not(aroot_dev))]
fn initial() -> f32 {
    1.0
}

fn thousandths(f: f64) -> u32 {
    if !f.is_finite() {
        return 1000;
    }
    (f.clamp(1.0, MAX as f64) * 1000.0).round() as u32
}

/// Read the factor and follow it: `hwnd` gets `WM_APP_TEXT_SIZE` on every change (also when the
/// first read finds more than 100 %). Call once.
pub fn watch(hwnd: HWND) {
    let h = hwnd.0 as isize;
    let started = std::thread::Builder::new().name("aroot-text-size".into()).spawn(move || {
        // The event comes on a thread of the process' MTA, which outlives this one.
        crate::system::controls::keep_mta();
        static SETTINGS: OnceLock<UISettings> = OnceLock::new();
        let Ok(st) = UISettings::new() else { return };
        let read = move |st: &UISettings| {
            let Ok(f) = st.TextScaleFactor() else { return };
            let new = thousandths(f);
            let old = FACTOR.swap(new, Ordering::Relaxed);
            if new != if old == 0 { 1000 } else { old } {
                unsafe {
                    let _ = PostMessageW(Some(HWND(h as *mut _)), WM_APP_TEXT_SIZE, WPARAM(0), LPARAM(0));
                }
            }
        };
        let _ = st.TextScaleFactorChanged(&windows::Foundation::TypedEventHandler::new(move |s: windows::core::Ref<UISettings>, _| {
            if let Some(s) = s.as_ref() {
                read(s);
            }
            Ok(())
        }));
        read(&st);
        // Kept for the life of the process: dropping it ends the event.
        let _ = SETTINGS.set(st);
    });
    if let Err(e) = started {
        crate::util::log(&format!("text size: {e}"));
    }
}

/// How much to enlarge a surface that needs `need` DIP (width, height) at 100 % on a display area
/// of `avail` px at scale `s`: the text size, less where it would not fit, never below 1.
pub fn zoom(s: f32, avail: (f32, f32), need: (f32, f32)) -> f32 {
    capped(text_scale(), s, avail, need)
}

fn capped(factor: f32, s: f32, avail: (f32, f32), need: (f32, f32)) -> f32 {
    if factor <= 1.0 {
        return 1.0;
    }
    let fit = |px: f32, dip: f32| px / (dip * s).max(1.0);
    factor.min(fit(avail.0, need.0)).min(fit(avail.1, need.1)).max(1.0)
}

/// Width and height (px) of a monitor rect.
pub fn size(r: &RECT) -> (f32, f32) {
    ((r.right - r.left) as f32, (r.bottom - r.top) as f32)
}

fn monitor(h: HMONITOR) -> RECT {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(h, &mut mi);
    }
    mi.rcMonitor
}

/// The display a window is on.
pub fn monitor_of(h: HWND) -> RECT {
    monitor(unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) })
}

/// The display a point is on.
pub fn monitor_at(p: POINT) -> RECT {
    monitor(unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_one_at_100_percent() {
        assert_eq!(thousandths(1.0) as f32 / 1000.0, 1.0);
        // Even where the surface does not fit at all.
        assert_eq!(capped(1.0, 1.5, (100.0, 100.0), (324.0, 480.0)), 1.0);
    }

    #[test]
    fn windows_range() {
        assert_eq!(thousandths(0.5), 1000);
        assert_eq!(thousandths(1.25), 1250);
        assert_eq!(thousandths(9.0), 2250);
        assert_eq!(thousandths(f64::NAN), 1000);
    }

    #[test]
    fn capped_by_the_display() {
        // 4K at 200 %: room for all of it.
        assert_eq!(capped(2.25, 2.0, (3840.0, 2400.0), (324.0, 480.0)), 2.25);
        // 1080p at 150 %: 720 DIP high, so 480 DIP grow to 1.5 at most.
        assert!((capped(2.25, 1.5, (1920.0, 1080.0), (324.0, 480.0)) - 1.5).abs() < 1e-4);
        // Too small already: never shrunk below its 100 % size.
        assert_eq!(capped(2.25, 1.5, (400.0, 300.0), (324.0, 480.0)), 1.0);
    }
}
