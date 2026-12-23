//! Mission Control and App Exposé (ui/mission) wired to the app: the displays they open on, the
//! Dock's windows they show (listed games left out by name: no process is opened), going to another
//! desktop, and bringing the picked window to the front. Never in game mode, nor while a game runs
//! on another display (no thumbnails of it, ADR-026).

use super::*;

use crate::ui::mission::{self, AppSet, Space, Wins};

impl App {
    /// `mission_hotkey`, Window > Mission Control, `aroot --mission`: every display at once.
    pub(super) fn open_mission(&mut self) {
        self.open_overview(None);
    }

    /// App Exposé for Dock item `i` (its menu's Show All Windows).
    pub(super) fn open_expose(&mut self, i: usize) {
        if self.dock.items.get(i).is_some_and(|it| !it.windows.is_empty()) {
            self.open_overview(Some(i));
        }
    }

    fn open_overview(&mut self, app: Option<usize>) {
        if self.game_mode || self.staged() || mission::is_open() {
            return;
        }
        let (wins, games) = self.mission_windows(app);
        if app.is_some() && wins.here.is_empty() {
            return;
        }
        self.close_menu(false);
        self.close_panel(false);
        self.fold_tray(true);
        self.close_preview();
        // (Nothing pours under the overlay.)
        self.pour_end();
        self.hide_tip();
        // The bar over a fullscreen app would stay under the overlay.
        self.over_end();
        crate::ui::spotlight::hide_now();
        crate::ui::traffic_plate::suspend_all();
        let mut on = self.mission_displays(&games);
        // The Dock stays above the overlay on its display, up even when it hides itself.
        let home = self.dock_space().0;
        let with_dock = on.iter().any(|s| s.mon == home);
        if with_dock && self.dock.wants_hidden() && !self.revealed {
            self.revealed = true;
            self.update_dock_visibility();
        }
        let rest = self.dock.rest_bounds();
        for s in on.iter_mut().filter(|s| s.mon == home) {
            s.dock = Some(rest);
        }
        if mission::open(&self.gfx, &self.pal, self._backdrop.as_ref(), &on, wins, self.last_fg, self.dock.fg) {
            if with_dock {
                self.raise_dock();
            }
            self.start_anim();
        } else {
            self.arm_conceal(400);
        }
    }

    /// The display in use first, then every other one that is on: all without a game on them. (A
    /// game in a window on the only display there is: it opens there, without that window.)
    fn mission_displays(&self, games: &[RECT]) -> Vec<Space> {
        let (mon, s) = self.spotlight_space();
        let off = |m: &RECT| self.screens.iter().any(|s| s.mon == *m && s.is_off());
        let mut on: Vec<(RECT, f32)> = super::dock_visit::other_monitors(mon).into_iter().filter(|(m, _)| !off(m) && !games.contains(m) && !super::game_mode::stage_game_display(m)).collect();
        if on.is_empty() || !games.contains(&mon) {
            on.insert(0, (mon, s));
        }
        on.into_iter().map(|(mon, s)| Space { mon, s, dock: None }).collect()
    }

