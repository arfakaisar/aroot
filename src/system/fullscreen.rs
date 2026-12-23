//! Aroot's own fullscreen detection, for both shell modes (vault: Shell Mode, ADR-022).
//!
//! In companion mode the shell reports full screen (`ABN_FULLSCREENAPP`) and
//! `SHQueryUserNotificationState` adds D3D exclusive / presentation mode. In shell mode nobody
//! sends the report, so game mode (Game and Anti-cheat Safety, rule 4) must find a window that
//! fills its monitor by itself. This module holds that rule:
//!
//! - **Pure rectangles** (`fills`, unit-tested): a window fills its monitor when its rectangle
//!   (or its DWM visible frame) reaches every edge, with 1 px of slack for windows that are not
//!   maximized. A maximized window counts only without a caption and only on the Dock's
//!   monitor (Aroot reserves no space elsewhere, so a maximized frameless app fills those).
//! - **Reads** (`geometry`): window rect, monitor rect, maximized, caption, and the DWM frame
//!   only when the rect alone falls short. Rectangles and styles only: no process handle,
//!   nothing injected, nothing polled. The caller decides when to look (focus change, the front
//!   app's coalesced move, a cloak / hide of the watched window, a display change, the shell
//!   hook's `HSHELL_FULLSCREENENTER/EXIT`).
//!
//! Which window is a game and which a fullscreen app is decided by the caller, unchanged
//! (ADR-017: listed game, window class).

use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// How far a window that is not maximized may fall short of a monitor edge and still fill it
/// (px). Some borderless games and players size their window one pixel short of the monitor.
pub const SLACK: i32 = 1;

/// `HSHELL_FULLSCREENENTER` / `HSHELL_FULLSCREENEXIT` (Windows 8+, lParam = the window).
pub const HSHELL_FULLSCREENENTER: u32 = 0x35;
pub const HSHELL_FULLSCREENEXIT: u32 = 0x36;

/// The game window being watched while it fills its monitor (0 = none). The out-of-context
/// WinEvent callback reads it: a cloak or hide of exactly this window is worth a new look even
/// in game mode (one compare per event, nothing else).
pub static WATCHED: AtomicIsize = AtomicIsize::new(0);

/// The game window other displays are off for (0 = none, ADR-051): watched the same way, also
/// while another window is in front of it on its own display.
pub static PLAYED: AtomicIsize = AtomicIsize::new(0);

/// What decides whether a window fills its monitor.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Geometry {
    /// `GetWindowRect` (physical pixels: Aroot is per-monitor aware).
    pub window: RECT,
    /// DWM's visible frame (`DWMWA_EXTENDED_FRAME_BOUNDS`), read only when `window` falls short.
    pub frame: Option<RECT>,
    /// The monitor the window is on (nearest).
    pub monitor: RECT,
    pub zoomed: bool,
    pub caption: bool,
}

/// `r` reaches every edge of `m`, each within `slack` pixels.
pub fn covers(r: &RECT, m: &RECT, slack: i32) -> bool {
    if m.right <= m.left || m.bottom <= m.top {
        return false;
    }
    r.left <= m.left + slack && r.top <= m.top + slack && r.right >= m.right - slack && r.bottom >= m.bottom - slack
}

/// The window fills its monitor (`home` = the Dock's monitor). A maximized window with a
/// caption is an ordinary window; a maximized frameless one counts only on `home` and only
/// when it reaches the edges exactly (its size comes from the work area there).
pub fn fills(g: &Geometry, home: &RECT) -> bool {
    let slack = if g.zoomed {
        if g.caption || g.monitor != *home {
            return false;
        }
        0
    } else {
        SLACK
    };
    covers(&g.window, &g.monitor, slack) || g.frame.is_some_and(|f| covers(&f, &g.monitor, slack))
}

/// Read what `fills` needs about `h` (None: no rect or no monitor, e.g. a window just gone).
pub fn geometry(h: HWND) -> Option<Geometry> {
    unsafe {
        let mut window = RECT::default();
        GetWindowRect(h, &mut window).ok()?;
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return None;
        }
        let zoomed = IsZoomed(h).as_bool();
        let caption = WINDOW_STYLE(GetWindowLongPtrW(h, GWL_STYLE) as u32).contains(WS_CAPTION);
        let slack = if zoomed { 0 } else { SLACK };
        // The DWM frame only matters when the rect alone falls short (one call saved per look).
        let frame = if covers(&window, &mi.rcMonitor, slack) {
            None
        } else {
            let mut f = RECT::default();
            DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut f as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).ok().map(|_| f)
        };
        Some(Geometry { window, frame, monitor: mi.rcMonitor, zoomed, caption })
    }
}

/// `h` fills its monitor right now (`home` = the Dock's monitor).
pub fn window_fills(h: HWND, home: &RECT) -> bool {
    !h.is_invalid() && geometry(h).is_some_and(|g| fills(&g, home))
}

