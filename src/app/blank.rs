//! Second screens off while unused (`screen_off_min`, default 5). Windows can only turn off
//! every display at once, so a monitor other than the primary that nobody used for that long is
//! covered in black instead: on an OLED panel black pixels are off (no light, no wear). The
//! pointer entering it, or a window there coming to the front, brings it back at once.
//!
//! No work of its own: "used" is sampled on the clock's minute tick (pointer and front window)
//! and on foreground changes; the cover is a plain black window that waits for the mouse.
//! While an app asks for the display to stay on (a video playing) and has a window on that
//! monitor, it stays on.

use super::*;

/// A monitor other than the primary.
pub(super) struct Screen {
    pub mon: RECT,
    /// Last seen in use (pointer on it, or the front window on it).
    used: Instant,
    /// The black cover while it is off: the monitor but its last row, and that row (no window
    /// of ours covers a whole monitor, or the shell would report a fullscreen app = game mode).
    cover: Option<[HWND; 2]>,
}

impl Screen {
    /// It is off: covered in black.
    pub fn is_off(&self) -> bool {
        self.cover.is_some()
    }
}

fn monitor_of_point(p: POINT, mons: &[Screen]) -> Option<usize> {
    mons.iter().position(|s| p.x >= s.mon.left && p.x < s.mon.right && p.y >= s.mon.top && p.y < s.mon.bottom)
}

/// An app asks for the display to stay on (video players, browsers playing a video).
fn display_required() -> bool {
    let mut st: u32 = 0;
    let ok = unsafe {
        windows::Win32::System::Power::CallNtPowerInformation(
            windows::Win32::System::Power::SystemExecutionState,
            None,
            0,
            Some(&mut st as *mut u32 as *mut _),
            4,
        )
    };
    ok.is_ok() && st & ES_DISPLAY_REQUIRED.0 != 0
}

impl App {
    /// Monitors changed: every cover goes, the other monitors count as just used. (Also runs on
    /// a relayout for a setting: the same monitors keep their state.)
    pub(super) fn rebuild_screens(&mut self) {
        let mons: Vec<RECT> = super::dock_visit::other_monitors(self.mon).into_iter().map(|m| m.0).collect();
        if mons.len() == self.screens.len() && mons.iter().zip(&self.screens).all(|(m, s)| *m == s.mon) {
            return;
        }
        for s in std::mem::take(&mut self.screens) {
            if let Some(c) = s.cover {
                for h in c {
                    unsafe {
                        let _ = DestroyWindow(h);
                    }
                }
            }
        }
        let now = Instant::now();
        self.screens = mons.into_iter().map(|mon| Screen { mon, used: now, cover: None }).collect();
    }

    /// Clock minute tick: note what is in use, turn off what wasn't for `screen_off_min`.
    pub(super) fn screens_tick(&mut self) {
        let min = self.cfg.screen_off_min;
        // Never a black cover over a game's display (ADR-026).
        if min == 0 || self.screens.is_empty() || self.ui_hidden || self.staged() {
            return;
        }
        self.screens_note_use();
        let limit = Duration::from_secs(min as u64 * 60);
        let video = display_required();
        for i in 0..self.screens.len() {
            let s = &self.screens[i];
            if s.cover.is_some() || s.used.elapsed() + Duration::from_secs(2) < limit {
                continue;
            }
            if video && self.app_window_on(s.mon) {
                continue;
            }
            self.screen_off(i);
        }
    }

    /// The pointer's and the front window's monitors are in use.
    fn screens_note_use(&mut self) {
        let now = Instant::now();
        let mut p = POINT::default();
        if unsafe { GetCursorPos(&mut p) }.is_ok() {
            if let Some(i) = monitor_of_point(p, &self.screens) {
                if self.screens[i].cover.is_none() {
                    self.screens[i].used = now;
                }
            }
        }
        if let Some(i) = self.fg_screen() {
            self.screens[i].used = now;
        }
    }

    /// The monitor (of `screens`) the front app window is on.
    fn fg_screen(&self) -> Option<usize> {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_invalid() || self.is_own(fg) || sysinfo::is_shell_window(fg) || IsIconic(fg).as_bool() {
                return None;
            }
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
                return None;
            }
            self.screens.iter().position(|s| s.mon == mi.rcMonitor)
        }
    }

    /// Some visible app window lies on monitor `mon`.
    fn app_window_on(&self, mon: RECT) -> bool {
        struct Ctx<'a> {
            app: &'a App,
            mon: RECT,
            found: bool,
        }
        unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
            let c = &mut *(lp.0 as *mut Ctx);
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || sysinfo::is_cloaked(h) || c.app.is_own(h) || sysinfo::is_shell_window(h) {
                return TRUE;
            }
            let mut r = RECT::default();
            if GetWindowRect(h, &mut r).is_ok() && r.right - r.left > 100 && r.bottom - r.top > 100 && r.left < c.mon.right && r.right > c.mon.left && r.top < c.mon.bottom && r.bottom > c.mon.top {
                c.found = true;
                return FALSE;
            }
            TRUE
        }
        let mut c = Ctx { app: self, mon, found: false };
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(&mut c as *mut _ as isize));
        }
        c.found
    }

    fn screen_off(&mut self, i: usize) {
        let m = self.screens[i].mon;
        let rows = [RECT { bottom: m.bottom - 1, ..m }, RECT { top: m.bottom - 1, ..m }];
        let mut hw = [HWND::default(); 2];
        for (k, r) in rows.iter().enumerate() {
            let Ok(h) = (unsafe { create(WINDOW_EX_STYLE(0), None, ROLE_SCREEN_OFF, false) }) else {
                for h in hw.iter().take(k) {
                    unsafe {
                        let _ = DestroyWindow(*h);
                    }
                }
                return;
            };
            unsafe {
                let _ = SetWindowPos(h, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
            hw[k] = h;
        }
        self.screens[i].cover = Some(hw);
        // A menu bar there would lie beside the cover, lit: away with the rest.
        self.bars_visible();
        if crate::util::debug() {
            log(&format!("screen off: {:?}", m));
        }
    }

    /// Back on: monitor `i`'s cover goes and it counts as used now.
    fn screen_on(&mut self, i: usize) {
        self.screens[i].used = Instant::now();
        if let Some(c) = self.screens[i].cover.take() {
            for h in c {
                unsafe {
                    let _ = DestroyWindow(h);
                }
            }
            self.bars_visible();
        }
    }

    /// The pointer reached a cover: that monitor is on again.
    pub(super) fn cover_mouse(&mut self, hwnd: HWND) {
        if let Some(i) = self.screens.iter().position(|s| s.cover.is_some_and(|c| c.contains(&hwnd))) {
            self.screen_on(i);
        }
    }

    /// The front window changed: its monitor is in use (and on, if it was off).
    pub(super) fn screens_foreground(&mut self) {
        if let Some(i) = self.fg_screen() {
            self.screen_on(i);
        }
    }

    pub(super) fn is_cover(&self, h: HWND) -> bool {
        self.screens.iter().any(|s| s.cover.is_some_and(|c| c.contains(&h)))
    }
}
