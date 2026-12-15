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
                shell::shell_open("ms-settings:about", None);
            }
        }
        CMD_FORCE_QUIT => {
            if !crate::ui::dialog::request(crate::ui::dialog::DLG_FORCE_QUIT) {
                shell::shell_open("taskmgr.exe", None);
            }
        }
        CMD_SETTINGS => {
            shell::shell_open("ms-settings:", None);
        }
        CMD_STORE => {
            shell::shell_open("ms-windows-store:", None);
        }
        CMD_TASKMGR => {
            shell::shell_open("taskmgr.exe", None);
        }
        CMD_SLEEP => shell::sleep(),
        // aroot's alert with a 60 s countdown (the task dialog only as a fallback).
        CMD_RESTART => crate::ui::dialog::confirm_exit(EWX_REBOOT),
        CMD_SHUTDOWN => crate::ui::dialog::confirm_exit(EWX_SHUTDOWN | EWX_POWEROFF),
        CMD_LOCK => shell::lock(),
        CMD_LOGOFF => crate::ui::dialog::confirm_exit(EWX_LOGOFF),
        CMD_EDIT_CONFIG_FILE => {
            let p = crate::config::path().to_string_lossy().into_owned();
            shell::shell_open("notepad.exe", Some(&format!("\"{p}\"")));
        }
        CMD_AUTOSTART => shell::set_autostart(!shell::autostart_enabled()),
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
        crate::ui::spotlight::open(&self.pal, self._backdrop.as_ref(), mon, s, windows);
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

    /// Mission Control (ui/mission): `mission_hotkey`, Window > Mission Control, `aroot
    /// --mission`. On the display in use, with the Dock's windows (listed games left out by
    /// name: no process is opened). Never in game mode.
    pub(super) fn open_mission(&mut self) {
        // (Nor while a game runs on another display: no thumbnails of it, ADR-026.)
        if self.game_mode || self.staged() || crate::ui::mission::is_open() {
            return;
        }
        self.close_menu(false);
        self.close_panel(false);
        self.fold_tray(true);
        self.close_preview();
        crate::ui::spotlight::hide_now();
        crate::ui::traffic_plate::suspend_all();
        let (mon, s) = self.spotlight_space();
        let cfg = &self.cfg;
        let procs = &mut self.procs;
        procs.begin_pass();
        let mut wins = Vec::new();
        for it in &self.dock.items {
            for &h in &it.windows {
                let game = cfg.is_unreadable() || procs.name(sysinfo::window_pid(h)).is_some_and(|n| cfg.protect(&n.to_lowercase()));
                if !game {
                    wins.push(crate::ui::mission::win(h, &it.name));
                }
            }
        }
        // The Dock stays above the overlay on its display, up even when it hides itself.
        let here = self.dock_space().0 == mon;
        if here && self.dock.wants_hidden() && !self.revealed {
            self.revealed = true;
            self.update_dock_visibility();
        }
        let dock = here.then(|| self.dock.rest_bounds());
        let space = crate::ui::mission::Space { mon, s, dock };
        if crate::ui::mission::open(&self.gfx, &self.pal, self._backdrop.as_ref(), space, wins, self.last_fg, self.dock.fg) {
            if here {
                self.raise_dock();
            }
            self.start_anim();
        } else {
            self.arm_conceal(400);
        }
    }

    pub(super) fn toggle_mission(&mut self) {
        if crate::ui::mission::is_open() {
            crate::ui::mission::close();
            self.start_anim();
        } else {
            self.open_mission();
        }
    }

    /// Mission Control's frame: the window it picked comes to the front (the dock's way), and a
    /// Dock it brought up may slide away again once it is gone.
    pub(super) fn mission_frame(&mut self) -> bool {
        let t = crate::ui::mission::frame();
        if let Some(h) = t.activate {
            self.activate(h);
        }
        if t.closed {
            self.arm_conceal(400);
        }
        t.more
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
        // Notifications are kept in game mode too (no banner there: `notify_glue`).
        let (notes, acts): (Vec<Action>, Vec<Action>) = acts.into_iter().partition(|a| matches!(a, Action::Notify { .. }));
        for n in notes {
            if let Action::Notify { title, body, app } = n {
                self.notify_script(title, body, app);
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
                Action::Notify { .. } => {}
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
                    defer(move || {
                        shell::shell_open(&t, None);
                    });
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
        if self.desk_command(cmd, data) || self.desktop_command(cmd) {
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
                    defer(move || {
                        shell::shell_open("explorer.exe", Some(&format!("/select,\"{p}\"")));
                    });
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
                if let Some(i) = item {
                    // macOS "Show All Windows": this app's windows side by side (the preview card).
                    // The dock must stay up for it (smart hide would have taken it away).
                    if self.dock.wants_hidden() {
                        self.revealed = true;
                        self.update_dock_visibility();
                    }
                    let saved = self.cfg.window_previews;
                    self.cfg.window_previews = true;
                    self.open_preview(i);
                    self.cfg.window_previews = saved;
                    self.arm_conceal(1500);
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
                if let Some(p) = self.recent.get(data.max(0) as usize).cloned() {
                    defer(move || {
                        shell::shell_open(&p, None);
                    });
                }
            }
            CMD_RECENT_CLEAR => defer(shell::clear_recent),
            CMD_EDIT_CONFIG => self.open_settings(crate::ui::settings::Pane::General),
            CMD_SETTINGS => self.open_settings(crate::ui::settings::Pane::General),
            CMD_SETTINGS_PICK => self.settings_pick(data),
            CMD_STACK_OPEN => {
                if let Some(p) = self.stack.paths.get(data.max(0) as usize).cloned() {
                    defer(move || {
                        shell::shell_open(&p, None);
                    });
                }
            }
            CMD_STACK_FOLDER => {
                let d = self.stack.dir.clone();
                defer(move || {
                    shell::shell_open(&d, None);
                });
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
                            let _ = ShowWindowAsync(h, SW_SHOWNOACTIVATE);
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