/// A window that was seen filling its monitor still does: it exists, is shown, not minimized,
/// not cloaked (another virtual desktop), and still reaches the edges.
pub fn still_fills(h: HWND, home: &RECT) -> bool {
    unsafe { IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && !crate::system::sysinfo::is_cloaked(h) && window_fills(h, home) }
}

/// The monitor `h` is on.
pub fn monitor_of(h: HWND) -> HMONITOR {
    unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) }
}

/// Is `h` a watched game window (see `WATCHED`, `PLAYED`)?
pub fn is_watched(h: HWND) -> bool {
    let h = h.0 as isize;
    h != 0 && (WATCHED.load(Ordering::Relaxed) == h || PLAYED.load(Ordering::Relaxed) == h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(l: i32, t: i32, rt: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: rt, bottom: b }
    }

    const PRIMARY: RECT = RECT { left: 0, top: 0, right: 2560, bottom: 1600 };
    /// A second monitor to the left, lower, at another scale.
    const SECOND: RECT = RECT { left: -1920, top: 200, right: 0, bottom: 1280 };

    fn g(window: RECT, monitor: RECT) -> Geometry {
        Geometry { window, frame: None, monitor, zoomed: false, caption: false }
    }

    #[test]
    fn borderless_window_exactly_on_its_monitor_fills_it() {
        assert!(fills(&g(PRIMARY, PRIMARY), &PRIMARY));
        assert!(fills(&g(SECOND, SECOND), &PRIMARY));
        // Bigger than the monitor (exclusive games, windows with their borders off-screen).
        assert!(fills(&g(r(-8, -31, 2568, 1608), PRIMARY), &PRIMARY));
    }

    #[test]
    fn one_pixel_short_still_fills_two_do_not() {
        assert!(fills(&g(r(0, 0, 2560, 1599), PRIMARY), &PRIMARY));
        assert!(fills(&g(r(1, 1, 2559, 1599), PRIMARY), &PRIMARY));
        assert!(!fills(&g(r(0, 0, 2560, 1598), PRIMARY), &PRIMARY));
        assert!(!fills(&g(r(2, 0, 2560, 1600), PRIMARY), &PRIMARY));
    }

    #[test]
    fn maximized_with_a_caption_is_an_ordinary_window() {
        // Its invisible resize borders reach past a monitor with no reserved space.
        let w = Geometry { window: r(-8, -8, 2568, 1608), frame: None, monitor: PRIMARY, zoomed: true, caption: true };
        assert!(!fills(&w, &PRIMARY));
        let w2 = Geometry { monitor: SECOND, window: r(-1928, 192, 8, 1288), ..w };
        assert!(!fills(&w2, &PRIMARY));
    }

    #[test]
    fn maximized_frameless_counts_only_on_the_docks_monitor_and_only_exactly() {
        let home = Geometry { window: PRIMARY, frame: None, monitor: PRIMARY, zoomed: true, caption: false };
        assert!(fills(&home, &PRIMARY));
        // On another monitor its work area is the whole monitor: an app, not full screen.
        let other = Geometry { window: SECOND, monitor: SECOND, ..home };
        assert!(!fills(&other, &PRIMARY));
        // One pixel short (an auto-hide AppBar edge): no slack for maximized windows.
        let short = Geometry { window: r(0, 0, 2560, 1599), ..home };
        assert!(!fills(&short, &PRIMARY));
        // Under the menu bar's reserved space: not full screen.
        let under_bar = Geometry { window: r(0, 48, 2560, 1600), ..home };
        assert!(!fills(&under_bar, &PRIMARY));
    }

    #[test]
    fn ordinary_and_snapped_windows_do_not_fill() {
        assert!(!fills(&g(r(100, 100, 1400, 900), PRIMARY), &PRIMARY));
        assert!(!fills(&g(r(0, 0, 1280, 1600), PRIMARY), &PRIMARY));
        assert!(!fills(&g(r(-1920, 200, -960, 1280), SECOND), &PRIMARY));
    }

    #[test]
    fn the_dwm_frame_decides_when_the_rect_falls_short() {
        // A rect read through DPI virtualisation (150 %) while DWM's frame is physical.
        let w = Geometry { window: r(0, 0, 1707, 1067), frame: Some(PRIMARY), monitor: PRIMARY, zoomed: false, caption: false };
        assert!(fills(&w, &PRIMARY));
        // A frame inset like an ordinary window's: neither fills.
        let w2 = Geometry { frame: Some(r(7, 0, 2553, 1593)), ..w };
        assert!(!fills(&w2, &PRIMARY));
    }

    #[test]
    fn a_window_across_two_monitors_fills_the_one_it_is_on() {
        // MonitorFromWindow picks the monitor with the largest share: this one covers it.
        let span = r(-1920, 0, 2560, 1600);
        assert!(fills(&g(span, PRIMARY), &PRIMARY));
        assert!(!fills(&g(r(-200, 0, 2360, 1600), PRIMARY), &PRIMARY));
    }

    #[test]
    fn an_empty_monitor_never_counts() {
        assert!(!covers(&r(0, 0, 10, 10), &r(0, 0, 0, 0), SLACK));
    }
}
