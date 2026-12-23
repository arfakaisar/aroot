//! Genie minimize/restore: where windows are, where they go in the dock, and the minimize events.

use super::*;

impl App {
    /// Where a window really is on screen (minimized windows: where it will come back):
    /// (window rect, visible frame, frame known). The frame is only known for windows seen while
    /// visible; otherwise it is the window rect.
    pub(super) fn window_rects(&self, h: HWND) -> Option<(RECT, RECT, bool)> {
        if let Some(&(r, f)) = self.rects.get(&(h.0 as isize)) {
            return Some((r, f, true));
        }
        let r = self.window_rect_placement(h)?;
        Some((r, r, false))
    }

    /// Everything the genie needs to know about where a window is (or comes back to).
    /// None = no genie for `h` here. While a game runs on another display (ADR-026): never for
    /// the game's own windows or a window on (or reaching onto) the game's display, and the
    /// genie runs on the CPU only.
    pub(super) fn genie_place(&self, h: HWND) -> Option<crate::ui::genie::Place> {
        let (win, frame, frame_known) = self.window_rects(h)?;
        if self.staged() {
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            if sysinfo::is_game_pid(pid) || super::game_mode::stage_touches_game(&win) {
                return None;
            }
            // Nor when the overlay, which spans the window and its icon, would cross the game's
            // display (a window on one side of it, the Dock on the other).
            if super::game_mode::stage_touches_game(&crate::ui::genie::area(win, self.genie_target(h))) {
                return None;
            }
        }
        Some(crate::ui::genie::Place { win, frame, frame_known, radius: self.corner_radius(h, frame) })
    }

