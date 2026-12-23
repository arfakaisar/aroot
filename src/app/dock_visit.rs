//! The Dock on several displays (ADR-036). `dock_display=follow` (macOS, the default): rest the
//! pointer on a display's bottom edge and the Dock moves there and stays, until it is called to
//! another. Every display has an invisible trigger strip along the middle of its bottom edge for
//! that; the one the Dock is on needs none (the hidden Dock has its own). No polling: a strip is a
//! window that receives the mouse. With a display picked for good there are no strips.
//!
//! While a game keeps the whole of Aroot away (ADR-025) the Dock only visits: up on a free display
//! while called there, then back.

use super::*;
use crate::system::topology;

/// The trigger strip on one monitor.
pub(super) struct Edge {
    pub hwnd: HWND,
    /// The monitor and its scale.
    pub mon: RECT,
    pub s: f32,
    /// The pointer is on the strip and leave tracking is armed.
    pub tracking: bool,
    /// ... with files it drags (`drop.rs`).
    pub drag: bool,
    /// Files can be dragged onto it.
    pub drop: bool,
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

/// Resting on another display's bottom edge moves the Dock there for good: a little longer than
/// it takes to bring a hidden Dock up where it is (`reveal_delay_ms`).
const CALL_MS: u32 = 250;

/// The strip: the last row of pixels in the middle 40 % of the bottom edge (only a pointer pushed
/// against the edge is there; the app above keeps its scroll bar and buttons). Not where another
/// display goes on below: the pointer passes there. None = too little is left.
fn strip(mon: RECT, all: &[RECT]) -> Option<RECT> {
    let w = mon.right - mon.left;
    let sw = (w as f32 * 0.40) as i32;
    let left = mon.left + (w - sw) / 2;
    let mut free = vec![(left, left + sw)];
    for m in all.iter().filter(|m| m.top == mon.bottom) {
        free = free.into_iter().flat_map(|(l, r)| [(l, r.min(m.left)), (l.max(m.right), r)]).filter(|(l, r)| l < r).collect();
    }
    let (l, r) = free.into_iter().max_by_key(|(l, r)| r - l)?;
    ((r - l) * 100 >= w * 15).then_some(RECT { left: l, top: mon.bottom - 1, right: r, bottom: mon.bottom })
}

impl App {
    /// The monitor and scale the Dock is on now: the one it visits, its own (`dock_display`), or
    /// the menu bar's.
    pub(super) fn dock_space(&self) -> (RECT, f32) {
        self.dock_away.or(self.dock_own).unwrap_or_else(|| self.home_space())
    }

    /// The display `dock_display` names or the Dock was last called to, while it is connected.
    fn dock_named(&self) -> Option<RECT> {
        let id = match &self.cfg.dock_display {
            DockDisplay::Follow => self.dock_spot.as_deref()?,
            DockDisplay::Main => return None,
            DockDisplay::Id(id) => id,
        };
        topology::find(id).map(|d| d.rect)
    }

    /// The Dock's own display as the settings and the displays are now. None = with the menu bar:
    /// no display named, it is gone, it has the menu bar, or a game covers it (ADR-026).
    fn wanted_dock_own(&self) -> Option<(RECT, f32)> {
        let named = Some(self.dock_named()?);
        super::decide::dock_display(named, self.home_space().0, &other_monitors(RECT::default()), super::game_mode::stage_game_display)
    }

    /// The Dock's own display came, went, moved or changed its scale since the last layout.
    pub(super) fn dock_outdated(&self) -> bool {
        self.wanted_dock_own() != self.dock_own
    }

    /// Part of `layout` (the menu bar's display is known).
    pub(super) fn sync_dock_own(&mut self) {
        let own = self.wanted_dock_own();
        if own != self.dock_own {
            self.dock_own = own;
            self.dock_full = None;
            self.dock_away = None;
            // It comes up there from below the edge.
            self.dock.hide_now();
        }
    }

    /// `dock_display` picked in System Settings: 0 = the display it is called to, 1 = the main
    /// display, 2.. = the other displays (`topology::others`).
    pub(super) fn pick_dock_display(&mut self, k: u8) {
        let want = match k {
            0 => DockDisplay::Follow,
            1 => DockDisplay::Main,
            k => match topology::others().get(k as usize - 2) {
                Some(d) => DockDisplay::Id(d.key()),
                None => return,
            },
        };
        if want == self.cfg.dock_display {
            return;
        }
        // Free to move from where it is now.
        let at = self.dock_own.map(|o| o.0);
        self.dock_spot = at.and_then(monitor_id).filter(|_| want == DockDisplay::Follow);
        self.cfg.dock_display = want;
        self.cfg.dock_last = self.dock_spot.clone();
        self.save_cfg();
        self.close_preview();
        self.dock_keyboard(false);
        self.layout_all();
        self.show_all(!self.game_mode);
        self.apply_dock_mode();
        self.lens_check(true);
        self.render_all();
        self.refresh_settings(false);
    }

