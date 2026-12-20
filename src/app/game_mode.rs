//! Game mode: when a game is in front, and what entering / leaving it does (nothing runs
//! meanwhile; work that came in is replayed once from `Pending`).

use super::*;

/// A window that covers its whole monitor (a borderless or exclusive game, a fullscreen video).
/// `home` = the dock's monitor. Maximized windows don't count when they have a caption, nor on
/// another monitor: Aroot reserves no space there, so its work area is the whole monitor and a
/// maximized frameless app (Electron) fills it exactly. The rule itself (1 px of slack for
/// windows that aren't maximized, the DWM frame when the rect falls short) is
/// `system::fullscreen::fills`, shared with the own detection below.
pub(super) fn covers_monitor(h: HWND, home: &RECT) -> bool {
    crate::system::fullscreen::window_fills(h, home)
}

/// Own fullscreen detection (both shell modes, `system/fullscreen.rs`): what it saw last.
#[derive(Clone, Copy, Default)]
struct OwnFs {
    /// The front window and whether it filled its monitor at the last look: the front app's
    /// moves re-evaluate game mode only when this changes.
    last: (isize, bool),
    /// The game window last seen filling its monitor in front. While it still fills it and the
    /// window in front is on another monitor (or is one of ours), it is still a game in front of
    /// someone (rule 4): the shell's report did this in companion mode (ADR-018), shell mode has
    /// no report.
    tracked: isize,
    /// The window of the shell hook's `HSHELL_FULLSCREENENTER`, until its `EXIT`: counts like the
    /// shell's report (and, like it, only while some window fills a monitor).
    hint: isize,
}

thread_local! {
    static OWN_FS: std::cell::Cell<OwnFs> = const { std::cell::Cell::new(OwnFs { last: (0, false), tracked: 0, hint: 0 }) };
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

/// Full game mode hands over to the stage only after the game has left a display free for this
/// long. A game that ends (or changes its mode) gives its displays back one by one: without the
/// wait everything came back on the stage display and, some 50 ms later, was built once more at
/// home.
const STAGE_SETTLE: Duration = Duration::from_millis(600);

thread_local! {
    /// Since when a game that had everything hidden leaves a display free.
    static STAGE_WAIT: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// What is left of `STAGE_SETTLE` (None = go on stage). Only full game mode waits: everything is
/// hidden there anyway. Pure: unit tested.
fn stage_settle(since: &mut Option<Instant>, now: Instant, full_game_mode: bool) -> Option<Duration> {
    if !full_game_mode {
        *since = None;
        return None;
    }
    let left = STAGE_SETTLE.saturating_sub(now.saturating_duration_since(*since.get_or_insert(now)));
    if left.is_zero() {
        *since = None;
        None
    } else {
        Some(left)
    }
}

/// Where the bar and Dock go (rcMonitor, scale), the monitors games cover, the games' pids.
type StageRoom = ((RECT, f32), Vec<RECT>, Vec<u32>);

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

fn set_tracked(own: &mut OwnFs, h: isize) {
    own.tracked = h;
    crate::system::fullscreen::WATCHED.store(h, std::sync::atomic::Ordering::Relaxed);
}

/// A desktop app's window, by class: browsers, Electron/Chromium apps, Store apps, video
/// players. Fullscreen, these are no game: the Dock stays reachable from the bottom edge
/// (macOS full screen). Anything else covering its monitor is taken for a game, and a listed
/// game or a D3D exclusive / presentation mode always is one.
fn is_app_window(h: HWND) -> bool {
    let c = sysinfo::class_name(h);
    c.starts_with("Chrome_WidgetWin_")
        || (c.starts_with("Qt") && c.ends_with("QWindowIcon"))
        || matches!(
            c.as_str(),
            "MozillaWindowClass"
                | "ApplicationFrameWindow"
                | "WinUIDesktopWin32WindowClass"
                | "CASCADIA_HOSTING_WINDOW_CLASS"
                | "mpv"
                | "MediaPlayerClassicW"
                | "PotPlayer64"
                | "PotPlayer"
                | "SunAwtFrame"
        )
}

/// The window's monitor is the dock's (`home`).
pub(super) fn on_monitor(h: HWND, home: &RECT) -> bool {
    unsafe {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() && mi.rcMonitor == *home
    }
}

/// The window is maximized on a monitor other than the dock's (`home`).
fn maximized_elsewhere(h: HWND, home: &RECT) -> bool {
    unsafe {
        if !IsZoomed(h).as_bool() {
            return false;
        }
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() && mi.rcMonitor != *home
    }
}

/// A window over a whole monitor.
struct Cover {
    h: HWND,
    /// A game whatever its exe is called: it fills the monitor by the rule for the window in
    /// front (`covers_monitor`) and is no app's. Without it, only a listed exe is a game: a
    /// maximized window on a monitor where Aroot reserves no space reaches every edge too, and
    /// stays an ordinary window.
    game: bool,
}

/// The windows over a whole monitor (any monitor, any app): what the shell's fullscreen
/// report is about. Ours, the shell's own, hidden / cloaked / minimized ones and click-through
/// overlays (performance counters, screen dimmers) don't count. `home` = the monitor detection
/// measures against. `all` = every one (which monitors games cover); otherwise it stops at the
/// first sure game.
fn windows_covering_a_monitor(own: &dyn Fn(HWND) -> bool, home: RECT, all: bool) -> Vec<Cover> {
    struct Ctx<'a> {
        own: &'a dyn Fn(HWND) -> bool,
        found: Vec<Cover>,
        home: RECT,
        all: bool,
    }
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let c = &mut *(lp.0 as *mut Ctx);
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
            return true.into();
        }
        let mut r = RECT::default();
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetWindowRect(h, &mut r).is_err() || !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return true.into();
        }
        // (The rectangle first: it rules out nearly every window without another call.)
        if !crate::system::fullscreen::covers(&r, &mi.rcMonitor, crate::system::fullscreen::SLACK) {
            return true.into();
        }
        let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
        if ex.contains(WS_EX_TRANSPARENT) || (c.own)(h) || sysinfo::is_shell_window(h) || sysinfo::is_cloaked(h) {
            return true.into();
        }
        let game = covers_monitor(h, &c.home) && !is_app_window(h);
        c.found.push(Cover { h, game });
        // A sure game, whatever else fills a monitor: enough.
        (c.all || !game).into()
    }
    let mut c = Ctx { own, found: Vec::new(), home, all };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut c as *mut _ as isize));
    }
    c.found
}

