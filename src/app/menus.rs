//! Menus: the front app's menus in the bar, the Apple-style menus, dock menus, and picks.

use super::*;

/// Flyouts that were already open when aroot started. The Quick Settings host
/// (`ControlCenterWindow`) is NOT listed by EnumWindows/FindWindow (see Flyout Repositioning);
/// when open it is the foreground window, which `on_foreground` -> `check_flyout` already
/// handles. Notifications / Search are CoreWindows that EnumWindows does list;
/// `check_flyout_hwnd` classifies them by process.
/// The bold app menu (D2). `about` = there is a program to describe.
pub(super) fn app_menu(app: &str, about: bool, win: bool, settings: Option<MenuItem>, show_all: bool) -> Vec<MenuItem> {
    let mut v = vec![MenuItem::new(format!("About {app}"), CMD_APP_ABOUT).enabled(about), MenuItem::sep()];
    if let Some(st) = settings {
        v.push(st);
        v.push(MenuItem::sep());
    }
    v.extend([
        MenuItem::new(format!("Hide {app}"), CMD_HIDE_APP).enabled(win),
        MenuItem::new("Hide Others", CMD_HIDE_OTHERS),
        MenuItem::new("Show All", CMD_SHOW_ALL).enabled(show_all),
        MenuItem::sep(),
        MenuItem::new(format!("Quit {app}"), CMD_QUIT_APP).enabled(win),
    ]);
    v
}

/// aroot's Window menu (D4): Minimize, Zoom, Move & Resize | the app's own window items (tabs,
/// panes) | Bring All to Front | the app's windows.
pub(super) fn window_menu(win: bool, keys: bool, bring: bool, extras: Vec<MenuItem>, list: Vec<MenuItem>) -> Vec<MenuItem> {
    let mut v = vec![
        // No shortcut hint: Win+↓ restores a maximized window instead of minimizing it.
        MenuItem::new("Minimize", CMD_MINIMIZE).enabled(win).alt(MenuItem::new("Minimize All", CMD_MINIMIZE_ALL).enabled(win)),
        MenuItem::new("Zoom", CMD_ZOOM).enabled(win),
        MenuItem::submenu(
            "Move & Resize",
            vec![
                MenuItem::new("Left", CMD_TILE_LEFT).enabled(win),
                MenuItem::new("Right", CMD_TILE_RIGHT).enabled(win),
                MenuItem::new("Fill", CMD_TILE_FILL).enabled(win),
                MenuItem::new("Center", CMD_CENTER).enabled(win),
                MenuItem::sep(),
                MenuItem::new("Snap Layouts…", 335).key("Win+Z").enabled(keys),
            ],
        ),
    ];
    if !extras.is_empty() {
        v.push(MenuItem::sep());
        v.extend(extras);
    }
    v.push(MenuItem::sep());
    v.push(MenuItem::new("Bring All to Front", CMD_BRING_ALL).enabled(bring));
    if !list.is_empty() {
        v.push(MenuItem::sep());
        v.extend(list);
    }
    v
}

/// The logo menu while the settings file can't be read: what runs are the defaults, and where the
/// file is (Aroot leaves it alone, `Config::save`).
pub(super) fn config_notice() -> Vec<MenuItem> {
    vec![
        MenuItem::new("config.ini couldn’t be read; using defaults", 0).enabled(false),
        MenuItem::new("Show in File Explorer", CMD_SHOW_CONFIG),
        MenuItem::sep(),
    ]
}

impl App {
    pub(super) fn update_app_name(&mut self) -> bool {
        let fg = unsafe { GetForegroundWindow() };
        // A bar on every display: each names its own display's app (ADR-028).
        if !self.bars.is_empty() {
            return self.name_fronts(fg);
        }
        self.name_front(fg)
    }

    /// Name this bar after window `fg` and take its menus. true = the bar changed.
    pub(super) fn name_front(&mut self, fg: HWND) -> bool {
        if fg.is_invalid() || self.is_own(fg) || self.flyout_place(fg).is_some() || crate::system::properties::is_helper(sysinfo::window_pid(fg)) {
            return false;
        }
        let root = unsafe { GetAncestor(fg, GA_ROOTOWNER) };
        let root = if root.is_invalid() { fg } else { root };
        if !sysinfo::is_shell_window(root) && unsafe { !IsWindowVisible(root).as_bool() || sysinfo::is_cloaked(root) } {
            return false;
        }
        self.last_fg = root;
        let name = if sysinfo::is_shell_window(root) {
            "File Explorer".to_string()
        } else if sysinfo::is_game_pid(sysinfo::window_pid(root)) {
            // A running game: its exe name as people say it (the process is never opened).
            super::game_mode::pretty_game_name(&self.procs.name(sysinfo::window_pid(root)).unwrap_or_default())
        } else if let Some(i) = self.dock.find_by_hwnd(root) {
            self.dock.items[i].name.clone()
        } else {
            let pid = sysinfo::window_pid(root);
            let cfg = &self.cfg;
            let info = self.procs.info(pid, |n| cfg.protect(n));
            // A Store app's frame belongs to ApplicationFrameHost; its title is the app's name
            // ("Calculator", or "Photos - img.jpg": the app is the last part).
            let title = sysinfo::window_title(root);
            let store = info.name.eq_ignore_ascii_case("applicationframehost.exe");
            match &info.path {
                _ if store && !title.trim().is_empty() => title.rsplit(" - ").next().unwrap_or(&title).trim().to_string(),
                Some(p) => sysinfo::exe_display_name(p),
                None => sysinfo::file_stem(&info.name),
            }
        };
        let titles = self.update_menu_source();
        match &mut self.bar {
            Some(b) if b.app_name != name || titles => {
                b.app_name = name;
                true
            }
            _ => false,
        }
    }

