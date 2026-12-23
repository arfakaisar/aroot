//! Game mode: when a game is in front, and what entering / leaving it does (nothing runs
//! meanwhile; work that came in is replayed once from `Pending`).

use super::decide::{self, Kind, Seen, State, Step, Win};
use super::*;
use crate::system::fullscreen;

/// A window that covers its whole monitor (a borderless or exclusive game, a fullscreen video).
/// `home` = the dock's monitor. Maximized windows don't count when they have a caption, nor on
/// another monitor: Aroot reserves no space there, so its work area is the whole monitor and a
/// maximized frameless app (Electron) fills it exactly. The rule itself (1 px of slack for
/// windows that aren't maximized, the DWM frame when the rect falls short) is
/// `system::fullscreen::fills`, shared with the own detection below.
pub(super) fn covers_monitor(h: HWND, home: &RECT) -> bool {
    crate::system::fullscreen::window_fills(h, home)
}

thread_local! {
    /// Own fullscreen detection (both shell modes, `system/fullscreen.rs`): what it saw last.
    static SEEN: std::cell::Cell<Seen> = const { std::cell::Cell::new(Seen { last: (0, false), tracked: 0, hint: 0, since: None }) };
}

/// A game on another display (ADR-025): game mode is on, but the game is not in front and the
/// window in front is on a display no game covers (or is one of ours). Only Spotlight and the
/// visiting Dock may come up then, and only on a display no game covers; the rest of game mode
/// is unchanged. `games` = the monitors games cover (rcMonitor), from the last evaluation.
#[derive(Default)]
struct Guest {
    on: bool,
    games: Vec<RECT>,
    /// The display Spotlight was opened on in this state.
    spot: Option<RECT>,
}

thread_local! {
    static GUEST: std::cell::RefCell<Guest> = std::cell::RefCell::new(Guest::default());
}

/// A game filling one display while another is free (ADR-026): game mode stays off, and the
/// menu bar and the Dock live on the free display (`home`) for as long as the game runs.
/// Nothing of ours is on a display a game covers; no Liquid Glass capture, no genie (no GPU),
/// no window previews or Mission Control (no thumbnails of the game), no location hook, window
/// style or menu reading on the game; our shortcuts only while the game isn't in front.
#[derive(Clone, Default, PartialEq)]
struct Stage {
    /// The free display the bar and the Dock moved to (rcMonitor, scale). None = not staged.
    home: Option<(RECT, f32)>,
    /// The monitors games cover.
    games: Vec<RECT>,
    /// The game is the window in front.
    front: bool,
    /// The game's process id (its window's; the process is never opened) and exe name (from
    /// the snapshot), for the stats panel.
    pid: u32,
    name: String,
    /// The stats panel was closed for this game.
    stats_closed: bool,
}

thread_local! {
    static STAGE: std::cell::RefCell<Stage> = std::cell::RefCell::new(Stage::default());
}

/// Where the menu bar and the Dock live while a game fills another display (ADR-026).
pub(super) fn stage_home() -> Option<(RECT, f32)> {
    STAGE.with(|s| s.borrow().home)
}

/// A game beside the bar and the Dock is in front: it keeps every key.
pub(super) fn stage_front() -> bool {
    STAGE.with(|s| {
        let s = s.borrow();
        s.home.is_some() && s.front
    })
}

/// `r` touches a display a game covers while the bar and Dock live elsewhere.
pub(super) fn stage_touches_game(r: &RECT) -> bool {
    STAGE.with(|s| {
        let s = s.borrow();
        s.home.is_some() && s.games.iter().any(|g| r.left < g.right && r.right > g.left && r.top < g.bottom && r.bottom > g.top)
    })
}

/// `mon` (rcMonitor) is covered by the game while the bar and Dock live elsewhere.
pub(super) fn stage_game_display(mon: &RECT) -> bool {
    STAGE.with(|s| {
        let s = s.borrow();
        s.home.is_some() && s.games.contains(mon)
    })
}

/// Window › Game Stats.
pub(super) const CMD_GAME_STATS: u32 = 248;

/// The monitor of the window in front. The desktop spans every display: the one clicked is
/// the pointer's.
pub(super) fn front_monitor(f: HWND) -> HMONITOR {
    if sysinfo::is_desktop_class(&sysinfo::class_name(f)) {
        let mut p = POINT::default();
        if unsafe { GetCursorPos(&mut p) }.is_ok() {
            return unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) };
        }
    }
    crate::system::fullscreen::monitor_of(f)
}

pub(super) fn monitor_rect(m: HMONITOR) -> Option<RECT> {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(m, &mut mi) }.as_bool().then_some(mi.rcMonitor)
}

/// The window's monitor is the dock's (`home`).
pub(super) fn on_monitor(h: HWND, home: &RECT) -> bool {
    unsafe {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() && mi.rcMonitor == *home
    }
}

/// Windows as they are now, for the decisions (`decide.rs`). Rectangles, classes and program names
/// from the process snapshot only: no process is opened.
struct Live<'a> {
    app: &'a mut App,
    /// The monitor "maximized" is measured against (`App::det_mon`).
    det: RECT,
}

