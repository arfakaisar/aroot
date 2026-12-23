//! Menu commands, workflow actions, Spotlight and aroot's dialogs.

use super::*;

// ---- keystrokes of aroot's own menu items (the front app's menus press their keys through
// appmenus::CMD_APP_KEYS, with the keys packed into the item, see ui/appmenus.rs)
pub(super) const WIN: u16 = 0x5B;

pub(super) fn key_combo(cmd: u32) -> Option<Vec<u16>> {
    let k = |v: &[u16]| Some(v.to_vec());
    match cmd {
        335 => k(&[WIN, b'Z' as u16]),
        _ => None,
    }
}

/// Commands that don't need App state (they may show a confirmation dialog).
pub(super) fn global_command(cmd: u32) {
    match cmd {
        // aroot's own windows (ui/dialog.rs); the Windows UI only if they can't open.
        CMD_ABOUT => {
            if !crate::ui::dialog::request(crate::ui::dialog::DLG_ABOUT) {
                shell::open_async("ms-settings:about", None);
            }
        }
        CMD_ABOUT_AROOT => {
            crate::ui::dialog::request(crate::ui::dialog::DLG_ABOUT_AROOT);
        }
        CMD_FORCE_QUIT => {
            if !crate::ui::dialog::request(crate::ui::dialog::DLG_FORCE_QUIT) {
                shell::open_async("taskmgr.exe", None);
            }
        }
        CMD_SETTINGS => {
            shell::open_async("ms-settings:", None);
        }
        CMD_STORE => {
            shell::open_async("ms-windows-store:", None);
        }
        CMD_TASKMGR => {
            shell::open_async("taskmgr.exe", None);
        }
        CMD_SLEEP => shell::sleep(),
        // aroot's alert with a 60 s countdown (the task dialog only as a fallback).
        CMD_RESTART => crate::ui::dialog::confirm_exit(EWX_REBOOT),
        CMD_SHUTDOWN => crate::ui::dialog::confirm_exit(EWX_SHUTDOWN | EWX_POWEROFF),
        CMD_LOCK => shell::lock(),
        CMD_LOGOFF => crate::ui::dialog::confirm_exit(EWX_LOGOFF),
        CMD_EDIT_CONFIG_FILE => {
            let p = crate::config::path().to_string_lossy().into_owned();
            shell::open_async("notepad.exe", Some(&format!("\"{p}\"")));
        }
        CMD_SHOW_CONFIG => {
            let p = crate::config::path().to_string_lossy().into_owned();
            shell::open_async("explorer.exe", Some(&format!("/select,\"{p}\"")));
        }
        _ => {}
    }
}

impl App {
    /// Spotlight (src/ui/spotlight.rs): the menu bar magnifier, Help > Search… and the
    /// `spotlight_hotkey`. Never in game mode.
    pub(super) fn open_spotlight(&mut self) {
        if self.game_mode {
            // A game on another display (ADR-025): looked at again first (the game may have
            // come to the front a moment ago), then only on a display the game doesn't cover.
            self.evaluate_game_mode();
            if self.game_mode && !self.guest_display(&self.spotlight_space().0) {
                return;
            }
        }
        self.close_menu(false);
        self.close_panel(false);
        // Open windows become results (switch to / close), straight from the dock's list.
        let windows = self
            .dock
            .items
            .iter()
            .flat_map(|it| {
                it.windows.iter().map(move |&h| crate::system::search::WinEntry {
                    hwnd: h.0 as isize,
                    title: sysinfo::window_title(h),
                    app: it.name.clone(),
                    icon: it.icon_src.clone(),
                })
            })
            .filter(|w| !w.title.trim().is_empty())
            .collect();
        let (mon, s) = self.spotlight_space();
        if self.game_mode {
            self.guest_spotlight_on(mon);
        }
        let gentle = self.fg_protected();
        crate::ui::spotlight::open(&self.pal, self._backdrop.as_ref(), mon, s, windows, gentle);
    }

