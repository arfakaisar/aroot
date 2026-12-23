//! Smart dock: does the front window cover the dock, reveal/conceal, the liquid edge check and
//! the location hook that follows the front app.

use super::*;

/// No window of the front app moved for this long: the next move starts a new burst.
const LOCATION_REST: Duration = Duration::from_secs(1);

impl App {
    pub(super) fn should_hide_dock(&self) -> bool {
        // On its way to another display.
        if self.dock_goes.is_some() {
            return true;
        }
        let menu_on_dock = self.menu.is_open() && matches!(self.menu_ctx, Some(MenuCtx::Item(_)) | Some(MenuCtx::DockBg));
        // (Also until glass is back that pours into it.)
        if menu_on_dock || self.preview.open || self.dock.kbd.is_some() || self.poured().is_some() {
            return false;
        }
        // Visiting another monitor: up while called there (like auto-hide).
        if self.dock_away.is_some() {
            return !self.revealed;
        }
        // Its display is off while unused: away with the rest.
        if self.dock_screen_off() {
            return true;
        }
        // An app in full screen: away until called from the bottom edge, in every mode.
        if self.dock_over_app() {
            return !self.revealed;
        }
        match self.cfg.dock_mode {
            DockMode::Always => false,
            DockMode::Smart => self.cover && !self.revealed,
            DockMode::AutoHide => !self.revealed,
        }
    }

    pub(super) fn update_dock_visibility(&mut self) {
        if self.ui_hidden {
            return;
        }
        let hide = self.should_hide_dock();
        if !self.dock.set_hidden(hide) {
            return;
        }
        if !hide && !self.dock_bg_visible {
            self.dock_bg_visible = true;
            if !self.game_mode {
                unsafe {
                    let _ = ShowWindow(self.dock.bg, SW_SHOWNOACTIVATE);
                }
                self.dock.host.shown();
            }
        }
        if hide {
            self.kill(TIMER_PREVIEW);
            self.preview_wait = None;
        }
        self.start_anim();
    }

    /// Smart mode: does the active window overlap the dock? Also caches its rect for the genie.
    /// A window of the front app moved or changed size (coalesced, see WM_APP_LOCATION).
    pub(super) fn on_location(&mut self) {
        self.kill(TIMER_LOCATION);
        let moves = self.last_location.replace(Instant::now()).is_none_or(|t| t.elapsed() >= LOCATION_REST);
        if !self.game_mode {
            // Moved by something other than a drag (Win+arrow, an app placing its own window):
            // resting glass follows at full rate from here. Once per burst, so that an app that
            // keeps moving its window doesn't hold the rate up. (And when it comes to another
            // display on its way, also in a drag.)
            crate::ui::liquid::moved(unsafe { GetForegroundWindow() }, moves);
            // The fullscreen app came out of full screen without a shell report, or the front app
            // went into it (F11, a game going borderless after its splash screen): own
            // fullscreen detection, needed where the shell sends no report (shell mode).
            // (A window moving on another display leaves that app in full screen.)
            if self.full_app_on_front_display() || self.fullscreen_changed() || self.extra_fullscreen_changed() {
                self.evaluate_game_mode();
            }
            self.bars_follow();
            self.evaluate_cover();
            self.lens_check(false);
            self.bar_fill(false);
            // Traffic light plates follow their windows themselves; whether one went in or out
            // of full screen is looked at once the moves settle.
            self.one_shot(TIMER_PLATES, 150);
        }
    }

    pub(super) fn evaluate_cover(&mut self) {
        let cover = self.compute_cover();
        if cover != self.cover {
            self.cover = cover;
            // (One of our own windows in front, a menu or the Dock itself, uncovers nothing; over an
            // app in full screen it is the pointer that keeps the Dock up. `TIMER_CONCEAL` ends both.)
            if !cover && !self.dock_over_app() && !self.is_own(unsafe { GetForegroundWindow() }) {
                self.revealed = false;
                self.kill(TIMER_CONCEAL);
            }
            self.update_dock_visibility();
        }
    }