impl Live<'_> {
    /// `h` as it is now. Its place is read only for a window on screen.
    fn read(&self, h: HWND, kind: Kind) -> Win {
        let cloaked = sysinfo::is_cloaked(h);
        let shown = !cloaked && unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() };
        let g = if shown { fullscreen::geometry(h) } else { None }.unwrap_or_default();
        Win { id: h.0 as isize, pid: sysinfo::window_pid(h), kind, listed: false, mon: g.monitor, fills: fullscreen::fills(&g, &self.det), zoomed: g.zoomed, shown, cloaked }
    }
}

impl decide::World for Live<'_> {
    fn front(&mut self) -> Option<Win> {
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_invalid() {
            return None;
        }
        let a = &mut *self.app;
        let class = sysinfo::class_name(fg);
        let kind = if a.is_own(fg) {
            Kind::Own
        } else if sysinfo::is_shell_class(&class) {
            Kind::Shell
        } else if decide::is_lock(&class, || a.procs.name(sysinfo::window_pid(fg))) {
            Kind::Lock
        } else if decide::is_cover(&class, || a.procs.name(sysinfo::window_pid(fg))) {
            Kind::Cover
        } else if decide::app_class(&class) || decide::is_app(&class, || a.procs.name(sysinfo::window_pid(fg))) {
            Kind::App
        } else {
            Kind::Other
        };
        if matches!(kind, Kind::Own | Kind::Shell | Kind::Lock) {
            // (Only where it is matters.)
            let mon = monitor_rect(front_monitor(fg)).unwrap_or_default();
            return Some(Win { id: fg.0 as isize, pid: 0, kind, listed: false, mon, fills: false, zoomed: false, shown: true, cloaked: false });
        }
        // A window's process can't change while the window exists: look its name up once per
        // foreground window (this runs on each focus change and twice after).
        let listed = match a.game_listed {
            Some((h, l)) if h == fg.0 as isize && unsafe { IsWindow(Some(fg)).as_bool() } => l,
            _ => {
                // New foreground: its pid may have been reused since the last snapshot.
                a.procs.begin_pass();
                let l = a.procs.name(sysinfo::window_pid(fg)).is_some_and(|n| a.cfg.is_game(&n.to_lowercase()));
                a.game_listed = Some((fg.0 as isize, l));
                l
            }
        };
        // (In front it is judged by its place alone, also while it is still being shown.)
        let g = fullscreen::geometry(fg).unwrap_or_default();
        let fills = fullscreen::fills(&g, &self.det);
        Some(Win { id: fg.0 as isize, pid: sysinfo::window_pid(fg), kind, listed, mon: g.monitor, fills, zoomed: g.zoomed, shown: true, cloaked: false })
    }

    fn window(&mut self, id: isize) -> Option<Win> {
        let h = HWND(id as *mut _);
        if !unsafe { IsWindow(Some(h)).as_bool() } {
            return None;
        }
        let kind = if self.app.is_own(h) { Kind::Own } else { Kind::Other };
        Some(self.read(h, kind))
    }

    /// (Click-through overlays, performance counters and screen dimmers, don't count either.)
    fn covering(&mut self, all: bool) -> Vec<Win> {
        struct Ctx<'a> {
            app: &'a App,
            det: RECT,
            all: bool,
            /// (With the class of one that its program may rule out.)
            found: Vec<(Win, Option<String>)>,
        }
        unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
            let c = &mut *(lp.0 as *mut Ctx);
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                return TRUE;
            }
            let mut r = RECT::default();
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetWindowRect(h, &mut r).is_err() || !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
                return TRUE;
            }
            // (The rectangle first: it rules out nearly every window without another call.)
            if !fullscreen::covers(&r, &mi.rcMonitor, fullscreen::SLACK) {
                return TRUE;
            }
            let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
            let class = sysinfo::class_name(h);
            if ex.contains(WS_EX_TRANSPARENT) || c.app.is_own(h) || sysinfo::is_shell_class(&class) || sysinfo::is_cloaked(h) {
                return TRUE;
            }
            let kind = if decide::app_class(&class) { Kind::App } else { Kind::Other };
            // The lock screen, a snip, Discord? Its name is asked below.
            let ask = class == decide::LOCK_CLASS || decide::program_decides(&class);
            let fills = covers_monitor(h, &c.det);
            c.found.push((
                Win { id: h.0 as isize, pid: sysinfo::window_pid(h), kind, listed: false, mon: mi.rcMonitor, fills, zoomed: IsZoomed(h).as_bool(), shown: true, cloaked: false },
                ask.then_some(class),
            ));
            // A sure game, whatever else fills a monitor: enough.
            (c.all || !(fills && kind == Kind::Other) || ask).into()
        }
        let mut c = Ctx { app: self.app, det: self.det, all, found: Vec::new() };
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(&mut c as *mut _ as isize));
        }
        let found = c.found;
        // Names only where they matter: a fullscreen app (ADR-017) is no game unless listed, and
        // neither is a window that only reaches every edge (maximized where Aroot reserves no
        // space); the lock screen is none at all, and Windows' own covers only when listed.
        let unsure = |w: &Win, ask: &Option<String>| ask.is_some() || !w.fills || w.kind == Kind::App;
        if found.iter().any(|(w, ask)| unsure(w, ask)) {
            self.app.procs.begin_pass();
        }
        let mut out = Vec::new();
        for (mut w, ask) in found {
            if unsure(&w, &ask) {
                let name = self.app.procs.name(w.pid);
                if ask.as_deref().is_some_and(|c| decide::is_lock(c, || name.clone())) {
                    continue;
                }
                w.listed = name.as_ref().is_some_and(|n| self.app.cfg.is_game(&n.to_lowercase()));
                if ask.as_deref().is_some_and(|c| decide::is_app(c, || name.clone())) {
                    w.kind = Kind::App;
                }
                if !w.listed && ask.is_some_and(|c| decide::is_cover(&c, || name)) {
                    continue;
                }
            }
            out.push(w);
        }
        out
    }

    fn displays(&mut self) -> Vec<(RECT, f32)> {
        super::dock_visit::other_monitors(RECT::default())
    }

    fn primary(&mut self) -> RECT {
        super::primary_monitor().0
    }

    fn exclusive(&mut self) -> bool {
        unsafe { SHQueryUserNotificationState() }.is_ok_and(|q| q == QUNS_RUNNING_D3D_FULL_SCREEN || q == QUNS_PRESENTATION_MODE)
    }

    fn tray_menu_over(&mut self, front: &Win) -> Option<isize> {
        let mon = self.app.mon;
        self.app.over_holds(&mon, HWND(front.id as *mut _))
    }
}