    /// The Dock's windows for the overview (all, or those of item `app`) and those it only outlines
    /// on other desktops' tiles, games left out; and the displays a game's window is on.
    fn mission_windows(&mut self, app: Option<usize>) -> (Wins, Vec<RECT>) {
        // (With one desktop, what the shell hides is only suspended apps.)
        let elsewhere = if app.is_none() && crate::system::spaces::read().list.len() > 1 { crate::system::spaces::hidden_windows() } else { Vec::new() };
        let cfg = &self.cfg;
        let procs = &mut self.procs;
        procs.begin_pass();
        let mut game = |h: HWND| cfg.is_unreadable() || sysinfo::is_game_window(h) || procs.name(sysinfo::window_pid(h)).is_some_and(|n| cfg.protect(&n.to_lowercase()));
        let mut here = Vec::new();
        let mut games: Vec<RECT> = Vec::new();
        for (i, it) in self.dock.items.iter().enumerate() {
            for &h in &it.windows {
                if game(h) {
                    // (Only which monitor it is on.)
                    let shown = unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() } && !sysinfo::is_cloaked(h);
                    games.extend(shown.then(|| crate::system::fullscreen::geometry(h)).flatten().map(|g| g.monitor));
                } else if app.is_none_or(|a| a == i) {
                    here.push(mission::win(h, &it.name));
                }
            }
        }
        let elsewhere = elsewhere.into_iter().filter(|&h| !game(h)).map(|h| h.0 as isize).collect();
        let app = app.and_then(|i| self.dock.items.get(i)).map(|it| AppSet { name: it.name.clone(), icon: it.icon_src.clone() });
        (Wins { here, elsewhere, app }, games)
    }

    /// WM_APP_MISSION from the overlay or `aroot --mission`.
    pub(super) fn mission_asks(&mut self, what: usize, h: HWND) {
        match what {
            // Ctrl+↓: the app of the window chosen, else the one that was in front.
            mission::ASK_EXPOSE if mission::is_open() => {
                let item = |a: &App, h: HWND| a.dock.find_by_hwnd(h).or_else(|| a.dock.find_by_hwnd(unsafe { GetAncestor(h, GA_ROOTOWNER) }));
                let Some(i) = item(self, if h.is_invalid() { self.last_fg } else { h }) else { return };
                let (wins, _) = self.mission_windows(Some(i));
                if !wins.here.is_empty() && mission::show(wins) {
                    self.start_anim();
                }
            }
            mission::ASK_ALL => self.mission_all(),
            mission::ASK_WINDOWS => self.sync_mission(),
            mission::ASK_EXPOSE => {}
            _ => self.toggle_mission(),
        }
    }

    /// From App Exposé to Mission Control.
    fn mission_all(&mut self) {
        if mission::is_expose() {
            let (wins, _) = self.mission_windows(None);
            if mission::show(wins) {
                self.start_anim();
            }
        }
    }

    /// The window list was read again: what opened or closed while Mission Control is up.
    pub(super) fn sync_mission(&mut self) {
        if !mission::is_open() || mission::is_closing() {
            return;
        }
        let app = if mission::is_expose() {
            // (The app's last window is gone: nothing is left to show.)
            let Some(i) = mission::windows().into_iter().find_map(|h| self.dock.find_by_hwnd(h)) else {
                mission::close();
                return;
            };
            Some(i)
        } else {
            None
        };
        let (wins, _) = self.mission_windows(app);
        if mission::update(wins) {
            self.start_anim();
        }
    }

    /// Mission Control on its way to another desktop (ADR-035).
    pub(super) fn mission_spaces(&mut self, need: usize) {
        match need {
            mission::NEED_KEYS => {
                // The last look may be older than the desktop that just came up.
                self.evaluate_game_mode();
                let game = self.game_runs();
                mission::press(game);
            }
            mission::NEED_WINDOWS => {
                // The Dock's list is still the other desktop's.
                self.scan_windows();
                let (wins, _) = self.mission_windows(None);
                if mission::arrived(wins) {
                    // (On a display without the overlay it is on top anyway.)
                    self.raise_dock();
                    self.start_anim();
                }
            }
            // It closed under way: a Dock it brought up may slide away again.
            _ => self.arm_conceal(400),
        }
    }

    /// A listed game runs anywhere, in front or not (or that can't be ruled out): no keys are
    /// sent then. Names from a fresh snapshot, no handles.
    fn game_runs(&mut self) -> bool {
        if self.game_mode || self.staged() || self.cfg.is_unreadable() || sysinfo::is_game_window(unsafe { GetForegroundWindow() }) {
            return true;
        }
        let mut found = false;
        let cfg = &self.cfg;
        let read = sysinfo::each_process(|_, _, exe| found = found || cfg.is_game(&exe.to_lowercase()));
        found || !read
    }

    /// The shortcut: open or close. In App Exposé it leads to Mission Control, as on macOS. While
    /// it goes away it turns back.
    pub(super) fn toggle_mission(&mut self) {
        if mission::is_expose() {
            self.mission_all();
        } else if mission::is_closing() {
            if !self.game_mode && !self.staged() && mission::reopen(self.last_fg) {
                self.raise_dock();
                self.start_anim();
            }
        } else if mission::is_open() {
            mission::close();
            self.start_anim();
        } else {
            self.open_mission();
        }
    }

    /// Mission Control goes at once (a lock, a game, new glass). No frame says it is closed then:
    /// a Dock it brought up may slide away again.
    pub(super) fn mission_gone(&mut self) {
        let open = mission::is_open();
        mission::hide_now();
        if open {
            self.arm_conceal(400);
            self.one_shot(TIMER_PLATES, 150);
        }
    }

    /// Mission Control's frame: the window it picked comes to the front (the dock's way: a
    /// minimized one through the genie). Once it is gone a Dock it brought up may slide away
    /// again, and the traffic lights come back (nothing else asks for them).
    pub(super) fn mission_frame(&mut self) -> bool {
        let t = mission::frame();
        if let Some(h) = t.activate {
            self.bring_forward(h);
        }
        if t.closed {
            self.arm_conceal(400);
            self.traffic_update(false);
        }
        t.more
    }
}