    pub(super) fn app_name(&self) -> String {
        self.bar.as_ref().map(|b| b.app_name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Desktop".into())
    }

    /// The front app's dock item (its windows), if it has one.
    pub(super) fn front_item(&self) -> Option<usize> {
        self.dock.find_by_hwnd(self.last_fg)
    }

    /// The front app's program file (Store apps included: their exe inside WindowsApps).
    pub(super) fn front_exe(&mut self) -> Option<String> {
        if !crate::ui::dock::is_command_target(self.last_fg) {
            return None;
        }
        // A .lnk pin is only the app's shortcut: its real program file.
        if let Some(p) = self.front_item().and_then(|i| self.item_exe(i)) {
            return Some(p);
        }
        let pid = sysinfo::window_pid(self.last_fg);
        let cfg = &self.cfg;
        self.procs.info(pid, |n| cfg.protect(n)).path
    }

    /// The program file behind dock item `i` (path items only; Store apps have none): the
    /// running process's exe, else the target of a `.lnk` pin, else the path itself (an exe or
    /// a folder). Default pins are the taskbar's `.lnk` shortcuts, never the app's exe.
    pub(super) fn item_exe(&mut self, i: usize) -> Option<String> {
        let Launch::Path(p) = self.dock.items[i].launch.clone() else { return None };
        if !p.to_lowercase().ends_with(".lnk") {
            return Some(p);
        }
        // Store / web-app shortcuts resolve to an AUMID: their windows belong to a host process
        // (ApplicationFrameHost, the browser) that isn't the app.
        let target = sysinfo::resolve_lnk(&p).filter(|t| t.contains('\\'));
        let target = target?;
        if let Some(&h) = self.dock.items[i].windows.first() {
            let cfg = &self.cfg;
            let info = self.procs.info(sysinfo::window_pid(h), |n| cfg.protect(n));
            if let Some(run) = info.path.filter(|_| !info.name.eq_ignore_ascii_case("applicationframehost.exe")) {
                return Some(run);
            }
        }
        Some(target)
    }

    /// Program files whose own "run at login" entries belong to dock item `i`: the running exe
    /// and the shortcut's target (a launcher such as Update.exe may register itself).
    pub(super) fn login_exes(&mut self, i: usize) -> Vec<String> {
        let mut v: Vec<String> = self.item_exe(i).into_iter().collect();
        if let Launch::Path(p) = &self.dock.items[i].launch {
            if p.to_lowercase().ends_with(".lnk") {
                if let Some(t) = sysinfo::resolve_lnk(p).filter(|t| t.to_lowercase().ends_with(".exe")) {
                    if !v.iter().any(|e| e.eq_ignore_ascii_case(&t)) {
                        v.push(t);
                    }
                }
            }
        }
        v.retain(|e| e.to_lowercase().ends_with(".exe"));
        v
    }

    /// Our stand-in keystrokes can reach the front window: a real app window that doesn't run
    /// elevated (UIPI silently drops input from us into an elevated app). HIG B3.
    pub(super) fn keys_reach_front(&mut self) -> bool {
        if !crate::ui::dock::is_command_target(self.last_fg) {
            return false;
        }
        let pid = sysinfo::window_pid(self.last_fg);
        let cfg = &self.cfg;
        !self.procs.info(pid, |n| cfg.protect(n)).elevated
    }

    /// Dock settings as one flat list (logo menu > Dock ▸): one submenu level only (rule 26).
    pub(super) fn dock_settings_flat(&self) -> Vec<MenuItem> {
        let m = self.cfg.dock_mode;
        vec![
            MenuItem::header("Automatically Hide"),
            MenuItem::new("When Windows Overlap", CMD_MODE_SMART).checked(m == DockMode::Smart),
            MenuItem::new("Never", CMD_MODE_ALWAYS).checked(m == DockMode::Always),
            MenuItem::new("Always", CMD_MODE_AUTOHIDE).checked(m == DockMode::AutoHide),
            MenuItem::sep(),
            MenuItem::new(if self.cfg.magnification > 1.01 { "Turn Magnification Off" } else { "Turn Magnification On" }, CMD_TOGGLE_MAGNIFY),
            MenuItem::new(if self.cfg.window_previews { "Turn Window Previews Off" } else { "Turn Window Previews On" }, CMD_TOGGLE_PREVIEWS),
            MenuItem::sep(),
            MenuItem::header("Minimize Using"),
            MenuItem::new("Genie Effect", CMD_TOGGLE_GENIE).checked(self.cfg.genie),
            MenuItem::new("Scale Effect", CMD_SCALE_EFFECT).checked(!self.cfg.genie),
        ]
    }

    /// The empty-dock (divider) menu, D6.
    pub(super) fn dock_divider_items(&self) -> Vec<MenuItem> {
        let m = self.cfg.dock_mode;
        let t = self.cfg.glass_tint;
        vec![
            MenuItem::submenu(
                "Automatically Hide",
                vec![
                    MenuItem::new("When Windows Overlap", CMD_MODE_SMART).checked(m == DockMode::Smart),
                    MenuItem::new("Never", CMD_MODE_ALWAYS).checked(m == DockMode::Always),
                    MenuItem::new("Always", CMD_MODE_AUTOHIDE).checked(m == DockMode::AutoHide),
                ],
            ),
            MenuItem::new(if self.cfg.magnification > 1.01 { "Turn Magnification Off" } else { "Turn Magnification On" }, CMD_TOGGLE_MAGNIFY),
            MenuItem::new(if self.cfg.window_previews { "Turn Window Previews Off" } else { "Turn Window Previews On" }, CMD_TOGGLE_PREVIEWS),
            MenuItem::sep(),
            MenuItem::submenu(
                "Minimize Using",
                vec![
                    MenuItem::new("Genie Effect", CMD_TOGGLE_GENIE).checked(self.cfg.genie),
                    MenuItem::new("Scale Effect", CMD_SCALE_EFFECT).checked(!self.cfg.genie),
                ],
            ),
            MenuItem::submenu(
                "Glass",
                vec![
                    MenuItem::new("Ultra Clear", CMD_GLASS_CLEAR).checked(t < 0.1),
                    MenuItem::new("Clear", CMD_GLASS_NORMAL).checked((0.1..0.5).contains(&t)),
                    MenuItem::new("Tinted", CMD_GLASS_TINTED).checked(t >= 0.5),
                ],
            ),
            MenuItem::submenu(
                "Icon Shape",
                vec![
                    MenuItem::new("Original", CMD_SHAPE_ORIGINAL).checked(!self.cfg.squircle_icons),
                    MenuItem::new("Uniform", CMD_TOGGLE_SQUIRCLE).checked(self.cfg.squircle_icons),
                ],
            ),
            MenuItem::sep(),
            MenuItem::new("Dock Settings…", CMD_DOCK_SETTINGS),
        ]
    }

    /// The front app's windows, alphabetical, ✓ = the active one, ◆ = minimized (rule 15).
    pub(super) fn window_list(&self) -> Vec<MenuItem> {
        let Some(i) = self.front_item() else { return Vec::new() };
        let app = self.dock.items[i].name.clone();
        let mut v: Vec<(String, HWND)> = self.dock.items[i]
            .windows
            .iter()
            .map(|&h| {
                let t = sysinfo::window_title(h);
                (if t.trim().is_empty() { app.clone() } else { t }, h)
            })
            .collect();
        v.sort_by_key(|(t, _)| t.to_lowercase());
        v.into_iter()
            .map(|(t, h)| {
                let mark = if h == self.last_fg {
                    Mark::Check
                } else if unsafe { IsIconic(h).as_bool() } {
                    Mark::Diamond
                } else {
                    Mark::None
                };
                MenuItem::new(crate::ui::gfx::middle_ellipsis(&t, 60), CMD_WIN_BASE).data(h.0 as isize).mark(mark)
            })
            .collect()
    }

    /// Minimize `wins` for Hide / Hide Others and remember them for Show All.
    pub(super) fn hide_windows(&mut self, wins: Vec<HWND>) {
        self.amenu.hidden.retain(|&h| unsafe { IsWindow(Some(h)).as_bool() && IsIconic(h).as_bool() });
        for h in wins {
            if unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() } {
                shell::minimize_window(h);
                if !self.amenu.hidden.contains(&h) {
                    self.amenu.hidden.push(h);
                }
            }
        }
    }

