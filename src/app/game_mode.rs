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
fn on_monitor(h: HWND, home: &RECT) -> bool {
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

/// Some window fills a whole monitor (any monitor, any app): what the shell's fullscreen report
/// is about. Ours, the shell's own, hidden / cloaked / minimized ones and click-through
/// overlays (performance counters, screen dimmers) don't count.
fn any_window_covers_a_monitor(own: &dyn Fn(HWND) -> bool) -> bool {
    struct Ctx<'a> {
        own: &'a dyn Fn(HWND) -> bool,
        found: bool,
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
        let m = mi.rcMonitor;
        // (The rectangle first: it rules out nearly every window without another call.)
        if r.left > m.left || r.top > m.top || r.right < m.right || r.bottom < m.bottom {
            return true.into();
        }
        let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
        if ex.contains(WS_EX_TRANSPARENT) || (c.own)(h) || sysinfo::is_shell_window(h) || sysinfo::is_cloaked(h) {
            return true.into();
        }
        c.found = true;
        false.into()
    }
    let mut c = Ctx { own, found: false };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut c as *mut _ as isize));
    }
    c.found
}

impl App {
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
                if report && maximized_elsewhere(fg, &self.mon) {
                    game = false;
                }
                if covers_monitor(fg, &self.mon) {
                    judged = true;
                    fg_fills = true;
                    if listed || !is_app_window(fg) {
                        game = true;
                        set_tracked(&mut own, fg.0 as isize);
                    } else {
                        game = false;
                        if on_monitor(fg, &self.mon) {
                            full = Some(fg.0 as isize);
                        }
                    }
                }
                if listed {
                    game = true;
                    judged = true;
                }
                // A game still filling another monitor (a chat window in front on this one).
                if !judged && self.tracked_game_holds(&mut own, Some(fg)) {
                    game = true;
                    judged = true;
                }
            } else if !fg.is_invalid() && sysinfo::is_shell_window(fg) {
                game = false;
            } else if !fg.is_invalid() && self.is_own(fg) {
                // Our Dock, a menu or Spotlight over the fullscreen app: it is still there.
                if let Some(h) = self.full_app.map(|h| HWND(h as *mut _)) {
                    if IsWindow(Some(h)).as_bool() && !IsIconic(h).as_bool() && covers_monitor(h, &self.mon) {
                        game = false;
                        full = self.full_app;
                    }
                }
                // Our window over a game that still fills its monitor: still a game.
                if full.is_none() && self.tracked_game_holds(&mut own, None) {
                    game = true;
                    judged = true;
                }
            }
            // The report alone, with a window in front that fills nothing: the shell sometimes
            // never takes it back (its "left full screen" half is lost), and everything stayed
            // hidden behind an ordinary window. It counts only while some window still fills a
            // monitor (ADR-018); the flag is kept, so a game coming back to the front is seen.
            if game && !judged && !any_window_covers_a_monitor(&|h| self.is_own(h)) {
                game = false;
            }
            if let Ok(q) = SHQueryUserNotificationState() {
                if q == QUNS_RUNNING_D3D_FULL_SCREEN || q == QUNS_PRESENTATION_MODE {
                    game = true;
                }
            }
            own.last = (fg.0 as isize, fg_fills);
        }
        OWN_FS.with(|o| o.set(own));
        if game {
            full = None;
        }
        if crate::util::debug() {
            let fg = unsafe { GetForegroundWindow() };
            log(&format!(
                "game-eval fg={:?} class={} own={} abn={} hint={:#x} tracked={:#x} covers={} -> game={} full_app={}",
                fg.0,
                sysinfo::class_name(fg),
                self.is_own(fg),
                self.abn_fullscreen,
                own.hint,
                own.tracked,
                fg_fills,
                game,
                full.is_some()
            ));
        }
        if game {
            // Quietly: game mode hides everything anyway.
            self.full_app = None;
            self.dock.no_pill = false;
            self.set_game_mode(true);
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
        if self.is_own(h) || !crate::system::fullscreen::still_fills(h, &self.mon) {
            set_tracked(own, 0);
            return false;
        }
        if let Some(f) = fg {
            if crate::system::fullscreen::monitor_of(f) == crate::system::fullscreen::monitor_of(h) {
                set_tracked(own, 0);
                return false;
            }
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
        let fills = covers_monitor(fg, &self.mon);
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
            if matches!(self.menu_ctx, Some(MenuCtx::Bar(_))) {
                self.close_menu(false);
            }
            self.close_preview();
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
        if on {
            // Game in front: hide everything & stop drawing (0 CPU / 0 GPU). The genie ends
            // without bringing a restoring window forward (never in front of the game), and its
            // snapshots go: windows can change or move while the game runs.
            self.genie.abort();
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
            self.pending_setting = None;
            self.fill.move_end = 0;
            if std::mem::take(&mut self.vd.on) {
                if let Some(b) = &mut self.bar {
                    b.set_travel(false);
                }
            }
            self.retarget_location_hook();
            self.fill.sig.clear();
            if let Some(b) = &mut self.bar {
                b.set_fill(None, true);
            }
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
            if p.restore_ui {
                self.ui_hidden = false;
                self.register_appbars();
            }
            if p.display || p.restore_ui {
                // Also places the AppBars.
                self.layout();
                crate::system::tray::set_icon_px((16.0 * self.scale).round() as i32);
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
            self.start_anim();
        }
    }
}