    /// An app is in full screen on the display the Dock lives on.
    pub(super) fn dock_over_app(&self) -> bool {
        if self.dock_own.is_some() {
            self.dock_full.is_some()
        } else {
            self.full_app.is_some()
        }
    }

    /// The Dock's own display is off while unused (`blank.rs`).
    pub(super) fn dock_screen_off(&self) -> bool {
        self.dock_own.is_some_and(|o| self.screens.iter().any(|s| s.mon == o.0 && s.is_off()))
    }

    /// End of a game mode evaluation: an app in full screen on the Dock's own display keeps the
    /// Dock away there, as `full_app` does on the menu bar's (ADR-017).
    pub(super) fn dock_fullscreen(&mut self) {
        if self.game_mode {
            return;
        }
        let was = self.dock.no_pill;
        self.dock_full = self.dock_own.and_then(|(mon, _)| {
            use crate::system::fullscreen::{still_fills, window_fills};
            // Without a menu bar there a maximized frameless window fills the display too: no
            // full screen (the rule for every display but the main one).
            let home = if self.bars.iter().any(|e| e.mon == mon) { mon } else { self.det_mon() };
            let holds = self.dock_full.filter(|&h| {
                let h = HWND(h as *mut _);
                still_fills(h, &home) && super::game_mode::on_monitor(h, &mon)
            });
            let fg = unsafe { GetForegroundWindow() };
            let front = (!fg.is_invalid() && !self.is_own(fg)).then(|| super::game_mode::monitor_rect(super::game_mode::front_monitor(fg))).flatten();
            let here = (front == Some(mon)).then(|| (fg.0 as isize, !sysinfo::is_shell_window(fg) && window_fills(fg, &home)));
            super::bars::full_next(holds, here)
        });
        self.dock.no_pill = self.dock_over_app();
        if self.dock_own.is_none() || was == self.dock.no_pill {
            return;
        }
        self.revealed = false;
        self.kill(TIMER_CONCEAL);
        self.kill(TIMER_REVEAL);
        if self.dock.no_pill {
            self.close_preview();
            self.pour_end();
            self.raise_dock();
        } else {
            self.cover = self.compute_cover();
        }
        self.update_dock_visibility();
        self.render_dock();
        self.start_anim();
    }

    /// Monitors changed: one trigger strip per monitor (shown where the Dock isn't).
    pub(super) fn rebuild_edges(&mut self) {
        for e in self.edges.drain(..) {
            unsafe {
                if e.drop {
                    let _ = windows::Win32::System::Ole::RevokeDragDrop(e.hwnd);
                }
                let _ = DestroyWindow(e.hwnd);
            }
        }
        self.kill(TIMER_VISIT);
        if self.ui_hidden {
            return;
        }
        // It has one display for good.
        if self.cfg.dock_display != DockDisplay::Follow {
            return;
        }
        let at = self.dock_space().0;
        let all = other_monitors(RECT::default());
        let rects: Vec<RECT> = all.iter().map(|m| m.0).collect();
        // Nor over a Windows taskbar one can see (its icons are at that very edge).
        let bars = if self.cfg.hide_taskbar { Vec::new() } else { shell::visible_taskbars() };
        let taken = |m: &RECT| bars.iter().any(|b| b.bottom == m.bottom && b.left < m.right && b.right > m.left);
        // Not on a display a game covers (ADR-026).
        for (mon, s) in all.into_iter().filter(|m| !super::game_mode::stage_game_display(&m.0) && !taken(&m.0)) {
            let Some(r) = strip(mon, &rects) else { continue };
            let Ok(h) = (unsafe { create(WS_EX_LAYERED, None, ROLE_DOCK_EDGE, false) }) else { continue };
            unsafe {
                // Alpha 1/255: receives the mouse, shows nothing.
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 1, LWA_ALPHA);
                let _ = SetWindowPos(h, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE);
                if !self.game_mode && mon != at {
                    let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                }
            }
            self.edges.push(Edge { hwnd: h, mon, s, tracking: false, drag: false, drop: false });
        }
        self.edge_drop_targets();
    }

    /// Mouse on a trigger strip: rest there for the reveal delay and the Dock comes.
    pub(super) fn edge_mouse(&mut self, hwnd: HWND, msg: u32) {
        let Some(i) = self.edges.iter().position(|e| e.hwnd == hwnd) else { return };
        match msg {
            WM_MOUSEMOVE => {
                if !self.edges[i].tracking {
                    self.edges[i].tracking = true;
                    Self::track_leave(hwnd);
                    self.edge_dwell(i);
                }
            }
            WM_MOUSELEAVE => self.edge_left(i),
            // A visit during a game: a click brings it at once.
            WM_LBUTTONDOWN if self.game_mode => {
                self.kill(TIMER_VISIT);
                self.visit_wait = None;
                self.visit(i);
            }
            _ => {}
        }
    }