    /// The desktop (File Explorer with no window) is in front.
    pub(super) fn front_is_desktop(&self) -> bool {
        sysinfo::is_desktop_class(&sysinfo::class_name(self.last_fg))
    }

    /// The program About *App* describes (File Explorer for the desktop).
    pub(super) fn about_exe(&mut self) -> Option<String> {
        if self.front_is_desktop() {
            let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
            return Some(format!("{dir}\\explorer.exe"));
        }
        self.front_exe()
    }

    /// Decide where the front app's menus come from (on a foreground change, cheap: no menu
    /// items are read) and put its titles in the bar. true = the titles changed.
    pub(super) fn update_menu_source(&mut self) -> bool {
        let h = self.last_fg;
        let class = sysinfo::class_name(h);
        // The app's own menu bar titles, read once per foreground change.
        let mut raw: Option<Vec<String>> = None;
        let src = if sysinfo::is_shell_window(h) {
            if sysinfo::is_desktop_class(&class) {
                MenuSrc::Profile(appmenus::Profile::Finder)
            } else {
                MenuSrc::Fallback
            }
        } else {
            let pid = sysinfo::window_pid(h);
            let cfg = &self.cfg;
            let exe = self.procs.info(pid, |n| cfg.protect(n)).name.to_lowercase();
            if exe.is_empty() || self.cfg.protect(&exe) || sysinfo::is_game_pid(pid) {
                // A game (or a process we may not look at): nothing of it is read.
                MenuSrc::Fallback
            } else {
                // `titles` is empty without a menu bar.
                let t = crate::system::winmenu::titles(h);
                if !t.is_empty() {
                    raw = Some(t);
                    MenuSrc::Mirror(h)
                } else {
                    appmenus::profile_for(&exe, &class).map(MenuSrc::Profile).unwrap_or(MenuSrc::Fallback)
                }
            }
        };
        self.amenu.src = src;
        let titles = match raw {
            Some(t) => appmenus::mirror_titles(t),
            None => self.front_set(None).titles(),
        };
        match &mut self.bar {
            Some(b) if b.titles != titles => {
                b.titles = titles;
                true
            }
            _ => false,
        }
    }