    pub(super) fn compute_cover(&mut self) -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_invalid() || self.is_own(fg) || sysinfo::is_shell_window(fg) {
                return false;
            }
            // A snip or Alt+Tab over everything: the Dock stays as it is.
            if self.is_cover_surface(fg) {
                return self.cover;
            }
            let root = GetAncestor(fg, GA_ROOT);
            let root = if root.is_invalid() { fg } else { root };
            if !IsWindowVisible(root).as_bool() || IsIconic(root).as_bool() || sysinfo::is_cloaked(root) {
                return false;
            }
            let mut wr = RECT::default();
            if GetWindowRect(root, &mut wr).is_err() || wr.left <= -30000 {
                return false;
            }
            // Visible frame (without the invisible resize borders).
            let mut fr = wr;
            let _ = DwmGetWindowAttribute(root, DWMWA_EXTENDED_FRAME_BOUNDS, &mut fr as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32);
            self.remember_rect(root, wr, fr);
            // Genie: have the capture view waiting behind the active window (no blink on minimize).
            let in_dock = self.dock.find_by_hwnd(root).is_some();
            if crate::util::debug() {
                log(&format!("cover: fg {:?} in_dock={in_dock}", root.0));
            }
            // (Staged: never the game's window or one on its display, `genie_place`.)
            let beside_game = self.staged() && self.genie_place(root).is_none();
            if self.genie_enabled() && !self.game_mode && in_dock && !moving() && !beside_game {
                let radius = self.corner_radius(root, fr);
                self.genie.prepare(root, wr, fr, radius);
            } else {
                self.genie.unprepare();
            }
            if self.cfg.dock_mode != DockMode::Smart || self.flyout_place(root).is_some() {
                return false;
            }
            let mut z = self.dock.rest_bounds();
            z.bottom = self.dock_space().0.bottom;
            fr.left < z.right && fr.right > z.left && fr.top < z.bottom && fr.bottom > z.top
        }
    }

    /// Liquid edge: is anything but the wallpaper under the dock? `full` = scan every window
    /// (window shown/hidden/created/destroyed, focus change); otherwise only the foreground
    /// window moved (its coalesced LOCATIONCHANGE): one rect check against the cached rest.
    pub(super) fn lens_check(&mut self, full: bool) {
        if self.game_mode || !self.dock.lens.active() {
            return;
        }
        let zone = self.dock.lens_zone();
        let fg = unsafe {
            let f = GetForegroundWindow();
            let root = GetAncestor(f, GA_ROOT);
            if root.is_invalid() { f } else { root }
        };
        if full {
            self.lens_others = crate::ui::lens::windows_over(zone, fg);
        }
        let covered = self.lens_others || crate::ui::lens::window_over(fg, zone);
        if self.dock.lens.set_covered(covered) {
            self.start_anim();
        }
    }

    pub(super) fn remember_rect(&mut self, h: HWND, r: RECT, frame: RECT) {
        if self.rects.len() > 256 {
            self.rects.retain(|&k, _| unsafe { IsWindow(Some(HWND(k as *mut _))).as_bool() });
        }
        self.rects.insert(h.0 as isize, (r, frame));
    }

    /// Follow position changes of the foreground app only (re-targeted on focus change).
    pub(super) fn retarget_location_hook(&mut self) {
        let fg = unsafe { GetForegroundWindow() };
        // Own fullscreen detection rides on it (`on_location`). On by default (smart dock, genie,
        // unibody bar); in shell mode always, where no shell report comes. Off in game mode.
        let wanted = self.cfg.dock_mode == DockMode::Smart
            || self.cfg.genie
            || self.dock.lens.enabled()
            || (self.bar.is_some() && self.cfg.menubar_match)
            || !self.bars.is_empty()
            || crate::ui::notify::shell_mode();
        // Never on a game's process (game mode, or a game on another display: ADR-026).
        let pid = if self.game_mode || !wanted || fg.is_invalid() || self.is_own(fg) || sysinfo::is_game_window(fg) {
            0
        } else {
            sysinfo::window_pid(fg)
        };
        if self.sys.loc_hook.map(|(_, p)| p) == Some(pid) || (pid == 0 && self.sys.loc_hook.is_none()) {
            return;
        }
        if let Some((h, _)) = self.sys.loc_hook.take() {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
        if pid != 0 {
            let h = unsafe { SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, None, Some(loc_event), pid, 0, WINEVENT_OUTOFCONTEXT) };
            if !h.is_invalid() {
                self.sys.loc_hook = Some((h, pid));
            }
        }
    }

    pub(super) fn cursor_local(&self) -> (f32, f32) {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        ((p.x - self.dock.geo.ov_x) as f32, (p.y - self.dock.geo.ov_y) as f32)
    }

    /// Pointer over the shown dock (incl. the room magnified icons and labels use).
    pub(super) fn cursor_over_dock(&self) -> bool {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        if self.preview.contains_screen(p) {
            return true;
        }
        let b = self.dock.rest_bounds();
        let (mon, s) = self.dock_space();
        let lift = (self.dock.geo.base * (self.dock.geo.mag - 1.0)).max(0.0) as i32 + (8.0 * s) as i32;
        p.x >= b.left - (24.0 * s) as i32 && p.x <= b.right + (24.0 * s) as i32 && p.y >= b.top - lift && p.y <= mon.bottom
    }

    /// While revealed over a window: keep checking (2x/s) until the pointer has left.
    pub(super) fn arm_conceal(&self, ms: u32) {
        if self.revealed {
            self.one_shot(TIMER_CONCEAL, ms);
        }
    }

    /// Dock mode changed (menu or config reload): reserved space, hooks and visibility.
    pub(super) fn apply_dock_mode(&mut self) {
        self.revealed = false;
        self.kill(TIMER_CONCEAL);
        self.set_appbar_positions();
        self.retarget_location_hook();
        self.cover = self.compute_cover();
        self.update_dock_visibility();
        self.start_anim();
    }
}
