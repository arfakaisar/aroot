//! Message dispatch: WM_APP messages, system messages (power, settings, display, end of
//! session), per-window input; timers, shell hook, AppBar notifications, focus changes.

use super::*;

impl App {
    pub(super) fn register_hotkeys(&self, on: bool) {
        // Never while a game beside the Dock is in front, whoever asks (ADR-026).
        let on = on && !super::game_mode::stage_front();
        unsafe {
            if on {
                let _ = RegisterHotKey(Some(self.dock.fg), HOTKEY_MENUBAR, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 0x71);
                let _ = RegisterHotKey(Some(self.dock.fg), HOTKEY_DOCK, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 0x72);
            } else {
                let _ = UnregisterHotKey(Some(self.dock.fg), HOTKEY_MENUBAR);
                let _ = UnregisterHotKey(Some(self.dock.fg), HOTKEY_DOCK);
            }
        }
        crate::ui::spotlight::register_hotkey(self.dock.fg, on, &self.cfg.spotlight_hotkey);
        crate::ui::mission::register_hotkey(self.dock.fg, on, &self.cfg.mission_hotkey);
        // (Registered on the workflow window: given back while a game is in front too.)
        crate::features::capture::hold_hotkey(!on);
        // Shell mode: the Win+ keys (Explorer's in companion mode).
        self.shell_hotkeys(on);
        self.switcher_register(on);
    }

    pub(super) fn on_hotkey(&mut self, id: i32) {
        if self.game_mode {
            // A game on another display (ADR-025): only Spotlight, registered only then.
            if id == crate::ui::spotlight::HOTKEY_ID && self.game_guest() {
                self.toggle_spotlight();
            }
            return;
        }
        match id {
            HOTKEY_MENUBAR if self.key_bar().is_some() => {
                self.update_app_name();
                self.with_bar(self.key_bar().unwrap_or(0), |a| {
                    a.open_bar_menu(Seg::Logo);
                    a.menu.on_key(&a.gfx, &a.pal, VK_HOME);
                });
            }
            HOTKEY_DOCK => self.dock_keyboard(true),
            crate::ui::spotlight::HOTKEY_ID => self.toggle_spotlight(),
            crate::ui::mission::HOTKEY_ID => self.toggle_mission(),
            id if crate::ui::switcher::is_hotkey(id) => self.switcher_hotkey(id),
            id => {
                self.shell_hotkey(id);
            }
        }
    }

    pub(super) fn on_foreground(&mut self) {
        let fg = unsafe { GetForegroundWindow() };
        // The lock screen: everything stays as it is until the session is back.
        if self.session_foreground(fg) {
            return;
        }
        self.screens_foreground();
        // A drag whose window lost the front without a MOVESIZEEND (it died, a hung app).
        let m = MOVING.load(Ordering::Relaxed);
        if m != 0 && m != fg.0 as isize && unsafe { GetAncestor(fg, GA_ROOT) }.0 as isize != m {
            MOVING.store(0, Ordering::Relaxed);
        }
        if sysinfo::is_desktop_switcher(fg) {
            self.start_vd_switch(fg);
            crate::ui::mission::slide(self.vd.on);
        }
        // An app came to the front (often because of a tray click): the expanded overflow folds.
        if !fg.is_invalid() && !self.is_own(fg) {
            self.fold_tray_on_focus();
        }
        // The app switcher's most-recently-used order.
        self.switcher_front(fg);
        if self.cfg.hide_taskbar && shell::taskbar_needs_hiding() {
            shell::hide_taskbar();
        }
        let was_game = self.game_mode;
        self.evaluate_game_mode();
        self.over_foreground(fg);
        // Traffic lights (ADR-024): onto the new front window, or away (game mode too).
        self.traffic_update(true);
        self.one_shot(TIMER_GAME1, 1000);
        self.one_shot(TIMER_GAME2, 3500);
        if self.game_mode {
            return;
        }
        // Desktop widgets: full colour while the desktop is in front, dimmed under an app.
        crate::ui::desk::foreground();
        crate::ui::desktop::foreground();
        if was_game {
            // Leaving game mode just did the full pass (tray, liquid edge, fill, app name).
            self.check_flyout();
            if self.update_input() {
                self.render_bar();
            }
            self.one_shot(TIMER_FILL, 90);
            return;
        }
        // Stay the first Shell_TrayWnd (event-driven, never a timer: Safety rule 6).
        crate::system::tray::reassert();
        self.retarget_location_hook();
        self.evaluate_cover();
        self.lens_check(true);
        self.check_flyout();
        if self.update_app_name() | self.update_input() {
            self.render_bar();
        }
        // Active and inactive title bars differ: look again once the new front app repainted.
        self.bar_fill(false);
        self.one_shot(TIMER_FILL, 90);
    }

    pub(super) fn on_shellhook(&mut self, code: u32, hwnd: HWND) {
        // The game closed behind another window (its last event may have been missed): one look.
        if code == 2 && crate::system::fullscreen::is_watched(hwnd) {
            self.on_game_gone();
        }
        match code {
            // Game mode: no timers, one rescan once it ends.
            1 | 2 | 13 if self.game_mode => self.pend.rescan = true,
            1 | 2 | 13 => {
                // The fullscreen app closed while a window on another display was in front
                // (nothing else looks then): the menu bar comes back.
                if code == 2 && (self.full_app == Some(hwnd.0 as isize) || self.dock_full == Some(hwnd.0 as isize) || self.bars.iter().any(|e| e.full == Some(hwnd.0 as isize))) {
                    self.evaluate_game_mode();
                }
                self.one_shot(TIMER_RESCAN, 100);
                self.one_shot(TIMER_RESCAN_LATE, 1500);
            }
            // The keyboard language changed (Win+Space, an app): the input menu follows.
            crate::system::inputlang::HSHELL_LANGUAGE => self.input_changed(),
            // No bounce over a game.
            0x8006 if self.game_mode => {}
            // HSHELL_FLASH: repeats while the window flashes; the dock bounces once per request.
            0x8006 => {
                let active = unsafe {
                    let fg = GetForegroundWindow();
                    fg == hwnd || GetAncestor(fg, GA_ROOTOWNER) == hwnd
                };
                if active {
                    return;
                }
                if let Some(i) = self.dock.find_by_hwnd(hwnd) {
                    // A hidden dock comes up for a moment so the bounce is seen (macOS).
                    if self.dock.wants_hidden() && !self.game_mode && !self.revealed {
                        self.revealed = true;
                        self.update_dock_visibility();
                        self.arm_conceal(2600);
                    }
                    if self.dock.start_bounce(i, true) {
                        self.render_dock();
                        self.start_anim();
                    }
                }
            }
            // HSHELL_WINDOWACTIVATED / HSHELL_RUDEAPPACTIVATED: the request is answered.
            4 | 0x8004 if self.dock.stop_attention_for(hwnd) => {
                self.render_dock();
                self.start_anim();
            }
            // HSHELL_FULLSCREENENTER / EXIT: own fullscreen detection looks (both modes).
            c @ (crate::system::fullscreen::HSHELL_FULLSCREENENTER | crate::system::fullscreen::HSHELL_FULLSCREENEXIT) => {
                self.on_fullscreen_hint(hwnd, c == crate::system::fullscreen::HSHELL_FULLSCREENENTER)
            }
            _ => {}
        }
    }