    /// The pointer came to rest on strip `i`: the Dock comes if it stays.
    fn edge_dwell(&mut self, i: usize) {
        self.visit_wait = Some(i);
        let ms = self.cfg.reveal_delay_ms.max(1);
        if self.game_mode {
            self.one_shot(TIMER_VISIT, ms);
            return;
        }
        self.one_shot(TIMER_VISIT, ms.max(CALL_MS));
        // It probably comes: the icons for that display and the glass's view of it get ready
        // while the pointer rests, and the windows its picture leaves in.
        let (mon, s) = (self.edges[i].mon, self.edges[i].s);
        self.dock.warm((mon.right - mon.left) as f32, s, self.cfg.icon_size, self.cfg.magnification);
        crate::ui::liquid::warm(mon);
        self.make_ghost();
    }

    fn edge_left(&mut self, i: usize) {
        self.edges[i].tracking = false;
        self.edges[i].drag = false;
        if self.visit_wait == Some(i) {
            self.visit_wait = None;
            self.kill(TIMER_VISIT);
        }
    }

    /// Files are dragged over a strip (`on`), or no longer: held there, the Dock comes for them
    /// as it does for the pointer. Never during a game.
    pub(super) fn edge_drag(&mut self, hwnd: HWND, on: bool) {
        let Some(i) = self.edges.iter().position(|e| e.hwnd == hwnd) else { return };
        if !on {
            self.edge_left(i);
        } else if !self.game_mode && !self.ui_hidden && !self.edges[i].drag {
            self.edges[i].drag = true;
            self.edges[i].tracking = true;
            self.edge_dwell(i);
        }
    }

    /// Strips take dragged files (once OLE is up; the first ones are made before that).
    pub(super) fn edge_drop_targets(&mut self) {
        for e in self.edges.iter_mut().filter(|e| !e.drop) {
            let t: windows::Win32::System::Ole::IDropTarget = super::drop::EdgeDrop { hwnd: e.hwnd }.into();
            e.drop = unsafe { windows::Win32::System::Ole::RegisterDragDrop(e.hwnd, &t) }.is_ok();
        }
    }

    pub(super) fn on_visit_timer(&mut self) {
        self.kill(TIMER_VISIT);
        if let Some(i) = self.visit_wait.take() {
            // (A button held down selects text or drags a window past the edge; files are for
            // the Dock.)
            if self.edges.get(i).is_some_and(|e| e.tracking && (self.game_mode || e.drag || !super::bar_reveal::button_held())) {
                self.visit(i);
            }
        }
    }

    /// The windows for the Dock's picture (ADR-039), the first time it may be called away.
    fn make_ghost(&mut self) {
        if self.ghost.is_some() {
            return;
        }
        let ex = if self._backdrop.is_some() { backdrop::EX_STYLE } else { WINDOW_EX_STYLE(0) } | WS_EX_LAYERED | WS_EX_TRANSPARENT;
        // (Click-through overlays, as the genie's.)
        let made = unsafe {
            create(ex, None, ROLE_GENIE, false).and_then(|bg| {
                let _ = SetLayeredWindowAttributes(bg, COLORREF(0), 255, LWA_ALPHA);
                let fg = create(WS_EX_LAYERED | WS_EX_TRANSPARENT, Some(bg), ROLE_GENIE, false)?;
                crate::ui::dock_ghost::DockGhost::new(&self.gfx, self._backdrop.as_ref(), bg, fg, self.pal.dark)
            })
        };
        self.ghost = made.map_err(|e| log(&format!("dock ghost: {e}"))).ok();
    }

    /// Its picture is gone at once.
    pub(super) fn end_ghost(&mut self) {
        if let Some(g) = &mut self.ghost {
            g.hide();
        }
    }

    /// The Dock moves to `mon` and stays there: up there at once, while its picture slides out
    /// where it was. (Without the picture it slides away first where one can see it.)
    fn call_dock(&mut self, mon: RECT) {
        self.close_preview();
        if matches!(self.menu_ctx, Some(MenuCtx::Item(_)) | Some(MenuCtx::DockBg)) {
            self.close_menu(false);
        }
        self.dock_keyboard(false);
        self.kill(TIMER_CONCEAL);
        self.dock_goes = Some(mon);
        // (Its last frame may be older than what closed just now.)
        self.render_dock();
        self.make_ghost();
        let still = crate::ui::appearance::reduce_motion();
        let free = monitor_exists(mon) && !super::game_mode::stage_game_display(&mon);
        if free {
            let pal = self.dock_pal();
            self.dock.flatten(&self.gfx, &pal);
        }
        if free && self.ghost.as_mut().is_some_and(|g| g.start(&self.dock, still)) {
            self.dock.hide_now();
            self.dock_arrive();
            if still {
                self.dock.fade_in();
                self.render_dock();
            }
            return;
        }
        self.dock.leave();
        if self.dock.fully_hidden() {
            self.dock_arrive();
        } else {
            self.start_anim();
        }
    }