    pub(super) fn window_rect_placement(&self, h: HWND) -> Option<RECT> {
        unsafe {
            let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            GetWindowPlacement(h, &mut wp).ok()?;
            let hmon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(hmon, &mut mi);
            if (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0 {
                return Some(mi.rcWork);
            }
            // rcNormalPosition is in workspace coordinates.
            let (dx, dy) = (mi.rcWork.left - mi.rcMonitor.left, mi.rcWork.top - mi.rcMonitor.top);
            let r = wp.rcNormalPosition;
            Some(RECT { left: r.left + dx, top: r.top + dy, right: r.right + dx, bottom: r.bottom + dy })
        }
    }

    /// Windows 11 corner radius of a window frame, on its own monitor and at that monitor's scale
    /// (DWM rounds the composed window, so a DPI-unaware app gets scaled corners too). None when
    /// it is maximized (or comes back maximized) or spans its monitor.
    pub(super) fn corner_radius(&self, h: HWND, frame: RECT) -> f32 {
        unsafe {
            let hmon = MonitorFromRect(&frame, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(hmon, &mut mi);
            let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            let maximized = IsZoomed(h).as_bool()
                || (IsIconic(h).as_bool() && GetWindowPlacement(h, &mut wp).is_ok() && (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0);
            if maximized || (frame.left <= mi.rcMonitor.left && frame.right >= mi.rcMonitor.right) {
                return 0.0;
            }
            let (mut dx, mut dy) = (0u32, 0u32);
            let dpi = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
                dx
            } else {
                windows::Win32::UI::HiDpi::GetDpiForWindow(h)
            };
            if dpi > 0 {
                8.0 * dpi as f32 / 96.0
            } else {
                8.0 * self.scale
            }
        }
    }

    /// Dock target of a genie: the app's icon, or the pill while the dock is away.
    pub(super) fn genie_target(&self, h: HWND) -> RECT {
        // The Dock is away under an app in full screen or a black cover on another display:
        // nothing flies over there, the window goes to the bottom of its own display.
        if self.dock.wants_hidden() && (self.dock_over_app() || self.dock_screen_off()) {
            if let Some((win, ..)) = self.window_rects(h) {
                let (mon, s) = self.space_at(((win.left + win.right) / 2, (win.top + win.bottom) / 2));
                if mon != self.dock_space().0 {
                    let (c, w) = ((mon.left + mon.right) / 2, (45.0 * s) as i32);
                    return RECT { left: c - w, top: mon.bottom - (8.0 * s) as i32, right: c + w, bottom: mon.bottom - (3.0 * s) as i32 };
                }
            }
        }
        if self.dock.wants_hidden() {
            return self.dock.pill_screen_rect();
        }
        match self.dock.find_by_hwnd(h) {
            // (The icon under the pointer that just clicked it is magnified, off its resting place.)
            Some(i) => self.dock.item_landing_rect(i),
            None => {
                let b = self.dock.rest_bounds();
                let c = (b.left + b.right) / 2;
                let sz = self.dock.geo.base as i32 / 2;
                RECT { left: c - sz, top: b.top + 4, right: c + sz, bottom: b.bottom - 4 }
            }
        }
    }

    pub(super) fn on_minimize_event(&mut self, start: bool, h: HWND) {
        if crate::util::debug() {
            let late = unsafe { windows::Win32::System::SystemInformation::GetTickCount() }.wrapping_sub(MIN_EVENT_TICK.load(Ordering::Relaxed));
            log(&format!("minimize event start={start} hwnd={:?} class={} late={late} ms", h.0, sysinfo::class_name(h)));
        }
        if h.is_invalid() || self.is_own(h) {
            if start {
                self.genie.unreveal(h);
            }
            return;
        }
        // Unibody bar: a window leaving fades the bar back at once (with the genie, not after
        // it); one coming back gets its colours from the cache, so no clear frame flashes.
        self.fill.skip = if start { h.0 as isize } else { 0 };
        self.bar_fill(false);
        if self.game_mode {
            // No genie while a game runs, and whatever snapshot this window had is stale now.
            if start {
                self.genie.unreveal(h);
            }
            self.genie.forget(h);
            return;
        }
        if !start {
            // Back on screen (the dock's own restore, Alt+Tab, the app itself): snapshot is stale,
            // and a genie of it still on its way would play over the real window.
            self.genie.restored(h);
            self.evaluate_cover();
            return;
        }
        let t_event = Instant::now();
        // Win+M / "Hide Others": one genie for the burst, the rest just go (no 30-55 ms capture
        // each on this thread, no cancelled animation). They pour back out normally on restore.
        let burst = self.genie.note_minimize();
        // (Behind the lock screen no frame would play it: its overlay stayed until the unlock.)
        let mut genie = self.genie_enabled() && !super::session::away() && !self.genie.animating(h);
        self.genie.set_cpu_only(self.staged());
        if genie && burst {
            if crate::util::debug() {
                log(&format!("genie: {:?} minimized in a burst: no genie", h.0));
            }
            genie = false;
        }
        if genie && self.dock.find_by_hwnd(h).is_none() {
            if crate::util::debug() {
                log(&format!("genie: {:?} '{}' not in dock", h.0, sysinfo::window_title(h)));
            }
            genie = false;
        }
        if genie {
            // GPU renderer builds on a worker thread while the window is captured. The idle
            // release is armed right away, so the device never stays if no animation follows.
            self.genie.prewarm();
            self.one_shot(TIMER_GPU_IDLE, 8000);
        }
        let place = if genie { self.genie_place(h) } else { None };
        // Snapshot first (before the dock moves), while the window's last frame is still exact.
        match &place {
            Some(p) => {
                self.genie.capture(h, p);
            }
            // The hook may have shown the waiting capture view: no genie, so take it away.
            None => self.genie.unreveal(h),
        }
        // The window left: the dock comes back first, so the genie lands on a real icon.
        self.evaluate_cover();
        let Some(place) = place else {
            if genie {
                log("genie: no rect");
            }
            return;
        };
        let target = self.genie_target(h);
        let started = self.genie.start(h, &place, target, true, self.dock.fg);
        self.genie_wake();
        if started {
            self.start_anim();
        }
        if crate::util::debug() {
            log(&format!("genie: event -> started in {:.1} ms", t_event.elapsed().as_secs_f32() * 1000.0));
        }
    }

    /// Minimize `h` (its dock icon clicked) with the genie started from the live window first (see
    /// `Genie::minimize_live`, which also minimizes it). false = not done: the caller minimizes it
    /// and the minimize event plays the genie as usual (genie off, aroot's UI over the window, ...).
    pub(super) fn minimize_with_genie(&mut self, h: HWND) -> bool {
        if !self.genie_enabled() || self.game_mode || self.genie.animating(h) {
            return false;
        }
        self.genie.set_cpu_only(self.staged());
        unsafe {
            if IsIconic(h).as_bool() || !IsWindowVisible(h).as_bool() || sysinfo::is_cloaked(h) {
                return false;
            }
        }
        let Some(place) = self.genie_place(h) else { return false };
        // The window is read from the screen: none of aroot's own surfaces may be over it.
        let overlaps = |r: RECT| r.left < place.frame.right && r.right > place.frame.left && r.top < place.frame.bottom && r.bottom > place.frame.top;
        let mut dock = self.dock.rest_bounds();
        // Magnified icons and the label above the hovered one.
        dock.top -= (self.dock.geo.base * (self.dock.geo.mag - 1.0)).max(0.0) as i32 + (48.0 * self.dock_space().1) as i32;
        let mut ours = vec![dock];
        unsafe {
            let mut popups = vec![self.menu.root.fg, self.menu.sub.fg, self.panel.fg, self.preview.fg, self.preview.bg];
            popups.extend(self.bar.iter().chain(self.bars.iter().map(|e| &e.bar)).map(|b| b.fg));
            for w in popups {
                let mut r = RECT::default();
                if IsWindowVisible(w).as_bool() && GetWindowRect(w, &mut r).is_ok() {
                    ours.push(r);
                }
            }
        }
        if ours.into_iter().any(overlaps) {
            return false;
        }
        self.genie.prewarm();
        self.one_shot(TIMER_GPU_IDLE, 8000);
        let target = self.genie_target(h);
        let started = self.genie.minimize_live(h, &place, target, self.dock.fg);
        self.genie_wake();
        if !started {
            return false;
        }
        self.start_anim();
        true
    }

    /// Bring a minimized window back out of its dock icon (genie), then focus it.
    pub(super) fn restore_with_genie(&mut self, h: HWND) -> bool {
        if !self.genie_enabled() || self.game_mode || unsafe { !IsIconic(h).as_bool() } {
            return false;
        }
        self.genie.set_cpu_only(self.staged());
        let Some(place) = self.genie_place(h) else { return false };
        self.genie.prewarm();
        self.one_shot(TIMER_GPU_IDLE, 8000);
        let target = self.genie_target(h);
        let started = self.genie.start(h, &place, target, false, self.dock.fg);
        self.genie_wake();
        if started {
            self.start_anim();
        }
        started
    }

    /// A genie cut short another window's restore: that window still comes forward, through
    /// `activate` (plain request only while a game is in front).
    fn genie_wake(&mut self) {
        for h in self.genie.take_wake() {
            self.activate(h);
        }
    }

    /// Genie minimize/restore is on and Reduce Motion is off (HIG: with Reduce Motion, windows
    /// minimize without the warp; the system minimize animation stays off as well).
    pub(super) fn genie_enabled(&self) -> bool {
        // (While a game runs on another display: the CPU warp only, `genie_place`, ADR-026.)
        self.cfg.genie && !crate::ui::appearance::reduce_motion()
    }

    /// `genie` changed (menu, Settings, Reload): the system minimize animation and the
    /// genie's state follow.
    pub(super) fn apply_genie_setting(&mut self) {
        if self.cfg.genie {
            shell::disable_min_animation();
        } else {
            self.genie.cancel_all();
            self.genie.clear_cache();
            self.genie.release_gpu();
            shell::restore_min_animation();
            self.recheck_deferred_fullscreen();
        }
    }
}