impl App {
    /// The bar and the Dock live on a free display while a game runs on another (ADR-026).
    pub(super) fn staged(&self) -> bool {
        stage_home().is_some()
    }

    /// The monitor fullscreen detection measures against: the primary's, also while the bar
    /// lives elsewhere (a maximized frameless window there must not start to count as a game
    /// because the AppBar moved away; it would move the bar back and forth).
    pub(super) fn det_mon(&self) -> RECT {
        if self.staged() {
            super::primary_monitor().0
        } else {
            self.mon
        }
    }

    /// Enter the staged state or follow it (`home`, `games`, `pids`; `front` = the game is the
    /// window in front). From game mode everything shows again, on `home`.
    fn set_stage(&mut self, home: (RECT, f32), games: Vec<RECT>, pids: Vec<u32>, front: bool) {
        let old = STAGE.with(|s| s.borrow().clone());
        let pid = pids.first().copied().unwrap_or(0);
        let name = if pid == old.pid && !old.name.is_empty() {
            old.name.clone()
        } else {
            self.procs.begin_pass();
            self.procs.name(pid).unwrap_or_default()
        };
        let new = Stage { home: Some(home), games, front, pid, name, stats_closed: old.stats_closed };
        // (Also when nothing else changed: another game may have come up behind this one.)
        sysinfo::set_game_pids(pids);
        if new == old {
            return;
        }
        STAGE.with(|s| *s.borrow_mut() = new.clone());
        let entering = old.home.is_none();
        if entering {
            log(&format!("game on another display: menu bar and Dock on {:?}", home.0));
            // No GPU of ours while the game runs: no Liquid Glass capture (the hosts fall back to
            // the DWM glass), no genie, no window thumbnails; the desktop widgets rest.
            self.genie.abort();
            self.genie.clear_cache();
            self.genie.release_gpu();
            crate::ui::liquid::shutdown();
            self.close_preview();
            self.pour_end();
            self.preview_wait = None;
            self.mission_gone();
            crate::ui::desk::show(false);
            self.desk_dialog();
            self.forget_fills();
            self.each_bar(|b| {
                b.set_fill(None, true);
            });
        }
        if self.game_mode {
            // Everything comes back (on `home`: the layout runs with the pending display work).
            self.pend.display = true;
            self.set_game_mode(false);
        } else if old.home != new.home || self.bars_outdated() || self.dock_outdated() {
            // (Lays out on `home`; the glass hosts fall back to DWM's in there. Also when a game
            // came to or left a display with a menu bar of its own: no bar of ours beside it.)
            self.on_display_change();
        }
        // Our shortcuts never take a key from the game: only while something else is in front.
        if entering || old.front != new.front {
            self.register_hotkeys(!front);
            if !front {
                // A welcome window that waited for the game.
                self.welcome_game(false);
            }
        }
        if front && (self.menu.is_open() || self.panel.open) {
            self.close_menu(false);
            self.close_panel(false);
        }
        self.retarget_location_hook();
        self.perf_sync();
        // Traffic lights: none for the game's windows or on its display.
        self.traffic_update(false);
    }