    /// Away from the old display: up on the one it was called to (`dock_goes`), at its scale.
    /// Only what depends on the Dock's place is done, no full layout.
    pub(super) fn dock_arrive(&mut self) {
        let Some(mon) = self.dock_goes.take() else { return };
        // (Unplugged meanwhile: it comes back where it was.)
        if monitor_exists(mon) && !super::game_mode::stage_game_display(&mon) {
            self.dock_spot = if mon == self.home_space().0 { None } else { monitor_id(mon) };
            if self.cfg.dock_last != self.dock_spot {
                self.cfg.dock_last = self.dock_spot.clone();
                self.save_cfg();
            }
        }
        self.sync_dock_own();
        self.screens_dock_used();
        self.relayout_dock();
        // Only "always" reserves room, and windows resize for it: once the Dock is up.
        if self.cfg.dock_mode == DockMode::Always {
            self.one_shot(TIMER_DOCK_ROOM, 300);
        }
        self.show_edges(!self.game_mode);
        self.dock_full = self.dock_own.and_then(|o| self.full_on(o.0));
        self.dock_fullscreen();
        if self.dock_over_app() {
            self.raise_dock();
        }
        self.cover = self.compute_cover();
        self.revealed = true;
        self.update_dock_visibility();
        self.lens_check(true);
        self.render_dock();
        if crate::util::debug() {
            let (ready, all) = self.dock.tiles_ready();
            log(&format!("dock: on {:?} now, {ready} of {all} icons ready", self.dock_space().0));
        }
        self.start_anim();
        self.arm_conceal(900);
    }

    /// The app in full screen on `mon`, whichever display is being worked on: the Dock just came
    /// there. Looked up once; from here on `dock_fullscreen` follows it.
    fn full_on(&self, mon: RECT) -> Option<isize> {
        if let Some(e) = self.bars.iter().find(|e| e.mon == mon) {
            return e.full;
        }
        let top = sysinfo::enum_app_windows()
            .into_iter()
            .find(|&h| super::game_mode::on_monitor(h, &mon) && unsafe { !IsIconic(h).as_bool() } && !sysinfo::is_cloaked(h) && !self.is_own(h))?;
        crate::system::fullscreen::window_fills(top, &self.det_mon()).then_some(top.0 as isize)
    }

    /// The pointer called the Dock to the monitor of trigger `i`.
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
        if !self.game_mode {
            // The strip goes away under the pointer: the next time starts afresh, also when
            // Windows never said that the pointer left.
            self.edges[i].tracking = false;
            self.edges[i].drag = false;
            if self.dock_goes != Some(mon) && self.dock_space().0 != mon {
                self.call_dock(mon);
            }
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
        // Game mode hid the Dock's windows: up on this display only.
        self.render_dock();
        unsafe {
            let _ = ShowWindow(self.dock.fg, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(self.dock.bg, SW_SHOWNOACTIVATE);
        }
        self.dock_bg_visible = true;
        self.start_anim();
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
        self.relayout_dock();
        if self.game_mode {
            return;
        }
        self.render_dock();
        self.cover = self.compute_cover();
        self.update_dock_visibility();
    }

    /// Show or hide the trigger strips with the rest of the UI (game mode, `--ui-hide`); never the
    /// one under the Dock.
    pub(super) fn show_edges(&self, show: bool) {
        let at = self.dock_space().0;
        for e in &self.edges {
            unsafe {
                let _ = ShowWindow(e.hwnd, if show && e.mon != at { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
    }
}

/// What a setting keeps to find the monitor with exactly this rect again.
fn monitor_id(r: RECT) -> Option<String> {
    topology::at(r).map(|d| d.key())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_only_where_the_pointer_stops() {
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        let top = r(0, 0, 1920, 1080);
        // Side by side: the middle 40 % of the last row.
        assert_eq!(strip(top, &[top, r(1920, -297, 4480, 1303)]), Some(r(576, 1079, 1344, 1080)));
        // A display right below: the pointer goes on there.
        assert_eq!(strip(top, &[top, r(0, 1080, 1920, 2160)]), None);
        // One below the left part only: what is left of the strip, if that is enough.
        assert_eq!(strip(top, &[top, r(-1000, 1080, 900, 2000)]), Some(r(900, 1079, 1344, 1080)));
        assert_eq!(strip(top, &[top, r(-1000, 1080, 1200, 2000)]), None);
    }
}