    /// What the front app can take right now (for its menu items' enabled states).
    pub(super) fn front_ctx(&mut self) -> appmenus::Ctx {
        appmenus::Ctx { keys: self.keys_reach_front(), desktop: self.front_is_desktop() }
    }

    /// The front app's menus, freshly built. `open` = the bar title being opened: a mirrored
    /// app prepares that menu first (WM_INITMENUPOPUP), as before its own menus open.
    pub(super) fn front_set(&mut self, open: Option<usize>) -> appmenus::Set {
        let ctx = self.front_ctx();
        let set = match self.amenu.src {
            MenuSrc::Mirror(h) if h == self.last_fg && crate::system::winmenu::menu_of(h).is_some() => {
                // Bar index -> position among the app's own titles (Window / Help were moved).
                let raw = crate::system::winmenu::titles(h);
                let init = open.and_then(|i| self.bar.as_ref()?.titles.get(i).cloned()).and_then(|t| {
                    raw.iter().position(|r| {
                        let r = r.to_lowercase();
                        match t.as_str() {
                            "Help" => r == "help" || r == "?",
                            "Window" => r == "window" || r == "windows",
                            _ => *r == t.to_lowercase(),
                        }
                    })
                });
                // A modal dialog disables the window: its menu commands wait (macOS dims them).
                let usable = ctx.keys && unsafe { IsWindowEnabled(h).as_bool() };
                appmenus::mirror_set(crate::system::winmenu::read(h, init), usable)
            }
            MenuSrc::Profile(p) => {
                let mut set = appmenus::profile_set(p, &ctx);
                // (The bar can be down over it: ADR-032.)
                if crate::system::fullscreen::window_fills(self.last_fg, &self.mon) {
                    appmenus::in_full_screen(&mut set);
                }
                set
            }
            _ => appmenus::fallback_set(&ctx),
        };
        // Keep the bar in step: a mirrored app can change its menu bar while in front.
        if open.is_some() {
            let titles = set.titles();
            if let Some(b) = &mut self.bar {
                if b.titles != titles {
                    b.titles = titles;
                    self.render_bar();
                }
            }
        }
        set
    }

    /// The bold app menu (D2), with the app's Settings… when it has a shortcut for it.
    pub(super) fn app_menu_items(&mut self) -> Vec<MenuItem> {
        let app = self.app_name();
        let win = crate::ui::dock::is_command_target(self.last_fg);
        let about = self.about_exe().is_some();
        let settings = match self.amenu.src {
            MenuSrc::Profile(p) => {
                let ctx = self.front_ctx();
                appmenus::profile_set(p, &ctx).settings
            }
            _ => None,
        };
        self.amenu.hidden.retain(|&h| unsafe { IsWindow(Some(h)).as_bool() && IsIconic(h).as_bool() });
        let show_all = !self.amenu.hidden.is_empty();
        app_menu(&app, about, win, settings, show_all)
    }

    /// aroot's Window menu (D4) with the app's own window items merged in.
    pub(super) fn window_menu(&mut self, extras: Vec<MenuItem>, list: bool) -> Vec<MenuItem> {
        let win = crate::ui::dock::is_command_target(self.last_fg);
        let keys = self.keys_reach_front();
        let bring = win && self.front_item().is_some();
        let mut v = window_menu(win, keys, bring, extras, if list { self.window_list() } else { Vec::new() });
        // An administrator app's window takes no Zoom from us, only the way back from it.
        if win && !keys && unsafe { !IsZoomed(self.last_fg).as_bool() } {
            v.iter_mut().filter(|m| m.cmd == CMD_ZOOM).for_each(|m| m.enabled = false);
        }
        // Mission Control after Bring All to Front, with its shortcut.
        if let Some(i) = v.iter().position(|m| m.cmd == CMD_BRING_ALL) {
            let mut mc = MenuItem::new("Mission Control", CMD_MISSION);
            if let Some(k) = crate::ui::mission::hotkey_label(&self.cfg.mission_hotkey) {
                mc = mc.key(&k);
            }
            v.insert(i + 1, mc);
            // A game on another display: its stats panel (ADR-026).
            if let Some(gs) = self.game_stats_item() {
                v.insert(i + 2, gs);
            }
        }
        v
    }