    /// A window picked in Spotlight comes to the front as from the Dock (a minimized one with the
    /// genie), while Spotlight still has the foreground. A game's window gets the plain request
    /// only: no injected input, no shared input state with its thread.
    pub(super) fn spotlight_pick(&mut self, h: HWND) {
        if unsafe { !IsWindow(Some(h)).as_bool() } {
            return;
        }
        if self.game_mode || self.game_window(h) {
            shell::restore_window(h);
            unsafe {
                let _ = SetForegroundWindow(h);
            }
        } else {
            self.bring_forward(h);
        }
    }

    /// `h` belongs to a game (one that runs now, or a listed one; anything while the list can't be
    /// read). By name from the process snapshot, no handle.
    pub(super) fn game_window(&mut self, h: HWND) -> bool {
        if self.cfg.is_unreadable() || sysinfo::is_game_window(h) {
            return true;
        }
        let cfg = &self.cfg;
        self.procs.begin_pass();
        self.procs.name(sysinfo::window_pid(h)).is_some_and(|n| cfg.protect(&n.to_lowercase()))
    }

    /// Quick Capture (src/ui/capture): `capture_hotkey`, `aroot --capture`, the workflow menu; the
    /// same again closes it. On the display of the window in front, never over a game.
    pub(super) fn open_capture(&mut self) {
        if self.game_mode {
            return;
        }
        self.close_menu(false);
        self.close_panel(false);
        crate::ui::spotlight::hide_now();
        let fg = unsafe { GetForegroundWindow() };
        let mut space = self.spotlight_space();
        if !fg.is_invalid() && !self.is_own(fg) && !unsafe { IsIconic(fg) }.as_bool() {
            let r = crate::ui::textsize::monitor_of(fg);
            if !super::game_mode::stage_game_display(&r) {
                space = self.space_at(((r.left + r.right) / 2, (r.top + r.bottom) / 2));
            }
        }
        let gentle = self.fg_protected();
        crate::ui::capture::toggle(&self.pal, self._backdrop.as_ref(), space.0, space.1, gentle);
    }

    /// Where Spotlight opens: on the display the Dock is on while it visits one, otherwise on
    /// the display in use (the pointer's, as macOS opens it on the active display).
    pub(super) fn spotlight_space(&self) -> (RECT, f32) {
        if self.dock_away.is_some() {
            return self.dock_space();
        }
        let mut p = POINT::default();
        if unsafe { GetCursorPos(&mut p) }.is_err() {
            return (self.mon, self.scale);
        }
        let sp = self.space_at((p.x, p.y));
        // Never over a game (ADR-026): on the bar's display instead.
        if super::game_mode::stage_game_display(&sp.0) {
            return (self.mon, self.scale);
        }
        sp
    }

    /// The dock's running apps (Force Quit's list; the dialog filters out games and Windows).
    pub(super) fn running_apps(&self) -> Vec<crate::ui::dialog::RunningApp> {
        self.dock
            .items
            .iter()
            .filter(|it| !it.windows.is_empty())
            .map(|it| crate::ui::dialog::RunningApp { name: it.name.clone(), icon: it.icon_src.clone(), windows: it.windows.clone() })
            .collect()
    }

    /// About This PC, Force Quit, the Restart / Shut Down / Log Out alert (ui/dialog.rs), asked
    /// for with `dialog::request`. Never in game mode.
    pub(super) fn open_dialog(&mut self, kind: usize) {
        if self.game_mode {
            return;
        }
        let apps = if kind == crate::ui::dialog::DLG_FORCE_QUIT { self.running_apps() } else { Vec::new() };
        let guard = crate::ui::dialog::Guard { games: self.cfg.games.clone(), all: self.cfg.is_unreadable() };
        crate::ui::dialog::open(kind, &self.pal, self._backdrop.as_ref(), self.mon, self.scale, apps, guard);
    }

    pub(super) fn toggle_spotlight(&mut self) {
        if crate::ui::spotlight::is_open() {
            crate::ui::spotlight::close();
        } else {
            self.open_spotlight();
        }
    }