impl App {
    /// A game fills some monitor (whatever is in front): what makes the shell's report count
    /// (ADR-018). A fullscreen app (ADR-017: an app's window class, not listed) is no game, so a
    /// browser in full screen on one display hides nothing on another; neither is a maximized
    /// window on a display the bar is not on. Exe names come from the snapshot (no handle), and
    /// only for such windows.
    fn game_covers_a_monitor(&mut self) -> bool {
        let found = windows_covering_a_monitor(&|h| self.is_own(h), self.det_mon(), false);
        if found.iter().any(|c| c.game) {
            return true;
        }
        if found.is_empty() {
            return false;
        }
        self.procs.begin_pass();
        found.iter().any(|&Cover { h, .. }| self.procs.name(sysinfo::window_pid(h)).is_some_and(|n| self.cfg.is_game(&n.to_lowercase())))
    }

    /// The monitors games cover (rcMonitor): every window filling a monitor that is no app's
    /// or whose exe is listed, and the tracked game window. Rectangles, classes and snapshot
    /// names only.
    fn game_monitors(&mut self, tracked: isize) -> Vec<RECT> {
        self.game_windows(tracked).0
    }

    /// `game_monitors`, and the games' process ids (the tracked window's first).
    fn game_windows(&mut self, tracked: isize) -> (Vec<RECT>, Vec<u32>) {
        let found = windows_covering_a_monitor(&|h| self.is_own(h), self.det_mon(), true);
        let mut v: Vec<RECT> = Vec::new();
        let mut pids: Vec<u32> = Vec::new();
        let mut add = |h: HWND| {
            if let Some(r) = monitor_rect(crate::system::fullscreen::monitor_of(h)) {
                if !v.contains(&r) {
                    v.push(r);
                }
            }
            let p = sysinfo::window_pid(h);
            if p != 0 && !pids.contains(&p) {
                pids.push(p);
            }
        };
        if tracked != 0 {
            add(HWND(tracked as *mut _));
        }
        let mut apps = Vec::new();
        for Cover { h, game } in found {
            if game {
                add(h);
            } else {
                apps.push(h);
            }
        }
        if !apps.is_empty() {
            self.procs.begin_pass();
            for h in apps {
                if self.procs.name(sysinfo::window_pid(h)).is_some_and(|n| self.cfg.is_game(&n.to_lowercase())) {
                    add(h);
                }
            }
        }
        (v, pids)
    }

