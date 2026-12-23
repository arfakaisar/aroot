//! Windows flyouts (Quick Settings, Notifications) placed under the menu bar.

use super::*;

pub(super) fn visible_flyout_candidates() -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<HWND>);
        if IsWindowVisible(h).as_bool() && !sysinfo::is_cloaked(h) && sysinfo::class_name(h) == "Windows.UI.Core.CoreWindow" {
            v.push(h);
        }
        TRUE
    }
    let mut v = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize));
        let fg = GetForegroundWindow();
        v.retain(|h| *h != fg);
    }
    v
}

impl App {
    /// Is a Windows flyout in front? (Quick Settings, Notifications, Search)
    pub(super) fn flyout_place(&mut self, fg: HWND) -> Option<flyout::Place> {
        // Shell mode: those flyouts belong to Explorer, which doesn't run (ADR-022).
        if fg.is_invalid() || self.is_own(fg) || crate::shell::is_shell() {
            return None;
        }
        let procs = &mut self.procs;
        flyout::classify(fg, || procs.name(sysinfo::window_pid(fg)))
    }

    pub(super) fn check_flyout(&mut self) {
        let fg = unsafe { GetForegroundWindow() };
        // Focus moving inside a flyout that is already being placed: nothing to do.
        if matches!(self.fly.active, Some((a, _)) if a == fg) {
            return;
        }
        if self.flyout_place(fg).is_some() {
            self.check_flyout_hwnd(fg);
        }
    }

    /// A window was shown / uncloaked: if it's a flyout, (re)start placing it — also when it
    /// is the same window as before (flyout hosts are reused, reopened ones need placing again).
    pub(super) fn check_flyout_hwnd(&mut self, h: HWND) {
        let place = self.flyout_place(h);
        if place.is_some() && crate::util::debug() {
            let name = self.procs.name(sysinfo::window_pid(h)).unwrap_or_default();
            log(&format!("flyout? {:?} class={} proc={} -> {:?}", h.0, sysinfo::class_name(h), name, place));
        }
        if let Some(place) = place {
            self.fly.start(h, place);
            // Use the cached size right away (instant), then re-measure on the timer.
            self.adjust_flyout(false);
            // Measured before: wait for the slide-in animation before re-measuring.
            let first = if self.fly.known(h) { 450 } else { 40 };
            if self.fly.known(h) {
                self.fly.ticks = 5;
            }
            self.one_shot(TIMER_FLYOUT, first);
        }
    }

    pub(super) fn flyout_visible(h: HWND) -> bool {
        unsafe { IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() && !sysinfo::is_cloaked(h) }
    }

    pub(super) fn adjust_flyout(&mut self, measure: bool) {
        let Some((h, place)) = self.fly.active else { return };
        // The flyout's own monitor. Menu bar + dock live on the primary one only: elsewhere
        // just use that monitor's work area with a small margin (and its own DPI).
        if let Some((mon, work, s)) = flyout::monitor_of(h) {
            if mon != self.mon {
                let top = work.top + (8.0 * s) as i32;
                self.fly.adjust(h, place, work, top, s, measure);
                return;
            }
        }
        let top = match &self.bar {
            Some(b) => b.y + b.h + (6.0 * self.scale) as i32,
            None => self.mon.top + (8.0 * self.scale) as i32,
        };
        // Work area = screen minus menu bar & dock (flyouts never cover the dock).
        let mut area = self.mon;
        if self.dock_own.is_none() && (self.cfg.dock_mode == DockMode::Always || !self.dock.wants_hidden()) {
            area.bottom -= self.dock.geo.reserve();
        }
        self.fly.adjust(h, place, area, top, self.scale, measure);
    }
}