    /// Run what the workflow features ask for (IPC events, their menu commands). The one gate
    /// for game mode: there, nothing is focused, hidden or opened, and a changed status is only
    /// kept for the bar's next render (after the game).
    pub(super) fn apply_wf(&mut self, acts: Vec<crate::features::Action>) {
        use crate::features::Action;
        // Notifications are kept in game mode too (no banner there: `notify_glue`), and a timer
        // starts (nothing shows).
        let (notes, acts): (Vec<Action>, Vec<Action>) = acts.into_iter().partition(|a| matches!(a, Action::Notify { .. } | Action::Timer(_)));
        for n in notes {
            match n {
                Action::Notify { title, body, app } => self.notify_script(title, body, app),
                Action::Timer(ms) => self.set_timer(ms),
                _ => {}
            }
        }
        if self.game_mode {
            if !acts.is_empty() {
                self.extras_dirty = true;
                // (Not for a mere redraw: status updates keep coming while a game runs, and
                // each line is a disk write.)
                if acts.iter().any(|a| !matches!(a, Action::Redraw)) {
                    log("workflow actions ignored: game mode");
                }
            }
            return;
        }
        for a in acts {
            match a {
                Action::Redraw => {
                    self.extras_dirty = true;
                    self.render_bar();
                }
                Action::Focus(h) => {
                    if unsafe { IsWindow(Some(h)).as_bool() } {
                        self.bring_forward(h);
                    }
                }
                Action::HideUi(secs) => self.hide_ui(secs),
                Action::Capture => self.open_capture(),
                Action::Notify { .. } | Action::Timer(_) => {}
                Action::FocusTab(h, title) => {
                    if unsafe { IsWindow(Some(h)).as_bool() } {
                        self.bring_forward(h);
                        // One WindowsTerminal.exe owns every window and tab: pick the session's tab.
                        crate::features::ext::after_focus(h, &title);
                    }
                }
            }
        }
    }