    /// The menu bar and the Dock may move off the game's display (ADR-026): (the free display
    /// they go to, the monitors games cover, the games' pids). The display they are on stays
    /// while it is free; else the primary if free; else the largest free one.
    fn stage_room(&mut self, tracked: isize) -> Option<StageRoom> {
        let (games, pids) = self.game_windows(tracked);
        if games.is_empty() {
            return None;
        }
        let free: Vec<(RECT, f32)> = super::dock_visit::other_monitors(RECT::default()).into_iter().filter(|m| !games.contains(&m.0)).collect();
        let area = |r: &RECT| (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
        let now = stage_home().map(|h| h.0);
        let prim = super::primary_monitor().0;
        let home = free
            .iter()
            .find(|m| Some(m.0) == now)
            .or_else(|| free.iter().find(|m| m.0 == prim))
            .or_else(|| free.iter().max_by_key(|m| area(&m.0)))
            .copied()?;
        Some((home, games, pids))
    }

    /// The bar and the Dock live on a free display while a game runs on another (ADR-026).
    pub(super) fn staged(&self) -> bool {
        stage_home().is_some()
    }

    /// The monitor fullscreen detection measures against: the primary's, also while the bar
    /// lives elsewhere (a maximized frameless window there must not start to count as a game
    /// because the AppBar moved away; it would move the bar back and forth).
    fn det_mon(&self) -> RECT {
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
        if new == old {
            return;
        }
        sysinfo::set_game_pids(pids);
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
            self.preview_wait = None;
            crate::ui::mission::hide_now();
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
        } else if old.home != new.home || self.bars_outdated() {
            // (Lays out on `home`; the glass hosts fall back to DWM's in there. Also when a game
            // came to or left a display with a menu bar of its own: no bar of ours beside it.)
            self.on_display_change();
        }
        // Our shortcuts never take a key from the game: only while something else is in front.
        if entering || old.front != new.front {
            self.register_hotkeys(!front);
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
        // (Liquid Glass and the glass hosts come back in there.)
        self.on_display_change();
        if std::mem::take(&mut self.pend.liquid) {
            self.start_liquid();
            self.recover_glass();
        }
        crate::ui::desk::show(!self.ui_hidden);
        self.register_hotkeys(true);
        self.retarget_location_hook();
        self.bar_fill(true);
        self.update_dock_visibility();
        self.render_all();
        self.start_anim();
        self.traffic_update(false);
    }

    /// The stats panel as the state is now: on the stage display while a game runs there,
    /// unless turned off or closed for this game. Its 1 s reader lives only while it shows.
    pub(super) fn perf_sync(&mut self) {
        let st = STAGE.with(|s| s.borrow().clone());
        let want = st.home.filter(|_| self.cfg.game_stats && !st.stats_closed && !self.ui_hidden && !self.game_mode);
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

    /// Game mode with the game not in front (ADR-025): the monitors games cover, when some
    /// display is free of them and the window in front (`front`: its monitor, None = one of
    /// ours) is on such a display. None = full game mode.
    fn guest_room(&mut self, tracked: isize, front: Option<HMONITOR>) -> Option<Vec<RECT>> {
        let games = self.game_monitors(tracked);
        // No game window found (a report only): nothing is known to be free.
        if games.is_empty() {
            return None;
        }
        let monitors = unsafe { GetSystemMetrics(SM_CMONITORS) }.max(0) as usize;
        if monitors <= games.len() {
            return None;
        }
        if let Some(m) = front {
            let r = monitor_rect(m)?;
            if games.contains(&r) {
                return None;
            }
        }
        Some(games)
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

    /// The fullscreen app on the Dock's monitor (`full_app`) stays in full screen while it still
    /// fills that monitor and the window in front (`fg`; None = one of ours) is on another
    /// display: as on macOS, working on one display leaves full screen on the other alone (the
    /// menu bar stays away there, and a Dock visiting the other display isn't sent home).
    fn full_app_holds(&self, fg: Option<HWND>) -> Option<isize> {
        let a = self.full_app?;
        let h = HWND(a as *mut _);
        if !crate::system::fullscreen::still_fills(h, &self.det_mon()) || !on_monitor(h, &self.mon) {
            return None;
        }
        if fg.is_some_and(|f| front_monitor(f) == crate::system::fullscreen::monitor_of(h)) {
            return None;
        }
        Some(a)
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

    pub(super) fn evaluate_game_mode(&mut self) {
        let mut own = OWN_FS.with(|o| o.get());
        // The shell hook's fullscreen notice, for a window that still exists.
        if own.hint != 0 && unsafe { !IsWindow(Some(HWND(own.hint as *mut _))).as_bool() } {
            own.hint = 0;
        }
        let report = self.abn_fullscreen || own.hint != 0;
        let mut game = report;
        // Whether the front window fills its monitor (remembered for the location events).
        let mut fg_fills = false;
        // Something other than the shell's report says "game" (or "no game") about the window in
        // front: the report itself then needs no second look.
        let mut judged = false;
        // A fullscreen app on the dock's monitor (not a game), see `is_app_window`.
        let mut full = None;
        // The window in front is a game itself (fills its monitor as one, or is listed).
        let mut fg_game = false;
        // The monitor of the window in front (None: one of ours, or none).
        let mut front = None;
        // D3D exclusive full screen or presentation mode: everything hides, whatever is in front.
        let mut exclusive = false;
        unsafe {
            let fg = GetForegroundWindow();
            if !fg.is_invalid() && !self.is_own(fg) && !sysinfo::is_shell_window(fg) {
                // A window's process can't change while the window exists: look its name up
                // once per foreground window (this runs on each focus change and twice after).
                let listed = match self.game_listed {
                    Some((h, l)) if h == fg.0 as isize && IsWindow(Some(fg)).as_bool() => l,
                    _ => {
                        // New foreground: its pid may have been reused since the last snapshot.
                        self.procs.begin_pass();
                        let l = self.procs.name(sysinfo::window_pid(fg)).is_some_and(|n| self.cfg.is_game(&n.to_lowercase()));
                        self.game_listed = Some((fg.0 as isize, l));
                        l
                    }
                };
                // The shell reports a maximized frameless app on another monitor as fullscreen
                // (no work-area cut there): in front, it is no game unless listed.
                if report && maximized_elsewhere(fg, &self.det_mon()) {
                    game = false;
                }
                if covers_monitor(fg, &self.det_mon()) {
                    judged = true;
                    fg_fills = true;
                    if listed || !is_app_window(fg) {
                        game = true;
                        fg_game = true;
                        set_tracked(&mut own, fg.0 as isize);
                    } else {
                        game = false;
                        if on_monitor(fg, &self.mon) {
                            full = Some(fg.0 as isize);
                        }
                        // An app in full screen on the free display while the game still fills
                        // its own: the game goes on, and the bar and Dock stay (ADR-026).
                        // With that setting off everything stays hidden, as in any game.
                        if self.tracked_game_holds(&mut own, Some(fg)) {
                            game = true;
                        }
                    }
                }
                if listed {
                    game = true;
                    fg_game = true;
                    judged = true;
                }
                front = Some(front_monitor(fg));
                // A game still filling another monitor (a chat window in front on this one).
                if !judged && self.tracked_game_holds(&mut own, Some(fg)) {
                    game = true;
                    judged = true;
                }
                // A window in front on another display: the fullscreen app stays in full screen.
                if full.is_none() {
                    full = self.full_app_holds(Some(fg)).or_else(|| self.over_holds(&self.mon, fg));
                }
            } else if !fg.is_invalid() && sysinfo::is_shell_window(fg) {
                game = false;
                judged = true;
                full = self.full_app_holds(Some(fg));
                front = Some(front_monitor(fg));
                // The desktop or taskbar of another display, with a game still filling its own:
                // still a game (nothing of ours over it; ADR-025).
                if full.is_none() && self.tracked_game_holds(&mut own, Some(fg)) {
                    game = true;
                }
            } else if !fg.is_invalid() && self.is_own(fg) {
                // Our Dock, a menu or Spotlight over the fullscreen app (on any display): it is
                // still there.
                if let Some(h) = self.full_app_holds(None) {
                    game = false;
                    full = Some(h);
                }
                // Our window over a game that still fills its monitor: still a game.
                if full.is_none() && self.tracked_game_holds(&mut own, None) {
                    game = true;
                    judged = true;
                }
            } else if fg.is_invalid() && self.staged() && self.tracked_game_holds(&mut own, None) {
                // No window in front, a moment while the focus changes hands: the game still
                // fills its display (the shell's report moved with the AppBar, ADR-026).
                game = true;
                judged = true;
            }
            // The report alone, with a window in front that fills nothing: the shell sometimes
            // never takes it back (its "left full screen" half is lost), and everything stayed
            // hidden behind an ordinary window. It counts only while some window still fills a
            // monitor (ADR-018), and only a game's: a fullscreen app on one display is no game
            // for the others. The flag is kept, so a game coming back to the front is seen.
            if game && !judged && !self.game_covers_a_monitor() {
                game = false;
            }
            if let Ok(q) = SHQueryUserNotificationState() {
                if q == QUNS_RUNNING_D3D_FULL_SCREEN || q == QUNS_PRESENTATION_MODE {
                    game = true;
                    exclusive = true;
                }
            }
            own.last = (fg.0 as isize, fg_fills);
        }
        OWN_FS.with(|o| o.set(own));
        if game {
            full = None;
        }
        // A game on another display (ADR-025): only when it isn't in front, it isn't exclusive,
        // and a display it doesn't cover is the one in use.
        // (No window in front, a moment while the focus changes hands: the game isn't either.)
        let fg_valid = unsafe { !GetForegroundWindow().is_invalid() };
        // The bar and Dock on a free display while it runs (ADR-026): not exclusive, setting on.
        let stage = if game && !exclusive && self.cfg.game_other_display && !self.ui_hidden { self.stage_room(own.tracked) } else { None };
        let room = if stage.is_none() && game && !fg_game && !exclusive && (fg_valid || self.game_guest()) { self.guest_room(own.tracked, front) } else { None };
        if crate::util::debug() {
            let fg = unsafe { GetForegroundWindow() };
            log(&format!(
                "game-eval fg={:?} class={} own={} abn={} hint={:#x} tracked={:#x} covers={} -> game={} full_app={} guest={:?} stage={:?}",
                fg.0,
                sysinfo::class_name(fg),
                self.is_own(fg),
                self.abn_fullscreen,
                own.hint,
                own.tracked,
                fg_fills,
                game,
                full.is_some(),
                room,
                stage.as_ref().map(|s| s.0 .0)
            ));
        }
        let settle = STAGE_WAIT.with(|w| {
            let mut since = w.get().filter(|_| stage.is_some());
            let left = stage.as_ref().and_then(|_| stage_settle(&mut since, Instant::now(), self.game_mode));
            w.set(since);
            left
        });
        if let Some(left) = settle {
            // Everything stays hidden; looked at again in a moment.
            self.set_guest(None);
            self.one_shot(TIMER_GAME1, left.as_millis() as u32 + 20);
        } else if let Some((home, games, pids)) = stage {
            if !self.game_mode && !self.staged() {
                // The bar was away for an app in full screen: nothing later would bring it back.
                self.set_full_app(None);
            }
            self.full_app = None;
            self.dock.no_pill = false;
            self.set_stage(home, games, pids, fg_game);
        } else if game {
            // Quietly: game mode hides everything anyway.
            self.full_app = None;
            self.dock.no_pill = false;
            self.set_game_mode(true);
            self.end_stage(true);
            self.set_guest(room);
        } else if self.staged() {
            self.end_stage(false);
            self.set_full_app(full);
        } else if self.game_mode {
            // Leaving game mode shows what `full_app` allows (show_all, dock visibility).
            self.full_app = full;
            self.dock.no_pill = full.is_some();
            self.set_game_mode(false);
            if full.is_some() {
                self.raise_dock();
            }
        } else {
            self.set_full_app(full);
        }
        self.bars_fullscreen();
        self.sync_strips();
    }

    /// The game window seen filling its monitor (`OwnFs::tracked`) still makes this a game:
    /// it still fills its monitor and the window in front (`fg`; None = one of ours) is on
    /// another monitor. A window in front on the game's own monitor makes it inactive (the user
    /// works over it): it counts again once it comes to the front itself.
    fn tracked_game_holds(&self, own: &mut OwnFs, fg: Option<HWND>) -> bool {
        if own.tracked == 0 {
            return false;
        }
        let h = HWND(own.tracked as *mut _);
        if fg == Some(h) {
            return false;
        }
        if self.is_own(h) || !crate::system::fullscreen::still_fills(h, &self.det_mon()) {
            set_tracked(own, 0);
            return false;
        }
        if fg.is_some_and(|f| front_monitor(f) == crate::system::fullscreen::monitor_of(h)) {
            set_tracked(own, 0);
            return false;
        }
        true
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
        OWN_FS.with(|o| o.get().last != (fg.0 as isize, fills))
    }

    /// The shell hook's `HSHELL_FULLSCREENENTER` / `EXIT` (Windows sends them whether or not
    /// Explorer runs). Counts like the shell's report: a trigger to look, and "full screen"
    /// only while some window really fills a monitor (ADR-018).
    pub(super) fn on_fullscreen_hint(&mut self, h: HWND, enter: bool) {
        if h.is_invalid() || self.is_own(h) {
            return;
        }
        OWN_FS.with(|o| {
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
        self.dock.no_pill = full.is_some();
        self.revealed = false;
        self.kill(TIMER_CONCEAL);
        self.kill(TIMER_REVEAL);
        if full.is_some() {
            // (A menu open on another display's bar stays.)
            if matches!(self.menu_ctx, Some(MenuCtx::Bar(_))) && self.open_bar() == 0 {
                self.close_menu(false);
            }
            self.close_preview();
            self.cancel_bar_drag();
            self.hide_tip();
            self.show_bar(false);
            self.raise_dock();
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
        self.game_mode = on;
        GAME.store(on, Ordering::Relaxed);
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
            crate::ui::switcher::hide_now();
            // Banners go with their timers; new notifications only go into the list.
            crate::ui::notify::hide_all();
            self.dock_keyboard(false);
            self.close_settings();
            crate::ui::dialog::close_all();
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
            // A guest state ends with game mode (everything shows again below).
            Self::clear_guest();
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
            self.start_anim();
        }
    }
}

/// A game's exe name as people say it, for the stats panel: "SilverPalaceClient-Win64-Shipping.exe"
/// → "Silver Palace". Engine build suffixes and launcher words go, words are split at case changes,
/// dashes and underscores. Only the snapshot's name is used (the game's process is never opened).
pub(super) fn pretty_game_name(exe: &str) -> String {
    let mut s = exe.trim();
    if s.len() > 4 && s[s.len() - 4..].eq_ignore_ascii_case(".exe") {
        s = &s[..s.len() - 4];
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
mod settle_tests {
    use super::*;

    #[test]
    fn the_stage_waits_out_a_game_that_is_closing() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut since = None;
        // A display came free: wait, and only once (later looks count from the first).
        assert_eq!(stage_settle(&mut since, t0, true), Some(STAGE_SETTLE));
        assert_eq!(stage_settle(&mut since, ms(50), true), Some(STAGE_SETTLE - Duration::from_millis(50)));
        assert_eq!(stage_settle(&mut since, ms(599), true), Some(Duration::from_millis(1)));
        assert_eq!(stage_settle(&mut since, ms(600), true), None);
        assert_eq!(since, None, "the next time starts over");
    }

    #[test]
    fn only_full_game_mode_waits() {
        // From the desktop, and while on stage (the game moves, another app comes to the front).
        let mut since = Some(Instant::now());
        assert_eq!(stage_settle(&mut since, Instant::now(), false), None);
        assert_eq!(since, None);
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