    /// The game is gone (`into_game` = it now fills every display or went exclusive: full game
    /// mode, which already hid everything; the bar and Dock go home when it ends).
    fn end_stage(&mut self, into_game: bool) {
        if !self.staged() {
            return;
        }
        STAGE.with(|s| *s.borrow_mut() = Stage::default());
        sysinfo::set_game_pids(Vec::new());
        self.desk_dialog();
        self.perf_sync();
        if into_game {
            log("game on another display: now on every display (or exclusive), everything hidden");
            self.pend.display = true;
            return;
        }
        log("game on another display: over, menu bar and Dock back");
        crate::system::health::check("game over");
        // (Not baked for the layout below when Liquid Glass comes back right after it.)
        let lens = self.lens_wanted();
        self.dock.lens.set_enabled(lens);
        // (Liquid Glass and the glass hosts come back in there.)
        self.on_display_change();
        if std::mem::take(&mut self.pend.liquid) {
            self.start_liquid();
            self.recover_glass();
        }
        crate::ui::desk::show(!self.ui_hidden);
        self.screens_reset_use();
        self.register_hotkeys(true);
        self.retarget_location_hook();
        self.bar_fill(true);
        self.update_dock_visibility();
        self.render_all();
        self.start_anim();
        self.traffic_update(false);
        self.welcome_game(false);
    }

    /// The stats panel as the state is now: on the stage display while a game runs there,
    /// unless turned off or closed for this game. Its 1 s reader lives only while it shows.
    pub(super) fn perf_sync(&mut self) {
        // (The live capsule listens to nothing beside a game either.)
        self.status_link();
        let st = STAGE.with(|s| s.borrow().clone());
        let want = st.home.filter(|_| self.cfg.game_stats && !st.stats_closed && !self.ui_hidden && !self.game_mode && !super::session::away());
        let Some((mon, s)) = want else {
            crate::ui::perf::hide();
            return;
        };
        let top = self.bar.as_ref().filter(|_| self.full_app.is_none()).map(|b| b.y + b.h).unwrap_or(mon.top);
        let spec = crate::ui::perf::Spec { mon, s, top, pid: st.pid, game: pretty_game_name(&st.name), at: self.cfg.game_stats_at };
        crate::ui::perf::show(spec, &self.pal, self._backdrop.as_ref());
    }

    /// The stats panel shows / could show (Window › Game Stats is offered).
    pub(super) fn game_stats_item(&self) -> Option<MenuItem> {
        let st = STAGE.with(|s| s.borrow().clone());
        st.home?;
        let shown = self.cfg.game_stats && !st.stats_closed;
        Some(MenuItem::new(if shown { "Hide Game Stats" } else { "Show Game Stats" }, CMD_GAME_STATS))
    }

    /// Window › Game Stats, or the panel's close button (`close`): hidden for this game, or
    /// shown again (and turned on).
    pub(super) fn toggle_game_stats(&mut self, close: bool) {
        let shown = crate::ui::perf::is_shown();
        STAGE.with(|s| s.borrow_mut().stats_closed = close || shown);
        if !close && !shown && !self.cfg.game_stats {
            self.cfg.game_stats = true;
            self.save_cfg();
        }
        self.perf_sync();
    }

    /// The panel's buttons and the permission helper (`ui::perf::WM_APP_PERF`).
    pub(super) fn on_perf_message(&mut self, what: usize) {
        match what {
            crate::ui::perf::PERF_CLOSE => self.toggle_game_stats(true),
            crate::ui::perf::PERF_MOVED => {
                if let Some(at) = crate::ui::perf::position() {
                    self.cfg.game_stats_at = Some(at);
                    self.save_cfg();
                }
            }
            crate::ui::perf::PERF_ENABLE => {
                if let Some(sid) = crate::system::perf::etw::user_sid() {
                    crate::system::admin::start(crate::system::admin::Op::PerfUsers(sid), ctrl_hwnd(), crate::ui::perf::WM_APP_PERF);
                }
            }
            crate::ui::perf::PERF_ADMIN_DONE => {
                // The helper is done: the panel's reader looks at the permission again itself.
                for (k, d) in crate::system::admin::take_done() {
                    log(&format!("game stats: permission helper {k:?}: {d:?}"));
                }
            }
            _ => {}
        }
    }

    /// Game mode, but the game is not in front and a display is free of it (ADR-025).
    pub(super) fn game_guest(&self) -> bool {
        self.game_mode && GUEST.with(|g| g.borrow().on)
    }

    /// `mon` (rcMonitor) is free of games while the game is not in front: Spotlight and the
    /// visiting Dock may come up there (ADR-025).
    pub(super) fn guest_display(&self, mon: &RECT) -> bool {
        self.game_guest() && GUEST.with(|g| !g.borrow().games.contains(mon))
    }

    /// The Dock visits a free display while a game runs on another (ADR-025): it draws and
    /// animates (game mode stops both otherwise).
    pub(super) fn guest_dock(&self) -> bool {
        self.game_guest() && self.dock_away.is_some_and(|(m, _)| self.guest_display(&m))
    }