    pub(super) fn on_timer(&mut self, id: usize) {
        match id {
            TIMER_FILL | TIMER_FILL2 | TIMER_FILL3 => {
                self.kill(id);
                self.bar_fill(true);
            }
            TIMER_FILL_CHECK => {
                self.kill(id);
                self.bar_fill(false);
            }
            TIMER_VDSWITCH => {
                // Only while a switch is under way (a swipe can be held): is the switcher still up?
                let h = HWND(self.vd.switcher as *mut _);
                let up = unsafe {
                    let mut c = 0u32;
                    IsWindow(Some(h)).as_bool()
                        && IsWindowVisible(h).as_bool()
                        && !(DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut c as *mut _ as *mut _, 4).is_ok() && c != 0)
                };
                self.vd.ticks += 1;
                if !up || self.vd.ticks > 100 {
                    self.kill(id);
                    self.end_vd_switch();
                    crate::ui::mission::slide(false);
                }
            }
            TIMER_LOCATION => {
                self.kill(id);
                self.on_location();
            }
            TIMER_MOVE_END => {
                self.kill(id);
                let h = std::mem::take(&mut self.fill.move_end);
                self.on_move_end(HWND(h as *mut _));
                self.bars_moved();
            }
            TIMER_GPU_IDLE => {
                self.kill(id);
                // Snapshots of windows closed while minimized (no destroy event reaches us).
                self.genie.prune_dead();
                if !self.genie.active() {
                    self.genie.release_gpu();
                } else {
                    // Still in use (its end re-arms this too): look again later.
                    self.one_shot(TIMER_GPU_IDLE, 8000);
                }
            }
            TIMER_MENU_PEEK => {
                self.kill(id);
                self.close_menu(false);
            }
            TIMER_SAVE => {
                self.kill(id);
                self.flush_cfg();
            }
            super::notify_glue::TIMER_NOTIFY_HELPER => {
                self.kill(id);
                self.notify_helper();
            }
            TIMER_PLATES => {
                self.kill(id);
                self.traffic_update(false);
            }
            TIMER_RESCAN | TIMER_RESCAN_LATE => {
                self.kill(id);
                if self.game_mode {
                    self.pend.rescan = true;
                    return;
                }
                if self.genie.active() {
                    // A rescan takes tens of ms on this thread: never in the middle of a genie.
                    self.one_shot(id, 120);
                    return;
                }
                // Explorer shows its taskbars again on its own after AppBar changes (our start, a
                // display change): hide them once things settled.
                if self.cfg.hide_taskbar && shell::taskbar_needs_hiding() {
                    shell::hide_taskbar();
                }
                self.rescan();
                // The app a bar of another display is named after may be gone.
                if self.name_idle_bars() {
                    self.render_bar();
                }
                // Traffic light plates for the windows there are now (cloaked, restored, new).
                self.traffic_update(false);
                // Newly listed windows (just opened apps): get the capture view ready for them.
                if self.cfg.genie {
                    self.evaluate_cover();
                }
            }
            crate::features::TIMER_UI_SHOW => {
                self.kill(id);
                self.restore_ui();
            }
            // Game mode stops the clock; leaving it sets it again.
            TIMER_CLOCK if self.game_mode => self.kill(id),
            TIMER_CLOCK => {
                self.arm_clock();
                self.session_minute();
                self.wf.minute_tick();
                // A new day: today's dates as notifications (one integer compare otherwise).
                self.notify_day();
                self.screens_tick();
                // The clock dot follows the date even when nothing was re-read.
                self.extras_dirty = true;
                self.desk_minute();
                self.render_bar();
                crate::ui::liquid::input_back();
                crate::system::health::daily();
            }
            TIMER_GAME1 | TIMER_GAME2 | TIMER_PLAY_ON => {
                self.kill(id);
                self.evaluate_game_mode();
            }
            TIMER_RELAYOUT => {
                self.kill(id);
                self.displays_settled();
            }
            TIMER_KEYS => {
                self.kill(id);
                let keys = std::mem::take(&mut self.pending_keys);
                // Never into a running game (ADR-026).
                if !keys.is_empty() && !self.game_mode && !sysinfo::is_game_window(unsafe { GetForegroundWindow() }) {
                    // A chord ("Ctrl+K Ctrl+O") is several combos in a row.
                    for combo in keys.split(|&k| k == appmenus::KEY_SEP).filter(|c| !c.is_empty()) {
                        shell::send_combo(combo);
                    }
                }
            }
            TIMER_PANEL_LOAD => {
                self.kill(id);
                self.panel.load_slow(&self.gfx, &self.pal);
            }
            TIMER_PANEL_REFRESH => {
                self.kill(id);
                if self.panel.open {
                    self.panel.refresh(&self.gfx, &self.pal);
                    if let Some(ms) = self.panel.want_refresh.take() {
                        self.one_shot(TIMER_PANEL_REFRESH, ms);
                    }
                    if self.panel.take_anim() {
                        self.start_anim();
                    }
                }
            }
            TIMER_PANEL_BRIGHT => {
                self.kill(id);
                self.bright_armed = false;
                self.panel.flush_brightness();
            }
            TIMER_PANEL_WATCH => {
                // Only runs while a panel is open but could not be activated (see open_panel).
                let k = self.open_bar();
                let bar = self.with_bar(k, |a| a.bar.as_ref().map(|b| RECT { left: b.x, top: b.y, right: b.x + b.w, bottom: b.y + b.h }));
                match self.panel.focus_tick(bar) {
                    crate::ui::panel::FocusTick::Keep => {}
                    crate::ui::panel::FocusTick::Stop => self.kill(id),
                    crate::ui::panel::FocusTick::Close => {
                        self.kill(id);
                        self.close_panel(false);
                    }
                }
            }
            TIMER_VISIT => self.on_visit_timer(),
            session::TIMER_SESSION => self.on_session_timer(),
            TIMER_AIM => self.on_aim_timer(),
            icon_watch::TIMER_ICON_WATCH => self.on_icon_watch(),
            TIMER_DOCK_ROOM => {
                self.kill(id);
                if !self.game_mode {
                    self.set_appbar_positions();
                }
            }
            bar_reveal::TIMER_BAR_DWELL => self.on_dwell_timer(),
            bar_reveal::TIMER_BAR_CONCEAL => self.on_bar_conceal(),
            settings_preview::TIMER_SETTINGS_HOVER => self.on_settings_hover(),
            welcome_glue::TIMER_WELCOME => self.on_welcome_timer(),
            bar_tips::TIMER_BAR_TIP => self.on_tip_timer(),
            live_glue::TIMER_LIVE_TICK..=live_glue::TIMER_LIVE_DEVICE => self.on_live_timer(id),
            status_glue::TIMER_INPUT => {
                self.kill(id);
                if self.update_input() {
                    self.render_bar();
                }
            }
            id if shell_glue::is_shell_timer(id) => self.shell_timer(id),
            TIMER_NETIF => {
                self.kill(id);
                // Cleared first: a change during the read asks for another one.
                hooks::NETIF_PENDING.store(false, Ordering::Relaxed);
                self.update_link();
            }
            TIMER_REVEAL => {
                self.kill(id);
                let (x, y) = self.cursor_local();
                if self.dock.wants_hidden() && !self.game_mode && self.dock.in_hot_zone(x, y) {
                    self.revealed = true;
                    self.update_dock_visibility();
                    self.arm_conceal(900);
                }
            }
            TIMER_CONCEAL => {
                self.kill(id);
                if !self.revealed {
                    return;
                }
                let menu_on_dock = self.menu.is_open() && matches!(self.menu_ctx, Some(MenuCtx::Item(_)) | Some(MenuCtx::DockBg));
                if self.cursor_over_dock() || menu_on_dock || self.preview.open || self.dock.kbd.is_some() || self.settings_holds_dock() {
                    self.arm_conceal(450);
                } else {
                    self.revealed = false;
                    self.update_dock_visibility();
                }
            }
            TIMER_PREVIEW => {
                self.kill(id);
                let Some(key) = self.preview_wait.take() else { return };
                if let Some(i) = self.dock.hovered() {
                    if self.dock.items[i].key == key {
                        self.open_preview(i);
                    }
                }
            }
            TIMER_PREVIEW_HIDE => {
                self.kill(id);
                let mut p = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut p);
                }
                let on_icon = self.dock.hovered().map(|i| self.dock.items[i].key == self.preview.key).unwrap_or(false);
                if !self.preview.contains_screen(p) && !on_icon {
                    self.close_preview();
                }
            }
            TIMER_FLYOUT => {
                self.kill(id);
                let Some((h, _)) = self.fly.active else { return };
                if !Self::flyout_visible(h) || self.game_mode {
                    // Cleared, so the next show of this (reused) window is placed again.
                    self.fly.stop();
                    return;
                }
                // Full PrintWindow measures only until the size is stable, then a cheap
                // window-rect check decides (see Flyouts::should_measure).
                let measure = self.fly.should_measure(h);
                self.adjust_flyout(measure);
                if let Some(next) = self.fly.next_delay() {
                    self.one_shot(TIMER_FLYOUT, next);
                }
            }
            _ => {}
        }
    }

    /// Explorer reports to one of our AppBars: the menu bar (`dock` false) or the Dock.
    pub(super) fn on_appbar(&mut self, dock: bool, code: u32, lp: isize) {
        if code == ABN_FULLSCREENAPP {
            self.abn_by[dock as usize] = lp != 0;
            self.abn_fullscreen = self.abn_by.contains(&true);
        }
        match code {
            // While a genie runs the report might be its own overlay (it never covers a whole
            // monitor, but be safe): a foreground window really covering its monitor is a game now;
            // otherwise keep the report and decide shortly after the animation (see frame()).
            ABN_FULLSCREENAPP if lp != 0 && self.genie.active() => {
                let fg = unsafe { GetForegroundWindow() };
                if !fg.is_invalid() && !self.is_own(fg) && covers_monitor(fg, &self.mon) {
                    self.evaluate_game_mode();
                } else {
                    self.genie.defer_fullscreen();
                }
            }
            ABN_FULLSCREENAPP => self.evaluate_game_mode(),
            // Games changing the resolution move AppBars: placed again once the game is gone.
            ABN_POSCHANGED => {
                // Another AppBar came, went or moved: ours may have been pushed.
                crate::system::appbar::forget();
                if self.game_mode {
                    self.pend.appbars = true;
                } else {
                    // (Room is made for the saved Dock, not for one shown on trial.)
                    self.preview_end();
                    self.set_appbar_positions();
                }
            }
            _ => {}
        }
    }

    /// Windows' text size changed (`ui::textsize`): what is open is laid out again, the rest
    /// takes it when it opens. In game mode nothing is open, so only the banners' place is noted.
    fn text_size_changed(&mut self) {
        self.notify_layout();
        if self.game_mode {
            return;
        }
        self.close_menu(false);
        if let Some(s) = self.panel_seg.filter(|_| self.panel.open) {
            let k = self.open_bar();
            self.with_bar(k, |a| a.open_panel(s));
        }
        crate::ui::dialog::text_size_changed();
        crate::ui::welcome::text_size_changed();
        self.settings_text_size();
    }

    /// Resolution, DPI, refresh rate or monitor set changed (also after resume / DWM restart).
    pub(super) fn on_display_change(&mut self) {
        set_frame_period(self.cfg.max_fps);
        // A monitor plugged in or a new primary: Explorer shows its taskbars again (until the
        // next focus change otherwise), now and once more after our AppBars moved.
        if self.cfg.hide_taskbar && shell::taskbar_needs_hiding() {
            shell::hide_taskbar();
        }
        self.one_shot(TIMER_RESCAN_LATE, 1500);
        // A new display / adapter state: the GPU genie gets another chance.
        self.genie.reset_gpu_failures();
        // Snapshots of minimized windows pour back to the rects they were taken at: a monitor
        // that went or moved makes those wrong (and a new scale, their pixels).
        self.genie.clear_cache();
        // Menus and previews are anchored to the old geometry: close them.
        self.preview_end();
        self.close_menu(false);
        self.menu.hide_now();
        self.fold_tray(true);
        self.close_preview();
        self.pour_end();
        self.layout_all();
        // Tray icons are copied at the bar's pixel size: a new scale asks the apps again.
        crate::system::tray::set_icon_px(self.tray_px());
        self.renew_glass();
        if let Some(s) = self.panel_seg.filter(|_| self.panel.open) {
            // Re-anchor the open panel under its menu-bar icon at the new size.
            let k = self.open_bar();
            self.with_bar(k, |a| a.open_panel(s));
        }
        self.update_wallpaper_tone();
        self.cover = self.compute_cover();
        self.lens_check(true);
        self.update_dock_visibility();
        self.render_all();
        self.start_anim();
        // An open Settings or welcome window lists the displays there are now.
        self.refresh_settings(false);
    }

    /// TaskbarCreated from Explorer: it restarted (or its scale changed).
    pub(super) fn on_taskbar_created(&mut self) {
        if self.cfg.hide_taskbar {
            shell::hide_taskbar();
        } else if shell::taskbar_state_saved() {
            // A restore failed earlier because Explorer was restarting: finish it now.
            shell::restore_taskbar();
        }
        unsafe {
            let _ = RegisterShellHookWindow(self.dock.fg);
        }
        self.rewatch_icons();
        // "Take over Windows": the new Explorer read DisabledHotkeys as it started.
        self.takeover_explorer_restarted();
        // It knows none of our AppBars.
        crate::system::appbar::forget();
        if self.game_mode {
            // AppBars and the window list once the game is gone.
            self.pend.taskbar = true;
            return;
        }
        self.register_appbars();
        self.set_appbar_positions();
        self.one_shot(TIMER_RESCAN, 500);
    }

    pub(super) fn handle(&mut self, hwnd: HWND, role: isize, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        // After Quit / log-off cleanup, messages still in the queue (foreground changes,
        // timers, shell hooks) must not hide the taskbar again or show windows.
        if self.cleaned_up {
            return None;
        }
        if msg == self.sys.msg_shellhook {
            self.on_shellhook(wp.0 as u32, HWND(lp.0 as *mut _));
            return Some(LRESULT(0));
        }
        if msg == self.sys.msg_taskbar_created {
            // (Our own tray host asked the apps for their icons: nothing restarted.)
            if role == ROLE_DOCK_FG && !crate::system::tray::own_broadcast(wp) {
                self.on_taskbar_created();
            }
            return Some(LRESULT(0));
        }
        if role == ROLE_SCREEN_OFF && matches!(msg, WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) {
            self.cover_mouse(hwnd);
            return Some(LRESULT(0));
        }
        if role == ROLE_DOCK_EDGE && matches!(msg, WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN) {
            self.edge_mouse(hwnd, msg);
            return Some(LRESULT(0));
        }
        if role == bar_reveal::ROLE_BAR_EDGE && msg == WM_MOUSEMOVE {
            self.strip_touched(hwnd);
            return Some(LRESULT(0));
        }
        // An app in full screen on another display: only a reason to look (its bar's AppBar
        // hears of it), never the report about the main bar's display.
        if msg == WM_APP_APPBAR && wp.0 as u32 == ABN_FULLSCREENAPP && self.bar_of(hwnd) != 0 {
            if self.genie.active() {
                self.genie.defer_fullscreen();
            } else {
                self.evaluate_game_mode();
            }
            return Some(LRESULT(0));
        }
        if msg == WM_APP_APPBAR {
            self.on_appbar(hwnd == self.dock.bg, wp.0 as u32, lp.0);
            return Some(LRESULT(0));
        }
        match msg {
            WM_APP..=0xBFFF => self.on_app_message(msg, wp, lp),
            WM_HOTKEY | WM_TIMER | WM_POWERBROADCAST | WM_SETTINGCHANGE | WM_DISPLAYCHANGE | WM_DPICHANGED | WM_ENDSESSION | WM_DWMCOMPOSITIONCHANGED | WM_DEVICECHANGE => {
                self.on_system_message(hwnd, role, msg, wp, lp)
            }
            _ => self.on_window_message(hwnd, role, msg, wp, lp),
        }
    }

    /// Our own messages (WM_APP range): hook callbacks, background workers, IPC and command-line
    /// requests.
    fn on_app_message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if self.game_mode && self.app_message_in_game(msg) {
            return Some(LRESULT(0));
        }
        match msg {
            WM_APP_FOREGROUND => self.on_foreground(),
            crate::system::tray::WM_APP_TRAY => {
                crate::system::tray::ack();
                // Tooltip-only updates (a meter app, once a second) change nothing on screen.
                if self.refresh_tray() {
                    self.render_bar();
                }
            }
            crate::system::taskband::WM_APP_TASKBAND => self.on_taskband(),
            // IPC events: always taken from the queue (status text is kept); what they ask for
            // passes the game-mode gate in `apply_wf`.
            crate::features::WM_APP_WORKFLOW => {
                let acts = self.wf.drain();
                self.apply_wf(acts);
            }
            // A liquid-edge bake finished (ui/lens.rs worker).
            crate::ui::lens::WM_APP_LENS => {
                if self.dock.lens.collect() {
                    self.lens_check(true);
                    self.render_dock();
                    self.start_anim();
                }
            }
            // Background icon loads finished (dock.rs IconLoader).
            crate::ui::dock::WM_APP_ICONS => {
                if self.dock.collect_icons() {
                    self.render_dock();
                    self.start_anim();
                }
            }
            // Wallpaper tone computed off-thread: wParam = luminance x 1000, lParam = generation.
            crate::ui::icons::WM_APP_TONE => {
                self.tone_answer(wp.0 as f32 / 1000.0, lp.0);
            }
            crate::ui::desk::WM_APP_DESK => self.desk_message(wp.0, lp.0),
            crate::ui::desktop::WM_APP_DESKTOP => self.desktop_message(wp.0, lp.0),
            // The menu never got the focus: outside click / focus change seen by its watcher.
            crate::ui::menu::WM_APP_MENU_WATCH => self.close_menu(false),
            WM_APP_QUIT => self.command(CMD_QUIT, 0, &MenuCtx::DockBg),
            // Lost again within 10 s: no new engine (no restart loop); the hosts only get fresh
            // visuals, so they fall back to the DWM effect graph.
            WM_APP_LIQUID_LOST if wp.0 == crate::ui::liquid::LOST_RECOVER => {
                log("liquid glass: device lost again, DWM glass");
                if self.recover_glass() {
                    self.retarget_location_hook();
                    self.lens_check(true);
                }
                self.render_all();
                self.start_anim();
            }
            // The compositor's picture of the Dock is gone: drawn in software from here on.
            crate::ui::dock::comp::WM_APP_DOCK_COMP => self.render_dock(),
            WM_APP_GLASS_TONE => self.glass_tone(HWND(lp.0 as *mut _)),
            WM_APP_LIQUID_LOST => {
                log("liquid glass: device lost, restarting");
                // Same recovery as a display reset: new engine, fresh visuals, everything redrawn.
                self.on_display_change();
            }
            WM_APP_SHOT if wp.0 != 0 => {
                crate::ui::liquid::record(wp.0 == 1);
                log(&format!("record: {}", if wp.0 == 1 { "on" } else { "off" }));
            }
            WM_APP_SHOT => {
                let dir = crate::config::dir().join("shots");
                let _ = std::fs::create_dir_all(&dir);
                let r = crate::ui::liquid::screenshot(&dir.join("screen.png"));
                log(&format!("screenshot: {r:?}"));
            }
            WM_APP_PANEL => match wp.0 {
                0 => self.open_panel(Seg::Battery),
                1 => self.open_panel(Seg::Wifi),
                2 => self.open_panel(Seg::Control),
                3 => self.open_panel(Seg::Clock),
                4 => self.open_notification_center(),
                // `--panel close`: whatever hangs under the bar (a status panel or a bar menu).
                _ => {
                    if matches!(self.menu_ctx, Some(MenuCtx::Bar(_))) {
                        self.close_menu(true);
                    }
                    self.close_panel(true);
                }
            },
            // Developer tooling (dev.rs).
            #[cfg(aroot_dev)]
            WM_APP_MENU => self.on_cli_menu(wp.0, lp.0),
            #[cfg(aroot_dev)]
            WM_APP_TEST => self.on_test(wp.0, lp.0),
            crate::ui::dialog::WM_APP_DIALOG => self.open_dialog(wp.0),
            crate::ui::welcome::WM_APP_WELCOME => self.on_welcome(),
            // Mission Control: frames for its animation (0), or `aroot --mission` (open / close).
            crate::ui::mission::WM_APP_MISSION if wp.0 == 0 => self.start_anim(),
            crate::ui::mission::WM_APP_MISSION => self.mission_asks(wp.0, HWND(lp.0 as *mut _)),
            // Its desktop strip: about to press a shortcut, on another desktop, or gone there.
            crate::ui::mission::WM_APP_SPACES => self.mission_spaces(wp.0),
            // The app switcher asks: activate / quit / hide an app (switcher_glue).
            crate::ui::switcher::WM_APP_SWITCHER => self.switcher_commands(),
            // Spotlight: this window to the front (also beside a game, ADR-025).
            crate::ui::spotlight::WM_APP_SPOT_PICK => self.spotlight_pick(HWND(lp.0 as *mut _)),
            shell::WM_APP_TRASH => self.dock.refresh_trash(true),
            crate::system::shellwatch::WM_APP_SHELLWATCH => self.shell_changed(wp, lp),
            stack_glue::WM_APP_STACK => self.stack_message(),
            WM_APP_RESCAN => self.one_shot(TIMER_RESCAN, 150),
            WM_APP_LOCATION => {
                LOC_PENDING.store(false, Ordering::Relaxed);
                // At most one pass per frame: a drag posts again as soon as this one is taken.
                let frame = Duration::from_millis(8);
                if self.last_location.is_some_and(|t| t.elapsed() < frame) {
                    self.one_shot(TIMER_LOCATION, 10);
                } else {
                    self.on_location();
                }
            }
            WM_APP_PLATES => {
                PLATES_PENDING.store(false, Ordering::Relaxed);
                if !self.game_mode {
                    self.one_shot(TIMER_PLATES, 120);
                }
            }
            WM_APP_MINIMIZE => {
                // Traffic light plates leave with their window on their own (owned windows).
                self.desktop_window_minimized(wp.0 != 0, lp.0);
                self.on_minimize_event(wp.0 != 0, HWND(lp.0 as *mut _))
            }
            WM_APP_MOVESIZE => {
                // Windows may still snap the window (dropped at the top edge = maximize): decide
                // a moment later, on what it really became.
                self.fill.move_end = lp.0;
                self.bar_fill(false);
                // The genie's capture view was left alone during the drag: place it now.
                self.evaluate_cover();
                // The window may have been dragged off a widget it covered.
                crate::ui::desk::refresh();
                // Traffic light plates follow on their own; a window dropped out of full screen
                // may get one now.
                self.one_shot(TIMER_PLATES, 150);
                self.one_shot(TIMER_MOVE_END, 250);
            }
            WM_APP_VDSWITCH => {
                if wp.0 == 1 {
                    self.start_vd_switch(HWND(lp.0 as *mut _));
                    crate::ui::mission::slide(self.vd.on);
                } else if self.vd.switcher == lp.0 {
                    self.kill(TIMER_VDSWITCH);
                    self.end_vd_switch();
                    crate::ui::mission::slide(false);
                }
            }
            WM_APP_BARCHECK => {
                FILL_PENDING.store(false, Ordering::Relaxed);
                // Let the burst of show/hide events of one action settle first.
                self.one_shot(TIMER_FILL_CHECK, 40);
            }
            WM_APP_FLYOUT => {
                let h = HWND(lp.0 as *mut _);
                self.check_flyout_hwnd(h);
                // A Store app comes to the front while still cloaked (its launch animation):
                // the foreground event found nothing to name, so name it once it is shown.
                if h == unsafe { GetForegroundWindow() } && self.update_app_name() {
                    self.render_bar();
                }
                // A live wallpaper (Wallpaper Engine, Lively) showing its window on the desktop.
                if self.dock.lens.active() && crate::ui::lens::desktop_child(h) {
                    self.lens_check(true);
                }
            }
            WM_APP_PANEL_ASYNC => {
                // System Settings sees the results first (it only copies what it shows).
                let mut results = crate::system::controls::take_results();
                self.center_names(&mut results);
                self.settings_results(&results);
                if let Some(e) = self.panel.on_async(&self.gfx, &self.pal, results) {
                    self.panel_ext(e);
                }
                if let Some(ms) = self.panel.want_refresh.take() {
                    self.one_shot(TIMER_PANEL_REFRESH, ms);
                }
                self.arm_bright();
                if self.panel.take_anim() {
                    self.start_anim();
                }
            }
            crate::shell::WM_APP_SHELL => self.shell_message(wp.0, lp.0),
            crate::ui::settings::live::WM_APP_SETTINGS_DATA => self.settings_slow(),
            // The watched game window was hidden, minimized or cloaked (also in game mode).
            WM_APP_FULLSCREEN => self.on_game_gone(),
            session::WM_APP_SESSION => self.on_session(wp.0 as u32),
            // Notifications (`notify_glue`): tray balloons in, banners clicked or moving. Both
            // also in game mode, where nothing shows (they only go into the list).
            crate::system::tray::WM_APP_BALLOON => self.on_balloons(),
            crate::ui::notify::WM_APP_NOTIFY => self.on_notify_message(wp.0, lp.0),
            crate::ui::perf::WM_APP_PERF => self.on_perf_message(wp.0),
            crate::ui::textsize::WM_APP_TEXT_SIZE => self.text_size_changed(),
            WM_APP_NET => {
                self.update_link();
                // Weather that could not be loaded.
                crate::ui::desk::network();
            }
            // The Wi-Fi strength crossed a step; a camera, microphone or location use began or ended.
            crate::system::wifisignal::WM_APP_SIGNAL => self.update_link(),
            crate::system::inuse::WM_APP_INUSE => self.on_inuse(),
            live_glue::WM_APP_LIVE_BT => self.on_live_bluetooth(),
            WM_APP_NETIF => self.one_shot(TIMER_NETIF, 400),
            _ => return None,
        }
        Some(LRESULT(0))
    }

    /// Game mode: our own messages that would only lead to work are noted for later (`Pending`)
    /// or dropped. true = handled here.
    fn app_message_in_game(&mut self, msg: u32) -> bool {
        match msg {
            crate::system::tray::WM_APP_TRAY => {
                // Taken in once the game is gone.
                crate::system::tray::ack();
                self.pend.tray = true;
            }
            // The icons take it in with the rescan after the game.
            crate::system::taskband::WM_APP_TASKBAND => crate::system::taskband::ack(),
            // Finished background work waits in its slot until the game is gone.
            crate::ui::lens::WM_APP_LENS => self.pend.lens = true,
            crate::ui::dock::WM_APP_ICONS => self.pend.icons = true,
            // The GPU device went away (driver reset/update). Never acted on in game mode: the
            // engine is off there, and leaving it starts and recovers everything anyway.
            WM_APP_LIQUID_LOST | WM_APP_GLASS_TONE => {}
            // Command-line requests (scripts, tests) never show or grab anything over a game.
            WM_APP_SHOT | WM_APP_PANEL | WM_APP_MENU | WM_APP_TEST | crate::ui::dialog::WM_APP_DIALOG | crate::ui::mission::WM_APP_MISSION => {
                log("command ignored: game mode");
            }
            WM_APP_RESCAN => self.pend.rescan = true,
            // The menu bar is hidden: read the link once, when it shows again.
            WM_APP_NET | WM_APP_NETIF | crate::system::wifisignal::WM_APP_SIGNAL => self.pend.net = true,
            // Widgets are hidden: no menu, nothing to open (a drag ended with the hiding). What was
            // dropped or chosen just before counts when the game is gone (`desk_catch_up`).
            crate::ui::desk::WM_APP_DESK => {}
            crate::ui::desktop::WM_APP_DESKTOP => {}
            // The welcome window closed with the rest; it comes back after the game.
            crate::ui::welcome::WM_APP_WELCOME => {}
            // Mission Control closed with the rest: no switch goes on.
            crate::ui::mission::WM_APP_SPACES => {}
            WM_APP_MOVESIZE => {}
            // Leaving game mode checks the fill anyway.
            WM_APP_BARCHECK => FILL_PENDING.store(false, Ordering::Relaxed),
            WM_APP_FLYOUT => {}
            _ => return false,
        }
        true
    }

    /// System messages: hotkeys, timers, power, settings and display changes, end of session.
    pub(super) fn on_system_message(&mut self, hwnd: HWND, role: isize, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_HOTKEY if role == ROLE_DOCK_FG => self.on_hotkey(wp.0 as i32),
            WM_TIMER if role != ROLE_MENU_FG => self.on_timer(wp.0),
            WM_TIMER if role == ROLE_MENU_FG => self.menu.on_timer(&self.gfx, &self.pal, wp.0),
            WM_POWERBROADCAST => {
                // Broadcasts reach every top-level aroot window; the power-setting
                // notifications arrive at the bar (and the open panel). Act once.
                let resume = matches!(wp.0 as u32, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND);
                let bar_msg = self.bar.as_ref().map(|b| b.fg == hwnd).unwrap_or(false);
                if resume && role == ROLE_DOCK_FG {
                    // Woken by someone: every display is lit, none goes dark for the time asleep.
                    self.screens_wake();
                    // Monitors, refresh rate and windows may all have changed while asleep.
                    if self.game_mode {
                        // Done once the game is gone (which also sets the clock again).
                        self.pend.display = true;
                        self.pend.rescan = true;
                    } else {
                        self.arm_clock();
                        self.one_shot(TIMER_RELAYOUT, 600);
                        crate::ui::desk::resumed();
                        self.one_shot(TIMER_RESCAN, 800);
                    }
                    self.one_shot(TIMER_GAME1, 1000);
                    // Drives and servers that weren't there before may be back.
                    self.retry_icons(3000);
                    self.live_resumed();
                    if let Some(b) = &mut self.bar {
                        b.update_battery();
                    }
                    // The network may be another one, or gone (the lid closed at home, opened
                    // elsewhere): what was missed asleep is read now and once the adapters are up.
                    self.update_link();
                    self.one_shot(TIMER_NETIF, 3000);
                    self.render_bar();
                } else if bar_msg {
                    if self.bar.as_mut().map(|b| b.update_battery()).unwrap_or(false) {
                        self.render_bar();
                    }
                    // A free safety net for a lost network event: a power event (charger, a
                    // battery percent) reads the link too. Two table lookups, no packet.
                    self.update_link();
                }
                // The Batteries widget and Settings > Battery: once per notification, like the bar.
                if bar_msg || (self.bar.is_none() && role == ROLE_DOCK_FG) {
                    crate::ui::desk::power();
                    self.settings_power();
                }
                // The open Battery panel follows power changes live (its power-setting
                // notifications and the status broadcast arrive at the panel window).
                if hwnd == self.panel.fg && self.panel.open && self.panel.kind == Some(PanelKind::Battery) {
                    self.panel.refresh(&self.gfx, &self.pal);
                }
                // Battery saver switches the glass between blur and its solid fallback.
                if role == ROLE_DOCK_FG && self.game_mode {
                    self.pend.look = true;
                } else if role == ROLE_DOCK_FG && backdrop::refresh_solid() {
                    self.apply_palette();
                }
                return Some(LRESULT(1));
            }
            WM_SETTINGCHANGE => {
                if role == ROLE_DOCK_FG {
                    // SAFETY: this message's own lParam, read during it.
                    self.on_setting_change(unsafe { missed::Setting::read(wp, lp) });
                }
                return None;
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                // The Settings window moved to a monitor of another scale: it takes that scale.
                if msg == WM_DPICHANGED && role == ROLE_SETTINGS {
                    // SAFETY: WM_DPICHANGED's lParam points to the suggested window rect.
                    let at = unsafe { *(lp.0 as *const RECT) };
                    self.settings_dpi_changed((wp.0 & 0xFFFF) as u32, at);
                }
                if msg == WM_DPICHANGED {
                    self.scale_changed();
                } else {
                    self.display_changed();
                }
                return Some(LRESULT(0));
            }
            // DWM restarted: every composition object is gone, as after a display reset.
            WM_DWMCOMPOSITIONCHANGED => {
                if role == ROLE_DOCK_FG {
                    self.composition_lost();
                }
                return None;
            }
            WM_DEVICECHANGE => {
                // SAFETY: this message's own lParam, read during it.
                if role == ROLE_DOCK_FG && unsafe { missed::drive_arrived(wp, lp) } {
                    crate::ui::desk::drives();
                    // A pinned app or folder on it has its icon now.
                    self.retry_icons(1000);
                }
                return None;
            }
            WM_ENDSESSION => {
                if wp.0 != 0 {
                    self.end_session(lp.0 as u32 & ENDSESSION_CLOSEAPP != 0);
                }
                return Some(LRESULT(0));
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }

    /// WM_SETTINGCHANGE: theme, accent, contrast, wallpaper, language and what else Windows'
    /// Settings may have changed.
    pub(super) fn on_setting_change(&mut self, s: missed::Setting) {
        // The taskbar's auto-hide may have been changed in Settings: asked again the next time it
        // is hidden.
        shell::forget_taskbar_state();
        // Regional format or display language: the clock's and calendar's names and the time
        // format are read again (the bar draws when it can).
        if s.locale {
            crate::system::locale::refresh();
            if !self.game_mode {
                self.render_bar();
            }
        }
        if self.game_mode {
            // Looked at once the game is gone (no decode, no palette mid-game).
            self.pend.wallpaper |= s.wallpaper;
            self.pend.look |= !s.wallpaper || s.theme;
            return;
        }
        // Contrast theme, "Animation effects" or the accent colour changed (HIG: follow the
        // system appearance). Cheap: two SPI reads and one registry value.
        if crate::ui::appearance::refresh() {
            backdrop::refresh_solid();
            self.apply_palette();
        }
        if s.wallpaper {
            self.dock.lens.wallpaper_changed();
            self.update_wallpaper_tone();
            self.render_bar();
        }
        if s.theme {
            // Theme switch, or transparency effects toggled (glass <-> solid fallback).
            let solid_changed = backdrop::refresh_solid();
            if want_dark(&self.cfg) != self.pal.dark || solid_changed {
                self.apply_palette();
            }
            // macOS look (ADR-020): Aroot's wallpaper follows Windows light/dark.
            crate::system::look::follow_theme();
            // Window style (ADR-021): title bars and borders follow light/dark.
            self.style_windows();
        }
    }

    /// Input and window messages, by the role of the window that got them.
    fn on_window_message(&mut self, hwnd: HWND, role: isize, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let x = (lp.0 & 0xFFFF) as i16 as f32;
        let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f32;
        match msg {
            WM_CAPTURECHANGED if role == ROLE_DOCK_FG => {
                // Lost the mouse capture mid-drag (another window took it): settle and save.
                if lp.0 != self.dock.fg.0 as isize && self.dock.dragging() {
                    // Leave tracking lapsed during the drag: re-arm it (see WM_LBUTTONUP).
                    self.dock.tracking = true;
                    Self::track_leave(self.dock.fg);
                }
                if lp.0 != self.dock.fg.0 as isize && (self.dock.cancel_drag() | self.dock.take_order_dirty()) {
                    self.save_pins();
                    self.render_dock();
                    self.start_anim();
                }
            }
            // Another window took the mouse in the middle of an Alt + drag.
            WM_CAPTURECHANGED if role == ROLE_BAR_FG && lp.0 != hwnd.0 as isize => self.cancel_bar_drag(),
            WM_ACTIVATE if role == ROLE_MENU_FG => {
                if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    self.close_menu(false);
                }
                return Some(LRESULT(0));
            }
            WM_ACTIVATE if role == ROLE_PANEL_FG => {
                if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    self.close_panel(false);
                }
                return Some(LRESULT(0));
            }
            WM_KEYDOWN | WM_SYSKEYDOWN if role == ROLE_MENU_FG => self.popup_key(wp.0 as u16),
            // Alt released: the alternates go away. Sys keys are swallowed so Alt never puts the
            // menu window into Windows' own menu mode.
            WM_KEYUP | WM_SYSKEYUP if role == ROLE_MENU_FG => {
                if matches!(VIRTUAL_KEY(wp.0 as u16), VK_MENU | VK_LMENU | VK_RMENU) {
                    self.menu.set_alt(&self.gfx, &self.pal, false);
                }
            }
            WM_SYSCHAR if role == ROLE_MENU_FG => {}
            WM_CHAR if role == ROLE_MENU_FG => {
                if let Some(c) = char::from_u32(wp.0 as u32) {
                    self.menu.on_char(&self.gfx, &self.pal, c);
                }
            }
            WM_MOUSEWHEEL if role == ROLE_MENU_FG || role == ROLE_SUBMENU_FG => {
                self.menu.on_wheel(&self.gfx, &self.pal, ((wp.0 >> 16) & 0xFFFF) as i16);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN if role == ROLE_DOCK_FG && self.dock.kbd.is_some() => self.dock_key(VIRTUAL_KEY(wp.0 as u16)),
            WM_ACTIVATE if role == ROLE_DOCK_FG => {
                if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE && self.dock.kbd.is_some() {
                    self.dock_keyboard(false);
                }
                return Some(LRESULT(0));
            }
            WM_MOUSEWHEEL if role == ROLE_PANEL_FG => {
                self.panel.on_wheel(&self.gfx, &self.pal, ((wp.0 >> 16) & 0xFFFF) as i16);
                self.arm_bright();
                if self.panel.take_anim() {
                    self.start_anim();
                }
            }
            WM_KEYDOWN if role == ROLE_PANEL_FG => {
                if VIRTUAL_KEY(wp.0 as u16) == VK_ESCAPE {
                    // A Control Center detail view goes back to the grid first (macOS).
                    if self.panel.back(&self.gfx, &self.pal) {
                        self.start_anim();
                    } else {
                        self.close_panel(true);
                    }
                } else if lp.0 & (1 << 30) != 0 && matches!(VIRTUAL_KEY(wp.0 as u16), VK_SPACE | VK_RETURN) {
                    // A held Space/Return presses once (auto-repeat would flip a switch thirty
                    // times a second); arrows and Tab repeat.
                } else {
                    let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                    let ext = self.panel.on_key(&self.gfx, &self.pal, wp.0 as u16, shift);
                    if let Some(ms) = self.panel.want_refresh.take() {
                        self.one_shot(TIMER_PANEL_REFRESH, ms);
                    }
                    self.arm_bright();
                    if self.panel.take_anim() {
                        self.start_anim();
                    }
                    if let Some(e) = ext {
                        self.panel_ext(e);
                    }
                }
            }
            // Lost the mouse capture mid-drag (another window took it): end the drag.
            WM_CAPTURECHANGED if role == ROLE_PANEL_FG => {
                self.panel.cancel_drag(&self.gfx, &self.pal);
                // (A module that was held glides into its place.)
                if self.panel.take_anim() {
                    self.start_anim();
                }
            }
            WM_NCHITTEST | WM_GETMINMAXINFO | WM_SIZE | WM_EXITSIZEMOVE if role == ROLE_SETTINGS => return self.settings_frame(msg, wp, lp),
            WM_CLOSE if role == ROLE_SETTINGS => self.close_settings(),
            WM_ERASEBKGND if role == ROLE_SETTINGS => return Some(LRESULT(1)),
            WM_PAINT if role == ROLE_SETTINGS => {
                if let Some(st) = &mut self.settings {
                    st.on_paint(&self.gfx, &self.pal);
                } else {
                    return None;
                }
            }
            WM_KEYDOWN if role == ROLE_SETTINGS => {
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                // Bit 30: the key was already down (auto-repeat).
                let repeat = lp.0 & (1 << 30) != 0;
                if let Some(st) = &mut self.settings {
                    let out = st.on_key(wp.0 as u16, ctrl, shift, repeat);
                    self.settings_outcome(out);
                    self.preview_check();
                }
            }
            WM_CHAR if role == ROLE_SETTINGS => {
                if let Some(st) = &mut self.settings {
                    let out = st.on_char(wp.0 as u16);
                    self.settings_outcome(out);
                    self.preview_check();
                }
            }
            WM_MOUSEWHEEL if role == ROLE_SETTINGS => {
                if let Some(st) = &mut self.settings {
                    st.on_wheel(((wp.0 >> 16) & 0xFFFF) as i16);
                }
                self.settings_hover();
            }
            WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP if role == ROLE_SETTINGS => {
                if let Some(st) = &mut self.settings {
                    let out = st.on_mouse(msg, x, y);
                    self.settings_outcome(out);
                    self.settings_hover();
                }
            }
            // The mouse was taken away mid-drag (Alt+Tab, a system dialog): the slider ends there.
            WM_CAPTURECHANGED if role == ROLE_SETTINGS => {
                if let Some(st) = &mut self.settings {
                    let out = st.capture_lost();
                    self.settings_outcome(out);
                }
            }
            WM_CLOSE => return Some(LRESULT(0)),
            WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONUP => match role {
                ROLE_DOCK_FG => {
                    self.screens_dock_used();
                    self.dock_mouse(msg, x, y)
                }
                ROLE_BAR_FG => self.with_bar(self.bar_of(hwnd), |a| a.bar_mouse(msg, x)),
                ROLE_MENU_FG => self.popup_mouse(Which::Root, msg, x, y),
                ROLE_SUBMENU_FG => self.popup_mouse(Which::Sub, msg, x, y),
                ROLE_PANEL_FG => self.panel_mouse(msg, x, y),
                ROLE_PREVIEW_FG => self.preview_mouse(msg, x, y),
                _ => return None,
            },
            _ => return None,
        }
        Some(LRESULT(0))
    }
}