    pub(super) fn command(&mut self, cmd: u32, data: isize, ctx: &MenuCtx) {
        match cmd {
            appmenus::CMD_APP_KEYS => {
                // After the focus is back in the front app (close_menu gave it back).
                self.pending_keys = appmenus::unpack(data);
                self.one_shot(TIMER_KEYS, 70);
                return;
            }
            appmenus::CMD_APP_OPEN => {
                if let Some(t) = appmenus::target(data) {
                    shell::open_async(&t, None);
                }
                return;
            }
            appmenus::CMD_APP_MENU => {
                // Only to the window whose menu was read (it may have closed meanwhile).
                if let MenuSrc::Mirror(h) = self.amenu.src {
                    if h == self.last_fg && !crate::system::winmenu::post_command(h, data as u32) {
                        log(&format!("menu command {data} not delivered"));
                    }
                }
                return;
            }
            _ => {}
        }
        if let Some(keys) = key_combo(cmd) {
            self.pending_keys = keys;
            self.one_shot(TIMER_KEYS, 70);
            return;
        }
        if self.desk_command(cmd, data) || self.desktop_command(cmd) || self.status_command(cmd, data) || self.live_command(cmd, data) {
            return;
        }
        let item = match ctx {
            MenuCtx::Item(k) => self.dock.items.iter().position(|it| &it.key == k),
            _ => None,
        };
        let app_item = self.dock.find_by_hwnd(self.last_fg);
        match cmd {
            // Help > Search…
            341 => self.open_spotlight(),
            CMD_MISSION => self.open_mission(),
            super::game_mode::CMD_GAME_STATS => self.toggle_game_stats(false),
            super::play_on::CMD_PLAY_ON => self.pick_game_display(data.max(0) as usize),
            CMD_LAUNCH => {
                if let Some(i) = item {
                    self.launch(i);
                }
            }
            CMD_TOGGLE_PIN => {
                if let Some(i) = item {
                    self.toggle_pin(i);
                }
            }
            CMD_CLOSE_ALL => {
                if let Some(i) = item {
                    for h in self.dock.items[i].windows.clone() {
                        shell::close_window(h);
                    }
                }
            }
            CMD_SHOW_IN_EXPLORER => {
                // The real program file, not the taskbar shortcut a default pin is.
                let real = item.and_then(|i| self.item_exe(i));
                if let Some(Launch::Path(p)) = item.map(|i| self.dock.items[i].launch.clone()) {
                    let p = real.unwrap_or(p);
                    shell::open_async("explorer.exe", Some(&format!("/select,\"{p}\"")));
                }
            }
            CMD_APP_ABOUT => {
                if let Some(p) = self.about_exe() {
                    defer(move || shell::show_properties(&p));
                }
            }
            CMD_MINIMIZE_ALL if crate::ui::dock::is_command_target(self.last_fg) => match app_item {
                Some(i) => self.dock.items[i].windows.clone().into_iter().for_each(shell::minimize_window),
                None => shell::minimize_window(self.last_fg),
            },
            CMD_BRING_ALL => {
                // Back to front, so the most recent window ends on top (keeps their order).
                if let Some(i) = app_item {
                    let wins = crate::ui::dock::z_sorted(&self.dock.items[i].windows);
                    for h in wins.into_iter().rev() {
                        if unsafe { !IsIconic(h).as_bool() } {
                            self.activate(h);
                        }
                    }
                }
            }
            CMD_CENTER if crate::ui::dock::is_command_target(self.last_fg) => shell::center_window(self.last_fg),
            CMD_TILE_LEFT | CMD_TILE_RIGHT | CMD_TILE_FILL if crate::ui::dock::is_command_target(self.last_fg) => {
                let t = match cmd {
                    CMD_TILE_LEFT => shell::Tile::Left,
                    CMD_TILE_RIGHT => shell::Tile::Right,
                    _ => shell::Tile::Fill,
                };
                shell::tile_window(self.last_fg, t);
            }
            CMD_LOGIN_ITEM => {
                if let Some(i) = item {
                    let target = match &self.dock.items[i].launch {
                        Launch::Path(p) => p.clone(),
                        Launch::Aumid(a) => format!("shell:AppsFolder\\{a}"),
                        Launch::None => return,
                    };
                    // Run entries are matched by the app's real exe (a pin may be a .lnk): an app
                    // that registered itself shows checked and gets no second launcher.
                    let exes = self.login_exes(i);
                    let name = self.dock.items[i].name.clone();
                    let on = !shell::login_item_enabled(&name, &exes);
                    defer(move || shell::set_login_item(&name, &target, &exes, on));
                }
            }
            CMD_SHOW_APP_WINDOWS => {
                // macOS "Show All Windows": App Exposé.
                if let Some(i) = item {
                    self.open_expose(i);
                }
            }
            CMD_HIDE_ITEM => {
                if let Some(i) = item {
                    let wins = self.dock.items[i].windows.clone();
                    self.hide_windows(wins);
                }
            }
            CMD_HIDE_OTHERS_ITEM => {
                let wins: Vec<HWND> = self.dock.items.iter().enumerate().filter(|(k, _)| Some(*k) != item).flat_map(|(_, it)| it.windows.clone()).collect();
                self.hide_windows(wins);
            }
            CMD_RECENT => {
                if let Some(p) = self.recent.get(data.max(0) as usize) {
                    shell::open_async(p, None);
                }
            }
            CMD_JUMP => self.jump_open(item, data.max(0) as usize),
            CMD_RECENT_CLEAR => defer(shell::clear_recent),
            CMD_EDIT_CONFIG => self.open_settings(crate::ui::settings::Pane::General),
            CMD_SETTINGS => self.open_settings(crate::ui::settings::Pane::General),
            CMD_SETTINGS_PICK => self.settings_pick(data),
            CMD_AUTOSTART => self.toggle_autostart(),
            CMD_WELCOME => self.open_welcome(),
            CMD_STACK_OPEN => {
                if let Some(p) = self.stack.paths.get(data.max(0) as usize) {
                    shell::open_async(p, None);
                }
            }
            CMD_STACK_FOLDER => {
                shell::open_async(&self.stack.dir, None);
            }
            CMD_DOCK_SETTINGS => self.open_settings(crate::ui::settings::Pane::Desktop),
            CMD_ADD_GAME => {
                if let Some(name) = self.game_candidates.get(data.max(0) as usize).cloned() {
                    if !self.cfg.games.contains(&name) {
                        self.cfg.games.push(name);
                        self.save_cfg();
                        self.game_listed = None;
                        // Its windows are never touched again (not even put back, ADR-021).
                        self.window_style_games_changed();
                    }
                    self.refresh_settings(false);
                }
            }
            CMD_TRAY_PIN => self.toggle_tray_pin(data as u64),
            CMD_TRAY_SETTINGS => self.open_settings(crate::ui::settings::Pane::ControlCenter),
            // Never send window commands to the desktop/taskbar (WM_CLOSE to Progman = Shut Down dialog).
            CMD_HIDE_APP | CMD_QUIT_APP | CMD_MINIMIZE | CMD_ZOOM | CMD_CLOSE_WINDOW | appmenus::CMD_APP_CLOSE if !crate::ui::dock::is_command_target(self.last_fg) => {}
            CMD_HIDE_APP => {
                let wins = match app_item {
                    Some(i) => self.dock.items[i].windows.clone(),
                    None => vec![self.last_fg],
                };
                self.hide_windows(wins);
            }
            CMD_HIDE_OTHERS => {
                let wins: Vec<HWND> = self.dock.items.iter().enumerate().filter(|(k, _)| Some(*k) != app_item).flat_map(|(_, it)| it.windows.clone()).collect();
                self.hide_windows(wins);
            }
            CMD_SHOW_ALL => {
                // macOS: only what Hide / Hide Others put away comes back, not every window
                // that was ever minimized.
                for h in std::mem::take(&mut self.amenu.hidden) {
                    unsafe {
                        if IsWindow(Some(h)).as_bool() && IsIconic(h).as_bool() {
                            // (An administrator app's window only takes the title bar's command.)
                            if !ShowWindowAsync(h, SW_SHOWNOACTIVATE).as_bool() {
                                shell::restore_window(h);
                            }
                        }
                    }
                }
            }
            CMD_QUIT_APP => match app_item {
                Some(i) => self.dock.items[i].windows.clone().into_iter().for_each(shell::close_window),
                None => shell::close_window(self.last_fg),
            },
            CMD_MINIMIZE => shell::minimize_window(self.last_fg),
            CMD_ZOOM => shell::toggle_maximize(self.last_fg),
            CMD_CLOSE_WINDOW | appmenus::CMD_APP_CLOSE => shell::close_window(self.last_fg),
            // On a worker; WM_APP_TRASH then swaps the full/empty Trash icon.
            CMD_EMPTY_TRASH => shell::empty_recycle_bin(self.dock.fg),
            CMD_RELOAD => self.reload_config(),
            CMD_TOGGLE_SQUIRCLE | CMD_SHAPE_ORIGINAL => {
                self.cfg.squircle_icons = cmd == CMD_TOGGLE_SQUIRCLE;
                self.save_and_apply();
            }
            CMD_TOGGLE_MAGNIFY => self.toggle_magnification(),
            CMD_MODE_SMART | CMD_MODE_ALWAYS | CMD_MODE_AUTOHIDE => {
                self.cfg.dock_mode = match cmd {
                    CMD_MODE_SMART => DockMode::Smart,
                    CMD_MODE_ALWAYS => DockMode::Always,
                    _ => DockMode::AutoHide,
                };
                self.save_cfg();
                self.apply_dock_mode();
            }
            CMD_TOGGLE_GENIE | CMD_SCALE_EFFECT => {
                let on = cmd == CMD_TOGGLE_GENIE;
                if on == self.cfg.genie {
                    return;
                }
                self.cfg.genie = on;
                self.save_cfg();
                self.apply_genie_setting();
                self.retarget_location_hook();
            }
            CMD_TOGGLE_PREVIEWS => {
                self.cfg.window_previews = !self.cfg.window_previews;
                self.save_cfg();
                self.close_preview();
            }
            CMD_GLASS_CLEAR | CMD_GLASS_NORMAL | CMD_GLASS_TINTED => {
                self.cfg.glass_tint = match cmd {
                    CMD_GLASS_CLEAR => 0.0,
                    CMD_GLASS_NORMAL => 0.25,
                    _ => 0.75,
                };
                self.save_and_apply();
            }
            c if shell_glue::is_shell_cmd(c) => self.shell_command(c),
            CMD_QUIT => {
                self.cleanup();
                unsafe { PostQuitMessage(0) };
            }
            other => {
                if other == CMD_EDIT_CONFIG_FILE {
                    // The file opens with every change in it.
                    self.flush_cfg();
                }
                defer(move || global_command(other))
            }
        }
    }
}