    /// Enter or leave the guest state (ADR-025), in game mode. On: the Spotlight shortcut and
    /// the Dock's trigger strips on free displays (the game isn't in front, so it gets no key
    /// or click of them). Off (the game is back in front, or a game covers that display now):
    /// Spotlight and a visiting Dock go at once, and the shortcut and strips with them.
    fn set_guest(&mut self, room: Option<Vec<RECT>>) {
        let on = room.is_some();
        let was = GUEST.with(|g| {
            let mut g = g.borrow_mut();
            let was = g.on;
            g.on = on;
            g.games = room.unwrap_or_default();
            if !on {
                g.spot = None;
            }
            was
        });
        // Strips: only on the free displays (they may have changed while on).
        let games = GUEST.with(|g| g.borrow().games.clone());
        for e in &self.edges {
            let show = on && !self.ui_hidden && !games.contains(&e.mon);
            unsafe {
                let _ = ShowWindow(e.hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
        if on {
            // A visiting Dock or Spotlight on a display a game covers now: away.
            if self.dock_away.is_some() && !self.guest_dock() {
                self.end_guest_dock();
            }
            if GUEST.with(|g| g.borrow().spot).is_some_and(|m| games.contains(&m)) {
                crate::ui::spotlight::hide_now();
            }
            if !was {
                crate::ui::spotlight::register_hotkey(self.dock.fg, true, &self.cfg.spotlight_hotkey);
            }
        } else if was {
            crate::ui::spotlight::register_hotkey(self.dock.fg, false, &self.cfg.spotlight_hotkey);
            crate::ui::spotlight::hide_now();
            self.end_guest_dock();
        }
    }

    /// Spotlight opened on `mon` in the guest state (closed if a game comes to cover it).
    pub(super) fn guest_spotlight_on(&self, mon: RECT) {
        GUEST.with(|g| g.borrow_mut().spot = Some(mon));
    }

    /// Leaving game mode: the guest state ends quietly (everything shows again anyway).
    fn clear_guest() {
        GUEST.with(|g| *g.borrow_mut() = Guest::default());
    }

    /// The Dock visiting a free display during a game goes home at once, hidden.
    fn end_guest_dock(&mut self) {
        self.kill(TIMER_VISIT);
        self.kill(TIMER_CONCEAL);
        self.kill(TIMER_PREVIEW);
        self.preview_wait = None;
        self.close_preview();
        self.revealed = false;
        self.dock.on_leave();
        self.dock_home();
        ANIM.with(|a| a.set(false));
    }

    /// The fullscreen app is on the display of the window in front (it is that window, or one
    /// over it): its moves may end full screen. Two monitor lookups.
    pub(super) fn full_app_on_front_display(&self) -> bool {
        self.full_app.is_some_and(|a| {
            let fg = unsafe { GetForegroundWindow() };
            !fg.is_invalid() && crate::system::fullscreen::monitor_of(fg) == crate::system::fullscreen::monitor_of(HWND(a as *mut _))
        })
    }

    /// The genie is over (however it ended): re-check game mode for a fullscreen report it
    /// deferred, a little later, so a report caused by the overlay itself has been withdrawn.
    pub(super) fn recheck_deferred_fullscreen(&mut self) {
        if self.genie.take_deferred_fullscreen() {
            self.one_shot(TIMER_GAME1, 300);
        }
    }

    /// Look at what is in front and do what follows (`decide::step`): game mode, the menu bar and
    /// the Dock beside a game, full screen. Nothing is judged while the session is locked
    /// (`session.rs`): the lock screen fills a display too, but says nothing about what is behind it.
    pub(super) fn evaluate_game_mode(&mut self) {
        if self.session_frozen() {
            return;
        }
        let mut seen = SEEN.with(|o| o.get());
        // The shell hook's fullscreen notice, for a window that still exists.
        if seen.hint != 0 && unsafe { !IsWindow(Some(HWND(seen.hint as *mut _))).as_bool() } {
            seen.hint = 0;
        }
        let st = State {
            away: false,
            report: self.abn_fullscreen || seen.hint != 0,
            main: self.mon,
            det: self.det_mon(),
            full_app: self.full_app,
            staged: stage_home().map(|h| h.0),
            game_mode: self.game_mode,
            guest: self.game_guest(),
            beside: self.cfg.game_other_display && !self.ui_hidden,
        };
        let (step, look) = decide::step(&mut Live { det: st.det, app: self }, &mut seen, &st, Instant::now());
        // (Also read by the hook callback.)
        fullscreen::WATCHED.store(seen.tracked, Ordering::Relaxed);
        SEEN.with(|o| o.set(seen));
        if crate::util::debug() {
            let fg = unsafe { GetForegroundWindow() };
            log(&format!(
                "game-eval fg={:?} class={} abn={} hint={:#x} tracked={:#x} covers={} full_app={} -> {step:?} by {:?}",
                fg.0,
                sysinfo::class_name(fg),
                self.abn_fullscreen,
                seen.hint,
                seen.tracked,
                look.fills,
                look.full.is_some(),
                look.by
            ));
        }
        // Once per game: what was taken for one, and why.
        if !self.game_mode && !self.staged() && matches!(step, Step::Stage { .. } | Step::Hide { .. }) {
            self.log_game(&look);
        }
        match step {
            Step::Keep => return,
            Step::Wait(left) => {
                // Everything stays hidden; looked at again in a moment.
                self.set_guest(None);
                self.one_shot(TIMER_GAME1, left.as_millis() as u32 + 20);
            }
            Step::Stage { home, games, pids, front } => {
                if !self.game_mode && !self.staged() {
                    // The bar was away for an app in full screen: nothing later would bring it back.
                    self.set_full_app(None);
                }
                self.full_app = None;
                self.dock.no_pill = false;
                self.set_stage(home, games, pids, front);
            }
            Step::Hide { guest } => {
                // Quietly: game mode hides everything anyway.
                self.full_app = None;
                self.dock.no_pill = false;
                self.set_game_mode(true);
                self.end_stage(true);
                self.set_guest(guest);
            }
            Step::Show { full } => {
                if self.staged() {
                    self.end_stage(false);
                    self.set_full_app(full);
                } else if self.game_mode {
                    // Leaving game mode shows what `full_app` allows (show_all, dock visibility).
                    self.full_app = full;
                    self.dock.no_pill = self.dock_over_app();
                    self.set_game_mode(false);
                    if full.is_some() {
                        self.raise_dock();
                    }
                } else {
                    self.set_full_app(full);
                }
            }
        }
        self.bars_fullscreen();
        self.dock_fullscreen();
        self.sync_strips();
        self.play_on(&look, seen.last.0);
    }

    /// The window that made it a game, for the log: a wrong guess can be told from it (class and
    /// program; the name comes from the process snapshot).
    fn log_game(&mut self, look: &decide::Look) {
        let Some((why, id)) = look.by else { return };
        let h = HWND(id as *mut _);
        let exe = self.procs.name(sysinfo::window_pid(h)).unwrap_or_else(|| "?".into());
        let mon = monitor_rect(fullscreen::monitor_of(h)).unwrap_or_default();
        let (w, hgt) = (mon.right - mon.left, mon.bottom - mon.top);
        log(&format!("game: {exe} (window class {}) {}, {w}x{hgt} at {},{}", sysinfo::class_name(h), why.text(), mon.left, mon.top));
    }

    /// The game window that is behind another one was closed, hidden, minimized or moved with its
    /// virtual desktop. Looked at again a little later: some of these come before the window is
    /// really gone.
    pub(super) fn on_game_gone(&mut self) {
        self.evaluate_game_mode();
        self.one_shot(TIMER_GAME1, 500);
    }

    /// `h` is one of Windows' own covers (a snip, Alt+Tab; its program by name, no handle).
    pub(super) fn is_cover_surface(&mut self, h: HWND) -> bool {
        decide::is_cover(&sysinfo::class_name(h), || self.procs.name(sysinfo::window_pid(h)))
    }

    /// The front app moved or changed size (its coalesced LOCATIONCHANGE): true when whether
    /// it fills its monitor changed since the last evaluation (F11 in a browser, a game going
    /// borderless after its splash screen). Rectangles only.
    pub(super) fn fullscreen_changed(&self) -> bool {
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_invalid() || self.is_own(fg) || sysinfo::is_shell_window(fg) {
            return false;
        }
        let fills = covers_monitor(fg, &self.det_mon());
        SEEN.with(|o| o.get().last != (fg.0 as isize, fills))
    }

    /// The shell hook's `HSHELL_FULLSCREENENTER` / `EXIT` (Windows sends them whether or not
    /// Explorer runs). Counts like the shell's report: a trigger to look, and "full screen"
    /// only while some window really fills a monitor (ADR-018).
    pub(super) fn on_fullscreen_hint(&mut self, h: HWND, enter: bool) {
        if h.is_invalid() || self.is_own(h) || self.is_lock_surface(h) {
            return;
        }
        SEEN.with(|o| {
            let mut v = o.get();
            if enter {
                v.hint = h.0 as isize;
            } else if v.hint == h.0 as isize {
                v.hint = 0;
            }
            o.set(v);
        });
        self.evaluate_game_mode();
        self.one_shot(TIMER_GAME1, 1000);
    }

    /// An app went fullscreen on the dock's monitor (or came out of it). In full screen the
    /// menu bar is away and the Dock is hidden without its pill; resting on the bottom edge
    /// brings it up over the app, and it slides away again once the pointer leaves.
    fn set_full_app(&mut self, full: Option<isize>) {
        self.over_changed(&self.mon.clone(), full);
        let was = self.full_app.is_some();
        self.full_app = full;
        if was == full.is_some() {
            return;
        }
        // (A Dock on another display is none of this app's business: `dock_fullscreen`.)
        let dock = self.dock_own.is_none();
        if dock {
            self.dock.no_pill = self.dock_over_app();
            self.revealed = false;
            self.kill(TIMER_CONCEAL);
            self.kill(TIMER_REVEAL);
        }
        if full.is_some() {
            // (A menu open on another display's bar stays.)
            if matches!(self.menu_ctx, Some(MenuCtx::Bar(_))) && self.open_bar() == 0 {
                self.close_menu(false);
            }
            if dock {
                self.close_preview();
                self.pour_end();
                self.raise_dock();
            }
            self.cancel_bar_drag();
            self.hide_tip();
            self.show_bar(false);
        } else {
            self.show_bar(true);
            self.cover = self.compute_cover();
            self.bar_fill(true);
            self.render_bar();
        }
        self.update_dock_visibility();
        self.render_dock();
        self.start_anim();
    }

    /// The Dock's windows to the top of the topmost band (some players make their fullscreen
    /// window topmost too).
    pub(super) fn raise_dock(&self) {
        unsafe {
            for h in [self.dock.bg, self.dock.fg] {
                let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }

    pub(super) fn set_game_mode(&mut self, on: bool) {
        if on == self.game_mode {
            return;
        }
        if on {
            // A Dock option only shown while hovered goes back before anything is hidden.
            self.preview_end();
        }
        self.game_mode = on;
        GAME.store(on, Ordering::Relaxed);
        // A Dock on its way to another display stays where it was (no frame would finish it).
        self.dock_goes = None;
        self.end_ghost();
        self.wf.set_game_mode(on);
        self.desk_dialog();
        if on {
            // Game in front: hide everything & stop drawing (0 CPU / 0 GPU). The genie ends
            // without bringing a restoring window forward (never in front of the game), and its
            // snapshots go: windows can change or move while the game runs.
            self.genie.abort();
            // Traffic lights (ADR-024): never over a game.
            crate::ui::traffic_plate::suspend_all();
            self.genie.clear_cache();
            // Window style (ADR-021): the process in front is never touched again.
            self.window_style_game_entered();
            // No wallpaper bakes while a game runs (one asked for meanwhile runs afterwards).
            self.dock.lens.set_paused(true);
            // A deferred fullscreen report is decided now (game mode is on).
            let _ = self.genie.take_deferred_fullscreen();
            // No GPU device while a game runs (nor screen capture, nor capture exclusion).
            self.genie.release_gpu();
            crate::ui::liquid::shutdown();
            self.close_preview();
            self.pour_end();
            self.preview_wait = None;
            // A menu shortcut waiting to be sent (TIMER_KEYS) would reach the game: drop it.
            self.pending_keys.clear();
            // Nothing of ours wakes up while the game runs: the fill/move/desktop-switch timers
            // would only hit early returns.
            // The clock too: the bar isn't seen, and leaving game mode sets it again.
            for t in [TIMER_REVEAL, TIMER_CONCEAL, TIMER_PREVIEW, TIMER_PREVIEW_HIDE, TIMER_KEYS, TIMER_FILL, TIMER_FILL2, TIMER_FILL3, TIMER_FILL_CHECK, TIMER_MOVE_END, TIMER_VDSWITCH, TIMER_LOCATION, TIMER_CLOCK] {
                self.kill(t);
            }
            // (The top-edge strips go with the evaluation that led here, ADR-032.)
            self.cancel_bar_drag();
            self.hide_tip();
            self.over_end();
            self.pending_setting = None;
            self.fill.move_end = 0;
            if std::mem::take(&mut self.vd.on) {
                self.each_bar(|b| b.set_travel(false));
            }
            self.retarget_location_hook();
            self.forget_fills();
            self.each_bar(|b| {
                b.set_fill(None, true);
            });
            self.close_menu(false);
            self.menu.hide_now();
            crate::ui::spotlight::hide_now();
            crate::ui::mission::hide_now();
            crate::ui::switcher::forget();
            // Banners go with their timers; new notifications only go into the list.
            crate::ui::notify::hide_all();
            self.dock_keyboard(false);
            self.close_settings();
            crate::ui::dialog::close_all();
            self.welcome_game(true);
            self.fold_tray(true);
            self.close_panel(false);
            self.panel.finish_close();
            self.fly.stop();
            self.kill(TIMER_FLYOUT);
            ANIM.with(|a| a.set(false));
            self.dock.on_leave();
            // A visiting Dock is back on the primary when the game is gone.
            self.dock_home();
            self.show_all(false);
            self.register_hotkeys(false);
        } else {
            crate::system::health::check("game over");
            // A guest state ends with game mode (everything shows again below).
            Self::clear_guest();
            self.welcome_game(false);
            let edited = self.desk_catch_up();
            // What came in while the game ran, each once; then one pass of everything below
            // (liquid edge, fill, app name, render).
            let p = std::mem::take(&mut self.pend);
            let rescan = p.rescan | RESCAN_PENDING.swap(false, Ordering::Relaxed);
            if p.display {
                set_frame_period(self.cfg.max_fps);
                self.genie.reset_gpu_failures();
                if let Some(b) = self._backdrop.as_ref() {
                    b.rebuild_effects();
                }
            }
            if p.taskbar {
                self.register_appbars();
            }
            if p.net {
                self.update_link();
            }
            if p.restore_ui {
                self.ui_hidden = false;
                self.register_appbars();
            }
            if p.display || p.restore_ui {
                // Also places the AppBars.
                self.layout();
                crate::system::tray::set_icon_px(self.tray_px());
            } else if p.appbars || p.taskbar {
                self.set_appbar_positions();
            }
            let mut tone = p.display || p.restore_ui;
            if p.look {
                let look = crate::ui::appearance::refresh();
                let solid = backdrop::refresh_solid();
                if look || solid || want_dark(&self.cfg) != self.pal.dark {
                    self.set_palette();
                    tone = true;
                }
            }
            if p.wallpaper {
                self.dock.lens.wallpaper_changed();
                tone = true;
            }
            if tone {
                self.update_wallpaper_tone();
            }
            if p.icons {
                self.dock.collect_icons();
            }
            if p.lens {
                self.dock.lens.collect();
            }
            if rescan {
                // (Also styles new windows, ADR-021.)
                self.scan_windows();
            } else {
                // Light/dark may have changed meanwhile (ADR-021).
                self.style_windows();
            }
            if p.tray {
                self.refresh_tray();
            }
            // Stay the first Shell_TrayWnd (foreground changes during the game didn't ask).
            crate::system::tray::reassert();
            if p.taskbar {
                self.one_shot(TIMER_RESCAN, 500);
            }
            self.update_app_name();
            self.register_hotkeys(true);
            // Recover the glass either way: `shutdown` took the brushes, and if Liquid can't
            // come back the hosts fall back to the DWM effect graph.
            if p.liquid {
                self.start_liquid();
            } else {
                self.restart_liquid();
            }
            self.recover_glass();
            self.revealed = false;
            self.dock.lens.set_paused(false);
            self.lens_check(true);
            self.cover = self.compute_cover();
            self.retarget_location_hook();
            self.bar_fill(true);
            // Status items may have expired and dates moved on while the bar was away.
            self.arm_clock();
            self.screens_reset_use();
            self.wf.minute_tick();
            self.desk_minute();
            self.extras_dirty = true;
            // No intro slide here: after every fullscreen video or game it read as a glitch.
            // The dock is simply back, as on macOS when leaving full screen.
            self.update_dock_visibility();
            self.render_all();
            self.show_all(true);
            if edited {
                self.desk_sync();
            }
            if p.net {
                // Weather that could not be loaded, now that the widgets show.
                crate::ui::desk::network();
            }
            self.icons_catch_up();
            // The traffic lights went with the game; not every way here has a focus change behind it.
            self.one_shot(TIMER_PLATES, 150);
            self.start_anim();
        }
    }
}

/// A game's exe name as people say it, for the stats panel: "SilverPalaceClient-Win64-Shipping.exe"
/// → "Silver Palace". Engine build suffixes and launcher words go, words are split at case changes,
/// dashes and underscores. Only the snapshot's name is used (the game's process is never opened).
pub(super) fn pretty_game_name(exe: &str) -> String {
    let mut s = exe.trim();
    if let Some((stem, _)) = s.len().checked_sub(4).and_then(|n| s.split_at_checked(n)).filter(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case(".exe")) {
        s = stem;
    }
    // Unreal / engine build suffixes, then trailing launcher words.
    const SUFFIXES: [&str; 12] = [
        "-win64-shipping", "-win32-shipping", "-wingdk-shipping", "-shipping", "-win64", "_win64", "_x64", "-x64", "x64", "client", "launcher", "game",
    ];
    loop {
        let lower = s.to_ascii_lowercase();
        let Some(cut) = SUFFIXES.iter().find(|x| lower.ends_with(*x) && lower.len() > x.len() + 2) else { break };
        s = s[..s.len() - cut.len()].trim_end_matches(['-', '_', ' ', '.']);
    }
    let mut out = String::new();
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c == '-' || c == '_' || c == '.' {
            if !out.ends_with(' ') {
                out.push(' ');
            }
            continue;
        }
        if i > 0 && !out.ends_with(' ') {
            let p = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            // "silverPalace" | "HTTPServer" → "HTTP Server" | "Game2" stays together.
            if c.is_uppercase() && (p.is_lowercase() || (p.is_uppercase() && next_lower)) {
                out.push(' ');
            }
        }
        out.push(c);
    }
    let out = out.trim().to_string();
    if out.is_empty() {
        exe.to_string()
    } else {
        out
    }
}

#[cfg(test)]
mod pretty_name_tests {
    use super::pretty_game_name as p;

    #[test]
    fn game_names() {
        assert_eq!(p("SilverPalaceClient-Win64-Shipping.exe"), "Silver Palace");
        assert_eq!(p("SilverPalaceClient-Win64-Shipping"), "Silver Palace");
        assert_eq!(p("VALORANT-Win64-Shipping.exe"), "VALORANT");
        assert_eq!(p("GenshinImpact.exe"), "Genshin Impact");
        assert_eq!(p("cs2.exe"), "cs2");
        assert_eq!(p("RobloxPlayerBeta.exe"), "Roblox Player Beta");
        assert_eq!(p("eldenring.exe"), "eldenring");
        assert_eq!(p("Game.exe"), "Game");
        assert_eq!(p("r5apex_dx12.exe"), "r5apex dx12");
    }
}