    pub(super) fn bar_menu_items(&mut self, seg: Seg) -> Vec<MenuItem> {
        match seg {
            Seg::Logo => {
                let recent = shell::recent_items(10);
                self.recent = recent.iter().map(|(_, p)| p.clone()).collect();
                let mut rec: Vec<MenuItem> = recent.into_iter().enumerate().map(|(k, (n, _))| MenuItem::new(n, CMD_RECENT).data(k as isize)).collect();
                if rec.is_empty() {
                    rec.push(MenuItem::new("No Recent Items", 0).enabled(false));
                }
                rec.push(MenuItem::sep());
                rec.push(MenuItem::new("Clear Menu", CMD_RECENT_CLEAR).enabled(!self.recent.is_empty()));
                let user = shell::user_display_name();
                let logout = if user.is_empty() { "Log Out…".to_string() } else { format!("Log Out {user}…") };
                let mut items = vec![
                    MenuItem::new("About This PC", CMD_ABOUT),
                    MenuItem::sep(),
                    MenuItem::new("System Settings…", CMD_SETTINGS),
                    // Store apps can't start without Explorer (shell mode, ADR-022).
                    MenuItem::new("Microsoft Store", CMD_STORE).enabled(!crate::shell::is_shell()),
                    MenuItem::sep(),
                    MenuItem::submenu("Recent Items", rec),
                    MenuItem::sep(),
                    // aroot's own window (Ctrl+Shift+Esc is Task Manager's key: it sits on the Alt item).
                    MenuItem::new("Force Quit…", CMD_FORCE_QUIT).alt(MenuItem::new("Task Manager", CMD_TASKMGR).key("Ctrl+Shift+Esc")),
                    MenuItem::sep(),
                    MenuItem::new("Sleep", CMD_SLEEP),
                    MenuItem::new("Restart…", CMD_RESTART),
                    MenuItem::new("Shut Down…", CMD_SHUTDOWN),
                    MenuItem::sep(),
                    MenuItem::new("Lock Screen", CMD_LOCK).key("Win+L"),
                    MenuItem::new(logout, CMD_LOGOFF),
                    MenuItem::sep(),
                ];
                if self.cfg.is_unreadable() {
                    items.extend(config_notice());
                }
                items.extend([
                    MenuItem::submenu("Dock", self.dock_settings_flat()),
                    MenuItem::new("About Aroot", CMD_ABOUT_AROOT).alt(MenuItem::new("Show Welcome…", CMD_WELCOME)),
                    MenuItem::new("Aroot Settings…", CMD_EDIT_CONFIG).alt(MenuItem::new("Reload Aroot", CMD_RELOAD)),
                    MenuItem::new("Open Aroot at Login", CMD_AUTOSTART).checked(shell::autostart_enabled()),
                ]);
                // Quit Aroot (shell mode: also Restart with Explorer…, ADR-022).
                items.extend(self.shell_logo_items());
                items
            }
            Seg::App => self.app_menu_items(),
            Seg::Menu(i) => {
                let set = self.front_set(Some(i as usize));
                let Some(m) = set.menus.get(i as usize) else { return Vec::new() };
                match m.role {
                    Role::Menu => m.items.clone(),
                    Role::Window => self.window_menu(m.items.clone(), true),
                    Role::Help => {
                        // HIG A8: the search field finds every item of the app's menus.
                        let mut all = vec![(self.app_name(), self.app_menu_items())];
                        for m in &set.menus {
                            let items = if m.role == Role::Window { self.window_menu(m.items.clone(), false) } else { m.items.clone() };
                            all.push((m.title.clone(), items));
                        }
                        vec![MenuItem::search_field(appmenus::search_pool(&all), m.items.clone())]
                    }
                }
            }
            _ => Vec::new(),
        }
    }

    /// Bar segment of a CLI menu code (main.rs `--menu`, `--menu-test`): file/edit/view are
    /// the first three app menus, window/help the last two, menu<N> (40+N) any of them.
    #[cfg(aroot_dev)]
    pub(super) fn bar_seg_for_code(&self, k: usize) -> Option<Seg> {
        let n = self.bar.as_ref().map(|b| b.titles.len()).unwrap_or(0);
        let menu = |i: usize| (i < n).then_some(Seg::Menu(i as u8));
        match k {
            0 => Some(Seg::Logo),
            1 => Some(Seg::App),
            2..=4 => menu(k - 2),
            5 => n.checked_sub(2).and_then(menu),
            6 => n.checked_sub(1).and_then(menu),
            8 | 9 => Some(Seg::Extra((k - 8) as u8)),
            10 => Some(Seg::TrayMore),
            40..=59 => menu(k - 40),
            _ => None,
        }
    }

    pub(super) fn extra_menu(&mut self, i: usize) -> Vec<MenuItem> {
        let kind = self.bar.as_ref().and_then(|b| b.extras.get(i)).map(|e| e.kind);
        // Building the menu re-reads workflow.ini when it changed: the extras may follow.
        self.extras_dirty = true;
        kind.map(|k| self.wf.menu(k)).unwrap_or_default()
    }

