//! The Dock on other displays (macOS: the Dock moves to the display whose bottom edge the
//! pointer rests on). Every monitor but the primary gets an invisible trigger strip along the
//! middle of its bottom edge. Resting on it brings the Dock up on that monitor, at its scale;
//! once the Dock has slid away there it goes back to the primary. No polling: the strip is a
//! window that receives the mouse like the hidden dock's own trigger.

use super::*;

/// The trigger strip on one monitor other than the primary.
pub(super) struct Edge {
    pub hwnd: HWND,
    /// The monitor and its scale.
    pub mon: RECT,
    pub s: f32,
    /// The pointer is on the strip and leave tracking is armed.
    pub tracking: bool,
}

/// Every monitor but the primary (`home`): its rect and scale.
pub(super) fn other_monitors(home: RECT) -> Vec<(RECT, f32)> {
    unsafe extern "system" fn add(h: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<(RECT, f32)>);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(h, &mut mi).as_bool() {
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            v.push((mi.rcMonitor, dx as f32 / 96.0));
        }
        TRUE
    }
    let mut v: Vec<(RECT, f32)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut v as *mut _ as isize));
    }
    v.retain(|m| m.0 != home);
    v
}

/// The strip: the middle 40 % of the bottom edge, as tall as the hidden dock's trigger.
fn strip(mon: RECT, s: f32) -> RECT {
    let w = mon.right - mon.left;
    let sw = (w as f32 * 0.40) as i32;
    let h = (3.0 * s).round().max(2.0) as i32;
    let left = mon.left + (w - sw) / 2;
    RECT { left, top: mon.bottom - h, right: left + sw, bottom: mon.bottom }
}

impl App {
    /// The monitor and scale the Dock is on now (the primary unless it visits another one).
    pub(super) fn dock_space(&self) -> (RECT, f32) {
        self.dock_away.unwrap_or_else(|| self.home_space())
    }

    /// Monitors changed: one trigger strip per monitor but the primary.
    pub(super) fn rebuild_edges(&mut self) {
        for e in self.edges.drain(..) {
            unsafe {
                let _ = DestroyWindow(e.hwnd);
            }
        }
        self.kill(TIMER_VISIT);
        if self.ui_hidden {
            return;
        }
        // Not on a display a game covers (ADR-026).
        for (mon, s) in other_monitors(self.mon).into_iter().filter(|m| !super::game_mode::stage_game_display(&m.0)) {
            let Ok(h) = (unsafe { create(WS_EX_LAYERED, None, ROLE_DOCK_EDGE, false) }) else { continue };
            let r = strip(mon, s);
            unsafe {
                // Alpha 1/255: receives the mouse, shows nothing.
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 1, LWA_ALPHA);
                let _ = SetWindowPos(h, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE);
                if !self.game_mode {
                    let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                }
            }
            self.edges.push(Edge { hwnd: h, mon, s, tracking: false });
        }
    }

    /// Mouse on a trigger strip: rest there for the reveal delay and the Dock comes.
    pub(super) fn edge_mouse(&mut self, hwnd: HWND, msg: u32) {
        let Some(i) = self.edges.iter().position(|e| e.hwnd == hwnd) else { return };
        match msg {
            WM_MOUSEMOVE => {
                if !self.edges[i].tracking {
                    self.edges[i].tracking = true;
                    Self::track_leave(hwnd);
                    self.visit_wait = Some(i);
                    self.one_shot(TIMER_VISIT, self.cfg.reveal_delay_ms.max(1));
                }
            }
            WM_MOUSELEAVE => {
                self.edges[i].tracking = false;
                if self.visit_wait == Some(i) {
                    self.visit_wait = None;
                    self.kill(TIMER_VISIT);
                }
            }
            // A click on the strip brings it at once.
            WM_LBUTTONDOWN => {
                self.kill(TIMER_VISIT);
                self.visit_wait = None;
                self.visit(i);
            }
            _ => {}
        }
    }

    pub(super) fn on_visit_timer(&mut self) {
        self.kill(TIMER_VISIT);
        if let Some(i) = self.visit_wait.take() {
            if self.edges.get(i).is_some_and(|e| e.tracking) {
                self.visit(i);
            }
        }
    }

    /// Bring the Dock up on the monitor of trigger `i`.
    fn visit(&mut self, i: usize) {
        if self.ui_hidden {
            return;
        }
        let Some((mon, s)) = self.edges.get(i).map(|e| (e.mon, e.s)) else { return };
        // During a game only on a display the game doesn't cover, and only while the game isn't
        // in front (ADR-025).
        if self.game_mode && !self.guest_display(&mon) {
            return;
        }
        if self.dock_away.map(|a| a.0) != Some(mon) {
            self.close_preview();
            if matches!(self.menu_ctx, Some(MenuCtx::Item(_)) | Some(MenuCtx::DockBg)) {
                self.close_menu(false);
            }
            self.dock_keyboard(false);
            self.dock_away = Some((mon, s));
            // From below that monitor's edge, at its scale.
            self.dock.hide_now();
            self.dock.configure(&self.gfx, mon, s, self.cfg.icon_size, self.cfg.magnification);
            self.render_dock();
        }
        self.revealed = true;
        self.update_dock_visibility();
        if self.game_mode {
            // Game mode hid the Dock's windows: up on this display only.
            self.render_dock();
            unsafe {
                let _ = ShowWindow(self.dock.fg, SW_SHOWNOACTIVATE);
                let _ = ShowWindow(self.dock.bg, SW_SHOWNOACTIVATE);
            }
            self.dock_bg_visible = true;
            self.start_anim();
        }
        self.arm_conceal(900);
    }

    /// The visiting Dock slid away: back to the primary, where it shows as its mode says.
    pub(super) fn dock_home(&mut self) {
        if self.dock_away.take().is_none() {
            return;
        }
        self.kill(TIMER_VISIT);
        self.visit_wait = None;
        self.dock.hide_now();
        if self.game_mode {
            // Home is where the game may be: its windows stay hidden there (ADR-025).
            unsafe {
                let _ = ShowWindow(self.dock.fg, SW_HIDE);
                let _ = ShowWindow(self.dock.bg, SW_HIDE);
            }
            self.dock_bg_visible = false;
        }
        self.dock.configure(&self.gfx, self.mon, self.scale, self.cfg.icon_size, self.cfg.magnification);
        if self.game_mode {
            return;
        }
        self.render_dock();
        self.cover = self.compute_cover();
        self.update_dock_visibility();
    }

    /// Show or hide the trigger strips with the rest of the UI (game mode, `--ui-hide`).
    pub(super) fn show_edges(&self, show: bool) {
        for e in &self.edges {
            unsafe {
                let _ = ShowWindow(e.hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
    }
}

/// A monitor with exactly this rect is still connected.
pub(super) fn monitor_exists(r: RECT) -> bool {
    unsafe {
        let h = MonitorFromRect(&r, MONITOR_DEFAULTTONULL);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        !h.is_invalid() && GetMonitorInfoW(h, &mut mi).as_bool() && mi.rcMonitor == r
    }
}

impl App {
    /// The monitor under a screen point and its scale.
    pub(super) fn space_at(&self, p: (i32, i32)) -> (RECT, f32) {
        unsafe {
            let h = MonitorFromPoint(POINT { x: p.0, y: p.1 }, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(h, &mut mi).as_bool() {
                return (self.mon, self.scale);
            }
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            (mi.rcMonitor, dx as f32 / 96.0)
        }
    }
}
