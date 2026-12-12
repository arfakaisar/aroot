//! The Settings window and applying its changes; config reload.

use super::*;

impl App {
    pub(super) fn open_settings(&mut self, pane: crate::ui::settings::Pane) {
        if self.game_mode {
            return;
        }
        if let Some(st) = &mut self.settings {
            st.pane = pane;
            self.refresh_settings(false);
            let h = self.settings.as_ref().map(|s| s.hwnd).unwrap_or_default();
            self.activate(h);
            return;
        }
        match crate::ui::settings::Settings::open(&self.gfx, pane, self.mon, self.scale, self.pal.dark) {
            Ok(st) => {
                let h = st.hwnd;
                self.settings = Some(st);
                self.refresh_settings(true);
                unsafe {
                    let _ = ShowWindow(h, SW_SHOWNORMAL);
                }
                self.activate(h);
            }
            Err(e) => log(&format!("settings window: {e}")),
        }
    }

    /// The Settings window got WM_DPICHANGED (moved to a monitor of another scale, or the scale
    /// changed): a new window at that scale, on the same pane, takes its place at the suggested
    /// position. The new window's own WM_DPICHANGED on that move comes in during this call and
    /// goes to DefWindowProc (re-entrant), so it is not rebuilt twice.
    pub(super) fn settings_dpi_changed(&mut self, dpi: u32, at: RECT) {
        let Some(pane) = self.settings.as_ref().map(|s| s.pane) else { return };
        if self.game_mode || dpi == 0 {
            return;
        }
        match crate::ui::settings::Settings::open(&self.gfx, pane, self.mon, dpi as f32 / 96.0, self.pal.dark) {
            Ok(st) => {
                let h = st.hwnd;
                let old = self.settings.replace(st);
                self.refresh_settings(false);
                unsafe {
                    let _ = SetWindowPos(h, None, at.left, at.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    let _ = ShowWindow(h, SW_SHOWNORMAL);
                }
                self.activate(h);
                if let Some(mut old) = old {
                    old.close();
                }
            }
            Err(e) => log(&format!("settings window: {e}")),
        }
    }

    pub(super) fn close_settings(&mut self) {
        // A slider step still waiting for its frame: the window is going.
        if let Some(a) = self.pending_setting.take() {
            if !self.game_mode {
                self.apply_setting(a, false);
            }
        }
        if let Some(mut st) = self.settings.take() {
            st.close();
        }
    }

    pub(super) fn refresh_settings(&mut self, center: bool) {
        let extra = crate::ui::settings::Extra { autostart: shell::autostart_enabled() };
        let dark = self.pal.dark;
        if let Some(st) = &mut self.settings {
            unsafe {
                let d: BOOL = dark.into();
                let _ = DwmSetWindowAttribute(st.hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &d as *const _ as *const _, 4);
            }
            st.refresh(&self.gfx, &self.cfg, &extra, self.mon, center);
        }
    }

    pub(super) fn settings_outcome(&mut self, out: crate::ui::settings::Outcome) {
        use crate::ui::settings::Outcome;
        match out {
            Outcome::None => {}
            Outcome::Close => self.close_settings(),
            Outcome::Pane => self.refresh_settings(false),
            // A slider being dragged: only its latest value counts, applied on the next frame.
            Outcome::Set(a, false) => {
                self.pending_setting = Some(a);
                self.start_anim();
            }
            Outcome::Set(a, true) => {
                self.pending_setting = None;
                self.apply_setting(a, true);
                self.refresh_settings(false);
            }
        }
    }

    /// One Settings control changed. Everything applies at once (no OK/Apply, HIG).
    pub(super) fn apply_setting(&mut self, a: crate::ui::settings::Act, fin: bool) {
        use crate::config::{Accent, Theme, Tri};
        use crate::ui::settings::Act;
        match a {
            Act::Theme(k) => {
                self.cfg.theme = [Theme::Auto, Theme::Light, Theme::Dark][k.min(2) as usize];
                self.save_cfg();
                self.apply_palette();
            }
            Act::Accent(k) => {
                self.cfg.accent = [Accent::Auto, Accent::System, Accent::Blue][k.min(2) as usize];
                self.save_cfg();
                self.apply_palette();
            }
            Act::Glass(v) => {
                self.cfg.glass_tint = (v * 100.0).round() / 100.0;
                if fin {
                    self.save_cfg();
                }
                self.palette_drag = !fin;
                self.apply_palette();
                self.palette_drag = false;
            }
            Act::ReduceMotion(k) => {
                self.cfg.reduce_motion = [Tri::Auto, Tri::On, Tri::Off][k.min(2) as usize];
                self.save_cfg();
                self.apply_palette();
            }
            Act::Autostart => shell::set_autostart(!shell::autostart_enabled()),
            Act::HideTaskbar => {
                self.cfg.hide_taskbar = !self.cfg.hide_taskbar;
                self.save_cfg();
                if self.cfg.hide_taskbar {
                    shell::hide_taskbar();
                } else {
                    shell::restore_taskbar();
                }
                self.sync_tray_host();
                self.refresh_tray();
                self.render_bar();
            }
            Act::TrayHost => {
                self.cfg.tray_host = !self.cfg.tray_host;
                self.save_cfg();
                self.sync_tray_host();
                self.refresh_tray();
                self.render_bar();
            }
            Act::IconSize(v) => {
                self.cfg.icon_size = v.round();
                self.relayout_dock();
                self.render_dock();
                self.start_anim();
                if fin {
                    self.save_cfg();
                    self.set_appbar_positions();
                }
            }
            Act::MagOn => self.toggle_magnification(),
            Act::Mag(v) => {
                self.cfg.magnification = (v * 100.0).round() / 100.0;
                self.last_mag = self.cfg.magnification;
                self.relayout_dock();
                self.render_dock();
                if fin {
                    self.save_cfg();
                }
            }
            Act::DockMode(k) => {
                let cmd = [CMD_MODE_SMART, CMD_MODE_ALWAYS, CMD_MODE_AUTOHIDE][k.min(2) as usize];
                self.command(cmd, 0, &MenuCtx::DockBg);
            }
            Act::Reveal(v) => {
                self.cfg.reveal_delay_ms = v.clamp(0.0, 2000.0) as u32;
                if fin {
                    self.save_cfg();
                }
            }
            Act::Minimize(k) => self.command(if k == 0 { CMD_TOGGLE_GENIE } else { CMD_SCALE_EFFECT }, 0, &MenuCtx::DockBg),
            Act::Previews => self.command(CMD_TOGGLE_PREVIEWS, 0, &MenuCtx::DockBg),
            Act::Squircle(k) => {
                self.cfg.squircle_icons = k == 1;
                self.save_and_apply();
            }
            Act::MenuBar => {
                self.cfg.menubar = !self.cfg.menubar;
                self.save_cfg();
                // The menu bar's windows are built once at startup: a fresh instance takes over.
                self.restart();
            }
            Act::BarSize(k) => {
                self.cfg.menubar_height = [22.0, 24.0, 28.0][k.min(2) as usize];
                self.save_cfg();
                self.layout_all();
                self.update_wallpaper_tone();
                self.render_all();
            }
            Act::BarMatch => {
                self.cfg.menubar_match = !self.cfg.menubar_match;
                self.save_cfg();
                self.retarget_location_hook();
                self.bar_fill(true);
            }
            Act::BarGlass => {
                self.cfg.menubar_glass = !self.cfg.menubar_glass;
                self.save_cfg();
                self.layout_all();
                self.show_all(!self.game_mode);
                self.update_wallpaper_tone();
                self.render_bar();
            }
            Act::BatteryPct => {
                self.cfg.battery_percent = !self.cfg.battery_percent;
                self.save_cfg();
                if let Some(b) = &mut self.bar {
                    b.show_percent = self.cfg.battery_percent;
                }
                self.render_bar();
            }
            Act::Widgets => self.desk_toggle_all(),
            Act::Widget(k) => self.desk_toggle(k),
            Act::RemoveGame(i) => {
                if i < self.cfg.games.len() {
                    self.cfg.games.remove(i);
                    self.save_cfg();
                    self.game_listed = None;
                }
            }
            Act::AddGame => self.add_game_menu(),
            Act::EditConfig => {
                // The file opens with every change in it.
                self.flush_cfg();
                defer(|| global_command(CMD_EDIT_CONFIG_FILE));
            }
            Act::EditWorkflow => defer(|| {
                crate::features::settings::ensure_file();
                shell::shell_open(&crate::features::settings::path().to_string_lossy(), None);
            }),
            Act::OpenFolder => {
                let d = crate::config::dir().to_string_lossy().into_owned();
                defer(move || {
                    shell::shell_open(&d, None);
                });
            }
        }
    }

    /// Settings > Games > Add Running App…: exe names of running apps with a window, from the
    /// Toolhelp snapshot (names only: a game is never opened, Safety rule 3).
    pub(super) fn add_game_menu(&mut self) {
        let Some(anchor) = self.settings.as_ref().and_then(|s| s.add_chip_screen()) else { return };
        let mut names: Vec<String> = Vec::new();
        self.procs.begin_pass();
        for h in sysinfo::enum_app_windows() {
            if let Some(n) = self.procs.name(sysinfo::window_pid(h)) {
                let n = n.to_lowercase();
                if !names.contains(&n) && !self.cfg.games.contains(&n) && n != "explorer.exe" && n != "applicationframehost.exe" {
                    names.push(n);
                }
            }
        }
        names.sort();
        let mut items: Vec<MenuItem> = names.iter().enumerate().map(|(k, n)| MenuItem::new(n.clone(), CMD_ADD_GAME).data(k as isize)).collect();
        if items.is_empty() {
            items.push(MenuItem::new("No Other Running Apps", 0).enabled(false));
        }
        self.game_candidates = names;
        self.menu_ctx = Some(MenuCtx::DockBg);
        self.show_menu(items, (anchor.x, anchor.y), false, false);
    }

    /// Hand over to a fresh instance (settings that are built once at startup). true = quitting.
    pub(super) fn restart(&mut self) -> bool {
        // The new instance reads config.ini: nothing may still be waiting to be written.
        self.flush_cfg();
        if let Ok(exe) = std::env::current_exe() {
            if std::process::Command::new(exe).arg("--restarted").spawn().is_ok() {
                log("restarting for a setting that needs it");
                self.command(CMD_QUIT, 0, &MenuCtx::DockBg);
                return true;
            }
        }
        false
    }

    pub(super) fn reload_config(&mut self) {
        let old_hide = self.cfg.hide_taskbar;
        let old_eco = self.cfg.eco_mode;
        let old_genie = self.cfg.genie;
        let old_menubar = self.cfg.menubar;
        let old_liquid = (self.cfg.liquid_glass, self.cfg.liquid_fps);
        self.game_listed = None;
        // Changes of the last moment are on disk before the file is read again.
        self.flush_cfg();
        let new_cfg = Config::load();
        if new_cfg.is_unreadable() {
            // Defaults are not the user's settings: applying them could restart for the menu
            // bar, toggle the taskbar or replace the pins. Keep what we have.
            log("reload: config.ini unreadable, keeping the current settings");
            return;
        }
        if self.cfg.is_unreadable() {
            // Processes seen while the game list was unknown were never opened (name only):
            // query them again now that it is known.
            self.procs = ProcCache::default();
        }
        self.cfg = new_cfg;
        if self.cfg.menubar != old_menubar {
            // The menu bar's windows, appbar and notifications are built once at startup:
            // hand over to a fresh instance instead of rebuilding everything in place.
            if self.restart() {
                return;
            }
        }
        set_frame_period(self.cfg.max_fps);
        if self.cfg.genie != old_genie {
            self.apply_genie_setting();
        }
        if (self.cfg.liquid_glass, self.cfg.liquid_fps) != old_liquid {
            // Liquid Glass switched or a new frame cap: a new renderer (or none), fresh glass.
            self.start_liquid();
            self.recover_glass();
        }
        if self.cfg.hide_taskbar && !old_hide {
            shell::hide_taskbar();
        } else if !self.cfg.hide_taskbar && old_hide {
            shell::restore_taskbar();
        }
        self.sync_tray_host();
        self.refresh_tray();
        if self.cfg.eco_mode != old_eco {
            shell::set_eco_mode(self.cfg.eco_mode);
        }
        if let Some(b) = &mut self.bar {
            b.show_percent = self.cfg.battery_percent;
        }
        self.dock.squircle = self.cfg.squircle_icons;
        self.dock.set_pins(&self.cfg.pins);
        // Look at the pinned folders again (one may have been created or removed).
        self.folders.clear();
        self.sync_folders();
        self.layout_all();
        self.show_all(!self.game_mode);
        self.dock_bg_visible = true;
        self.rescan();
        self.apply_palette();
        self.apply_dock_mode();
        // spotlight_hotkey may have changed.
        self.register_hotkeys(!self.game_mode);
    }

    pub(super) fn save_and_apply(&mut self) {
        self.save_cfg();
        self.dock.squircle = self.cfg.squircle_icons;
        self.relayout_dock();
        self.apply_palette();
        self.set_appbar_positions();
    }

    /// Magnification on/off (menu, Settings): back to the size it had when switched on again.
    pub(super) fn toggle_magnification(&mut self) {
        if self.cfg.magnification > 1.01 {
            self.last_mag = self.cfg.magnification;
            self.cfg.magnification = 1.0;
        } else {
            self.cfg.magnification = self.last_mag.max(1.2);
        }
        self.save_and_apply();
    }
}