    /// Replace the open menu or status panel of the bar with the one of `seg` (sliding along the
    /// bar, clicking the next item, Left/Right keys). The old one goes at once; the new one always
    /// comes in the same way (a quick fade), whichever kind each of them is.
    pub(super) fn switch_bar_item(&mut self, seg: Seg) {
        // The new one opens first and takes the focus while we still have it; only then the
        // old one goes. Hiding the old one first hands the focus to another app, and the new
        // one would close again at once (its focus watch).
        let menu_open = self.menu.is_open();
        let panel_open = self.panel.open;
        if seg.is_menu() {
            // Menu -> menu reuses the open menu window; a panel starts closing in there.
            self.menu.switching = true;
            self.open_bar_menu(seg);
            if panel_open {
                self.panel.finish_close();
            }
        } else if panel_kind(seg).is_some() {
            // Panel -> panel reuses the open panel window.
            self.panel.switching = true;
            self.open_panel(seg);
            if menu_open {
                self.menu.hide_now();
                self.menu_ctx = None;
                if let Some(b) = &mut self.bar {
                    b.active = Some(seg);
                }
                self.render_bar();
            }
        }
    }

    /// Screen x for a menu under a bar title: its labels line up with the title's text.
    pub(super) fn bar_menu_x(&self, seg: Seg) -> i32 {
        let Some(bar) = &self.bar else { return self.mon.left };
        let s = self.scale;
        bar.seg_screen_x(seg) + (10.0 * s) as i32 - self.menu.label_inset(s) as i32 - (5.0 * s) as i32
    }

    /// Screen y of a menu under the bar.
    pub(super) fn bar_menu_y(&self) -> i32 {
        self.bar.as_ref().map(|b| b.y + b.h + (2.0 * self.scale) as i32).unwrap_or(self.mon.top)
    }

    /// The menu of a bar item.
    pub(super) fn bar_seg_items(&mut self, seg: Seg) -> Vec<MenuItem> {
        match seg {
            Seg::Extra(i) => self.extra_menu(i as usize),
            Seg::TrayMore => self.tray_menu_items(),
            Seg::Live => self.live.items(),
            // (Its right click; the left one opens the calendar.)
            Seg::Clock => self.live.clock_items(),
            s => self.bar_menu_items(s),
        }
    }

    /// Show a menu for the user (never a `--menu-test` dry run).
    pub(super) fn show_menu(&mut self, items: Vec<MenuItem>, anchor: (i32, i32), up: bool, center: bool) {
        self.test_dry = false;
        // On the anchor's monitor at its scale (Dock menus while the Dock is on another one).
        let (mon, s) = if self.dock_away.or(self.dock_own).is_some() { self.space_at(anchor) } else { (self.mon, self.scale) };
        self.pour_menu(up.then_some(anchor.0));
        self.menu.show(&self.gfx, &self.pal, items, anchor, up, center, mon, s);
        self.start_anim();
    }

    pub(super) fn open_bar_menu(&mut self, seg: Seg) {
        if self.game_mode || self.bar.is_none() {
            return;
        }
        let t0 = Instant::now();
        self.claim_bar(seg);
        self.close_panel(false);
        let items = self.bar_seg_items(seg);
        crate::ui::motion::prof_note(&format!("menu {seg:?} items"), t0);
        let (x, y) = (self.bar_menu_x(seg), self.bar_menu_y());
        self.bar_opens(seg);
        self.menu_ctx = Some(MenuCtx::Bar(seg));
        self.show_menu(items, (x, y), false, false);
        self.render_bar();
        crate::ui::motion::prof_note(&format!("menu {seg:?} open"), t0);
    }

    /// The menu of a dock icon (D5) or of the empty dock (D6).
    pub(super) fn dock_menu(&mut self, x: f32, y: f32) {
        if self.game_mode {
            return;
        }
        let (items, anchor, ctx) = self.dock_menu_spec(x, y);
        self.menu_ctx = Some(ctx);
        self.show_menu(items, anchor, true, true);
    }

    pub(super) fn dock_menu_spec(&mut self, x: f32, y: f32) -> (Vec<MenuItem>, (i32, i32), MenuCtx) {
        let gap = (10.0 * self.dock_space().1) as i32;
        match self.dock.item_at(x, y) {
            Some(i) => {
                let stack = match &self.dock.items[i].launch {
                    Launch::Path(p) if self.is_stack(i) => Some(p.clone()),
                    _ => None,
                };
                let login = match (&stack, &self.dock.items[i].launch) {
                    (None, Launch::Path(_) | Launch::Aumid(_)) => {
                        let exes = self.login_exes(i);
                        Some(shell::login_item_enabled(&self.dock.items[i].name, &exes))
                    }
                    _ => None,
                };
                let recents = if stack.is_none() { self.jump_items(i) } else { Vec::new() };
                let play_on = self.play_on_item(i);
                let it = &self.dock.items[i];
                let mut v = Vec::new();
                if it.kind == Kind::Trash {
                    v.push(MenuItem::new("Open", CMD_LAUNCH));
                    // Nothing to empty: left out (the icon shows the state, kept current off-thread).
                    if it.icon_src != icons::TRASH_EMPTY {
                        v.push(MenuItem::sep());
                        v.push(MenuItem::new("Empty Trash…", CMD_EMPTY_TRASH));
                    }
                } else if let Some(dir) = stack {
                    // A folder (stack): its own menu, never the app items (macOS).
                    self.stack.dir = dir;
                    v.push(MenuItem::new(format!("Open “{}”", it.name), CMD_STACK_FOLDER));
                    v.push(MenuItem::new("Show in File Explorer", CMD_SHOW_IN_EXPLORER));
                    v.push(MenuItem::sep());
                    v.push(MenuItem::submenu("Options", vec![MenuItem::new("Remove from Dock", CMD_TOGGLE_PIN)]));
                } else {
                    let running = !it.windows.is_empty();
                    let launchable = !matches!(it.launch, Launch::None);
                    v.extend(self.item_windows(i));
                    // No "New Window": re-running the exe only brings a single-instance app forward
                    // (middle click still starts another instance where the app allows it).
                    if running {
                        v.push(MenuItem::sep());
                    }
                    // Then the app's recent documents (its Jump List, HIG rule 37).
                    if !recents.is_empty() {
                        v.extend(recents);
                        v.push(MenuItem::sep());
                    }
                    // Items that don't apply are left out, not dimmed (context menu rule).
                    let mut opts = Vec::new();
                    if it.pin_spec().is_some() {
                        opts.push(MenuItem::new("Keep in Dock", CMD_TOGGLE_PIN).checked(it.kind == Kind::Pinned));
                    }
                    if let Some(on) = login.filter(|_| launchable) {
                        opts.push(MenuItem::new("Open at Login", CMD_LOGIN_ITEM).checked(on));
                    }
                    if matches!(it.launch, Launch::Path(_)) {
                        opts.push(MenuItem::new("Show in File Explorer", CMD_SHOW_IN_EXPLORER));
                    }
                    if !opts.is_empty() {
                        v.push(MenuItem::submenu("Options", opts));
                    }
                    v.extend(play_on);
                    if running {
                        v.push(MenuItem::sep());
                        v.push(MenuItem::new("Show All Windows", CMD_SHOW_APP_WINDOWS).enabled(!self.staged()));
                        v.push(MenuItem::new("Hide", CMD_HIDE_ITEM).alt(MenuItem::new("Hide Others", CMD_HIDE_OTHERS_ITEM)));
                        v.push(MenuItem::new("Quit", CMD_CLOSE_ALL));
                    } else if launchable {
                        v.push(MenuItem::sep());
                        v.push(MenuItem::new("Open", CMD_LAUNCH));
                    }
                }
                let (ax, ay) = self.dock.item_anchor(i);
                (v, (ax, ay - gap), MenuCtx::Item(it.key.clone()))
            }
            None => {
                let mut p = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut p);
                }
                (self.dock_divider_items(), (p.x, self.dock.top_screen() - gap), MenuCtx::DockBg)
            }
        }
    }

    /// Dock item `i`'s open windows, alphabetical (✓ active, ◆ minimized). The menu carries each
    /// window's HWND: a rescan while it is open can't activate the wrong window.
    pub(super) fn item_windows(&self, i: usize) -> Vec<MenuItem> {
        let it = &self.dock.items[i];
        let mut wins: Vec<(String, HWND)> = it
            .windows
            .iter()
            .map(|&h| {
                let t = sysinfo::window_title(h);
                (if t.trim().is_empty() { it.name.clone() } else { t }, h)
            })
            .collect();
        wins.sort_by_key(|(t, _)| t.to_lowercase());
        let fg = unsafe { GetForegroundWindow() };
        let fg_root = unsafe { GetAncestor(fg, GA_ROOTOWNER) };
        wins.into_iter()
            .map(|(t, h)| {
                let mark = if h == fg || h == fg_root || (h == self.last_fg && self.is_own(fg)) {
                    Mark::Check
                } else if unsafe { IsIconic(h).as_bool() } {
                    Mark::Diamond
                } else {
                    Mark::None
                };
                MenuItem::new(crate::ui::gfx::middle_ellipsis(&t, 56), CMD_WIN_BASE).data(h.0 as isize).mark(mark)
            })
            .collect()
    }

    pub(super) fn close_menu(&mut self, restore_focus: bool) {
        self.test_dry = false;
        // A menu opened from the Dock's keyboard focus that ends any other way than Esc (a pick,
        // a click elsewhere) ends that focus too: the Dock lost the activation to the menu while
        // it was opening, so no `WM_ACTIVATE` will (Esc: see `menu_event`).
        if self.dock_kbd_menu.take().is_some() {
            self.dock_keyboard(false);
        }
        if !self.menu.is_open() {
            return;
        }
        if self.game_mode {
            self.menu.hide_now();
        } else {
            // macOS: the menu fades out (after the chosen row blinked), a Dock menu flows back.
            self.pour_menu_back();
            self.menu.close();
        }
        self.menu_ctx = None;
        self.bar_closes();
        if restore_focus {
            self.restore_focus();
        }
        self.dock.sync_mouse();
        self.update_dock_visibility();
        self.arm_conceal(450);
        self.start_anim();
        self.render_bar();
    }

    pub(super) fn restore_focus(&mut self) {
        unsafe {
            let fg = GetForegroundWindow();
            if (fg.is_invalid() || self.is_own(fg)) && !self.last_fg.is_invalid() && IsWindow(Some(self.last_fg)).as_bool() {
                self.activate(self.last_fg);
            }
        }
    }

    pub(super) fn menu_event(&mut self, ev: MenuEvent) {
        match ev {
            MenuEvent::None => {}
            MenuEvent::Pick { cmd, data, secondary } => self.finish_pick(cmd, data, secondary),
            MenuEvent::Close => match self.dock_kbd_menu.take() {
                // Esc in an item menu opened from the dock's keyboard focus: back to the dock.
                Some(i) => {
                    self.close_menu(false);
                    self.dock.kbd = None;
                    self.dock_keyboard(true);
                    if !self.dock.items.is_empty() {
                        self.dock.kbd = Some(i.min(self.dock.items.len() - 1));
                        self.render_dock();
                    }
                }
                None => self.close_menu(true),
            },
            // (On the bar the menu hangs under.)
            MenuEvent::Switch(_) if self.bar_at.is_none() && self.open_bar() != 0 => {
                let k = self.open_bar();
                return self.with_bar(k, |a| a.menu_event(ev));
            }
            MenuEvent::Switch(d) => {
                if let Some(MenuCtx::Bar(cur)) = self.menu_ctx.clone() {
                    // Only titles that are laid out (no app name / dropped titles on narrow screens).
                    let n = self.bar.as_ref().map(|b| b.titles.len().min(u8::MAX as usize)).unwrap_or(0) as u8;
                    let order: Vec<Seg> = [Seg::Logo, Seg::App]
                        .into_iter()
                        .chain((0..n).map(Seg::Menu))
                        .filter(|s| *s == cur || self.bar.as_ref().map(|b| b.has_seg(*s)).unwrap_or(false))
                        .collect();
                    if let Some(i) = order.iter().position(|s| *s == cur) {
                        let next = order[(i as i32 + d).rem_euclid(order.len() as i32) as usize];
                        self.switch_bar_item(next);
                        // Keyboard users land on the first item, like macOS.
                        self.menu.on_key(&self.gfx, &self.pal, VK_HOME);
                    }
                }
            }
        }
        if self.menu.animating() {
            self.start_anim();
        }
    }

    pub(super) fn popup_mouse(&mut self, which: Which, msg: u32, x: f32, y: f32) {
        let ev = self.menu.on_mouse(&self.gfx, &self.pal, which, msg, x, y);
        self.menu_event(ev);
    }

    pub(super) fn popup_key(&mut self, vk: u16) {
        let ev = self.menu.on_key(&self.gfx, &self.pal, VIRTUAL_KEY(vk));
        self.menu_event(ev);
    }

    /// A row was chosen (and has blinked): run it.
    pub(super) fn finish_pick(&mut self, cmd: u32, data: isize, secondary: bool) {
        if self.test_dry {
            self.test_dry = false;
            log(&format!("menu-test: PICK cmd={cmd} data={data} secondary={secondary}"));
            self.menu.hide_now();
            self.menu_ctx = None;
            return;
        }
        if cmd >= crate::features::CMD_BASE {
            // Close first (without handing the focus back): a terminal it opens keeps the front.
            self.close_menu(false);
            let acts = self.wf.command(cmd, data);
            self.apply_wf(acts);
            return;
        }
        let ctx = self.menu_ctx.clone().unwrap_or(MenuCtx::DockBg);
        // Commands for the front app (keystrokes, window commands) give it the focus back first;
        // commands that open something leave the foreground to what they open.
        let opens = matches!(
            cmd,
            CMD_LAUNCH
                | CMD_RECENT
                | CMD_JUMP
                | CMD_STACK_OPEN
                | CMD_STACK_FOLDER
                | CMD_SHOW_IN_EXPLORER
                | CMD_APP_ABOUT
                | CMD_ABOUT
                | CMD_ABOUT_AROOT
                | CMD_SETTINGS
                | CMD_STORE
                | CMD_TASKMGR
                | CMD_FORCE_QUIT
                | CMD_EDIT_CONFIG
                | CMD_DOCK_SETTINGS
                | CMD_EDIT_CONFIG_FILE
                | CMD_TRAY_CLICK
                | CMD_TRAY_MENU
                | CMD_TRAY_SETTINGS
                | CMD_RESTART
                | CMD_SHUTDOWN
                | CMD_LOGOFF
                | CMD_EMPTY_TRASH
                | CMD_SHOW_APP_WINDOWS
                | CMD_MISSION
                | super::desk_glue::CMD_DESK_OPTIONS
                | CMD_WIN_BASE
                | appmenus::CMD_APP_OPEN
        );
        self.close_menu(!opens);
        if cmd == CMD_WIN_BASE && data != 0 {
            // A window entry: activate exactly the window it was built for.
            let h = HWND(data as *mut _);
            if unsafe { IsWindow(Some(h)).as_bool() } {
                self.bring_forward(h);
            }
            return;
        }
        if cmd == CMD_TRAY_CLICK || cmd == CMD_TRAY_MENU {
            let mut p = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut p);
            }
            crate::system::tray::click(data as u64, secondary || cmd == CMD_TRAY_MENU, p);
            return;
        }
        self.command(cmd, data, &ctx);
    }
}
