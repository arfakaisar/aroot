//! System Settings: opening and closing it, what each pane reads and watches while it is open,
//! applying its changes; config reload.

use super::*;
use crate::system::{controls, devices, display, prefs};
use crate::ui::settings::{Act, Pane};

impl App {
    pub(super) fn open_settings(&mut self, pane: Pane) {
        if self.game_mode {
            return;
        }
        if let Some(st) = &mut self.settings {
            if let Some(old) = st.go(pane, true) {
                self.settings_leave(old);
                self.settings_enter();
            }
            self.refresh_settings(false);
            let h = self.settings.as_ref().map(|s| s.hwnd).unwrap_or_default();
            self.activate(h);
            return;
        }
        // On the display in use, never over a game (as Spotlight).
        let (mon, s) = self.spotlight_space();
        match crate::ui::settings::Settings::open_on(&self.gfx, pane, s, mon) {
            Ok(st) => {
                let h = st.hwnd;
                self.settings = Some(st);
                self.settings_enter();
                self.refresh_settings(true);
                unsafe {
                    let _ = ShowWindow(h, SW_SHOWNORMAL);
                }
                self.activate(h);
            }
            Err(e) => log(&format!("settings window: {e}")),
        }
    }

    /// The Settings window got WM_DPICHANGED (dragged to a display of another scale, or the
    /// scale changed): the same window takes that scale at the suggested position, so nothing
    /// the user was doing is lost. The size it gets here may send another WM_DPICHANGED; that
    /// one comes in during this call and is forgotten at its end (`missed::settings_placed`).
    pub(super) fn settings_dpi_changed(&mut self, dpi: u32, at: RECT) {
        if self.game_mode || dpi == 0 {
            return;
        }
        let mon = crate::ui::textsize::monitor_at(POINT { x: (at.left + at.right) / 2, y: (at.top + at.bottom) / 2 });
        // Dragged by its title bar: the pointer stays on it.
        let mut p = POINT::default();
        let held = unsafe { GetKeyState(VK_LBUTTON.0 as i32) < 0 && GetCursorPos(&mut p).is_ok() };
        self.settings_rescale(dpi as f32 / 96.0, mon, at, held.then_some(p));
    }

    /// Windows' text size changed while Settings is open: the window takes the new size where
    /// it is, back inside its display.
    pub(super) fn settings_text_size(&mut self) {
        let Some(h) = self.settings.as_ref().map(|s| s.hwnd) else { return };
        let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(h) };
        let mut r = RECT::default();
        if self.game_mode || dpi == 0 || unsafe { GetWindowRect(h, &mut r) }.is_err() {
            return;
        }
        let mon = crate::ui::textsize::monitor_of(h);
        self.settings_rescale(dpi as f32 / 96.0, mon, r, None);
        unsafe {
            if GetWindowRect(h, &mut r).is_ok() {
                let x = r.left.min(mon.right - (r.right - r.left)).max(mon.left);
                let y = r.top.min(mon.bottom - (r.bottom - r.top)).max(mon.top);
                if (x, y) != (r.left, r.top) {
                    let _ = SetWindowPos(h, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                }
            }
        }
    }

    fn settings_rescale(&mut self, s: f32, mon: RECT, at: RECT, pointer: Option<POINT>) {
        self.preview_end();
        let Some(st) = &mut self.settings else { return };
        if let Err(e) = st.rescale(&self.gfx, &self.cfg, s, mon, at, pointer) {
            log(&format!("settings window: {e}"));
        }
        missed::settings_placed();
    }

    /// The user let go of the window (moved or resized): it fits the display it is on now, whose
    /// height or text size may differ at the same scale.
    fn settings_dropped(&mut self) {
        let Some(st) = &self.settings else { return };
        let h = st.hwnd;
        let s = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(h) } as f32 / 96.0;
        let mon = crate::ui::textsize::monitor_of(h);
        let mut r = RECT::default();
        if s > 0.0 && st.outgrown(s, &mon) && unsafe { GetWindowRect(h, &mut r) }.is_ok() {
            self.settings_rescale(s, mon, r, None);
        }
        self.refresh_settings(false);
        // The Displays pane reads the display under the window.
        if self.settings.as_ref().is_some_and(|s| s.pane == Pane::Displays) {
            display::displays_read(self.settings_origin());
        }
    }

    /// The Settings window's frame: which edges resize, how far, and what a resize or a move did.
    pub(super) fn settings_frame(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let st = self.settings.as_mut()?;
        match msg {
            WM_NCHITTEST => {
                let hit = unsafe { DefWindowProcW(st.hwnd, msg, wp, lp) };
                Some(LRESULT(crate::ui::settings::Settings::hit_frame(hit.0 as u32) as isize))
            }
            WM_GETMINMAXINFO => {
                // SAFETY: WM_GETMINMAXINFO's lParam points to a MINMAXINFO to fill in.
                let mm = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
                st.limits(mm, &crate::ui::textsize::monitor_of(st.hwnd));
                Some(LRESULT(0))
            }
            WM_SIZE => {
                if wp.0 as u32 == SIZE_RESTORED {
                    st.user_sized(((lp.0 >> 16) & 0xFFFF) as i32);
                }
                Some(LRESULT(0))
            }
            _ => {
                self.settings_dropped();
                Some(LRESULT(0))
            }
        }
    }

    pub(super) fn close_settings(&mut self) {
        self.preview_end();
        // A slider still being dragged (Esc, Ctrl+W, Alt+F4 mid-drag): its value is applied and
        // saved like a release.
        let fin = match self.settings.as_mut().map(|st| st.capture_lost()) {
            Some(crate::ui::settings::Outcome::Set(a, true)) => Some(a),
            _ => None,
        };
        if let Some(a) = fin {
            self.pending_setting = None;
            if !self.game_mode {
                self.apply_setting(a, true);
            }
        }
        // A slider step still waiting for its frame: the window is going.
        if let Some(a) = self.pending_setting.take() {
            if !self.game_mode {
                self.apply_setting(a, false);
            }
        }
        if let Some(p) = self.settings.as_ref().map(|s| s.pane) {
            self.settings_leave(p);
        }
        self.settings_popup = None;
        if let Some(mut st) = self.settings.take() {
            st.close();
        }
    }

    /// Lay the open Settings window out again for the display it is on (`center`: the display in
    /// use, in its middle).
    pub(super) fn refresh_settings(&mut self, center: bool) {
        // (The welcome window shows the same options.)
        self.welcome_refresh();
        let Some(h) = self.settings.as_ref().map(|s| s.hwnd) else { return };
        let mon = if center { self.spotlight_space().0 } else { crate::ui::textsize::monitor_of(h) };
        // The page shows what is saved, not an option that is only previewed.
        self.preview_swap();
        let dropped = self.settings.as_mut().and_then(|st| {
            (st.live.notify_busy, st.live.notify_error) = super::notify_glue::takeover_news();
            st.set_frame(&self.pal);
            st.refresh(&self.gfx, &self.cfg, mon, center);
            st.take_dropped()
        });
        self.preview_swap();
        // A slider drag the layout ended (typing into search mid-drag): saved like a release.
        if let Some(a) = dropped {
            self.pending_setting = None;
            if !self.game_mode {
                self.apply_setting(a, true);
                self.refresh_settings(false);
            }
        }
    }

    /// Where the window is (Displays reads the HDR of the display under it).
    fn settings_origin(&self) -> (i32, i32) {
        let Some(st) = &self.settings else { return (self.mon.left, self.mon.top) };
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(st.hwnd, &mut r);
        }
        ((r.left + r.right) / 2, (r.top + r.bottom) / 2)
    }

    /// The open pane's values: cheap ones now, slow ones on a worker, live ones through the
    /// notifications they need (only while this pane is open; `settings_leave` stops them).
    pub(super) fn settings_enter(&mut self) {
        let origin = self.settings_origin();
        crate::ui::settings::panes::forget_permission();
        // The gallery's previews (the caller lays the pane out after this).
        let desk = self.settings.as_ref().is_some_and(|s| s.pane == Pane::Widgets).then(|| crate::ui::desk::Preview::read(self.cfg.widget_style, self.wf.calendar_events()));
        let Some(st) = &mut self.settings else { return };
        let l = &mut st.live;
        if let Some(d) = desk {
            (l.desk, l.desk_full) = (d, None);
        }
        l.autostart = shell::autostart_enabled();
        l.input = prefs::read();
        l.touchpad = prefs::touchpad();
        l.battery = controls::battery();
        l.power_mode = controls::power_mode();
        l.link = crate::system::netlink::current();
        // Workers report to the app's own window, not to Settings': a DPI change rebuilds the
        // Settings window, and a VPN connect or padlock action still running would post to the
        // old one (its row spinning for good).
        let hwnd = self.dock.fg;
        match st.pane {
            Pane::Wifi => controls::wifi_watch(true),
            Pane::Bluetooth => {
                controls::bluetooth_watch(true);
                devices::bt_watch(true);
            }
            Pane::Network => devices::hotspot_read(),
            Pane::Displays => {
                controls::brightness_read();
                // The keyboard's brightness keys move the slider (as in Control Center).
                controls::brightness_watch(true);
                display::displays_read(origin);
                l.night = display::night_read();
                l.screens = prefs::screens();
            }
            Pane::Sound => {
                l.audio = controls::Audio::open();
                if let Some(a) = &mut l.audio {
                    a.watch();
                }
                l.volume = l.audio.as_ref().and_then(|a| a.read());
                devices::outputs_read();
            }
            Pane::Focus => devices::focus_watch(true),
            Pane::Vpn => {
                crate::system::vpn::read(hwnd, crate::ui::settings::live::WM_APP_SETTINGS_DATA);
                crate::system::vpn::watch(hwnd, crate::ui::settings::live::WM_APP_SETTINGS_DATA);
            }
            // Native title bars: settings files and which apps have a window, read once here.
            Pane::Appearance => l.apptitle = crate::system::apptitle::statuses(),
            Pane::Wallpaper => {
                l.wallpaper = shell::wallpaper_path().and_then(|p| std::path::Path::new(&p).file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
            }
            _ => {}
        }
        // About, storage, adapters, login items, notifications, security, time zone.
        if matches!(st.pane, Pane::General | Pane::Performance | Pane::About | Pane::Storage | Pane::LoginItems | Pane::DateTime | Pane::Network | Pane::Notifications | Pane::Privacy | Pane::Mouse | Pane::Users) {
            crate::ui::settings::live::spawn_slow(hwnd);
        }
    }

    /// A power event: the open Battery pane follows.
    pub(super) fn settings_power(&mut self) {
        let Some(st) = self.settings.as_mut().filter(|s| s.pane == Pane::Battery) else { return };
        st.live.battery = controls::battery();
        st.live.power_mode = controls::power_mode();
        self.refresh_settings(false);
    }

    /// Another link reaches the internet, or none: the open Network pane follows.
    pub(super) fn settings_link(&mut self) {
        let Some(st) = self.settings.as_mut().filter(|s| s.pane == Pane::Network) else { return };
        st.live.link = self.link.clone();
        // (The adapters and their addresses, on a worker.)
        crate::ui::settings::live::spawn_slow(self.dock.fg);
        self.refresh_settings(false);
    }

    /// `p` was left: stop what it watched (unless the open panel watches the same thing and
    /// stops it when it closes).
    pub(super) fn settings_leave(&mut self, p: Pane) {
        let panel = self.panel.watching();
        match p {
            Pane::Wifi if !panel.wifi => controls::wifi_unwatch(),
            Pane::Bluetooth => {
                if !panel.controls {
                    controls::bluetooth_watch(false);
                }
                if !panel.bt_list {
                    devices::bt_watch(false);
                }
            }
            Pane::Displays if !panel.controls => controls::brightness_watch(false),
            Pane::Focus if !panel.controls => devices::focus_watch(false),
            Pane::Vpn => crate::system::vpn::unwatch(),
            Pane::Sound => {
                if let Some(st) = &mut self.settings {
                    st.live.audio = None;
                }
            }
            _ => {}
        }
        if let Some(st) = &mut self.settings {
            st.live.wifi_details = None;
            st.live.wifi_error = None;
            st.live.wifi_refused = None;
            st.live.bt_refused = None;
        }
    }

    /// The panel stopped its watchers: the open pane starts its own again.
    pub(super) fn settings_rewatch(&mut self) {
        if self.settings.as_ref().is_some_and(|s| matches!(s.pane, Pane::Wifi | Pane::Bluetooth | Pane::Displays | Pane::Focus)) {
            self.settings_enter();
        }
    }

    /// Results from the workers and system callbacks, before the panel takes them.
    pub(super) fn settings_results(&mut self, results: &[controls::Res]) {
        if results.is_empty() {
            return;
        }
        self.desk_results(results);
        self.live_media(results);
        // The menu bar's Focus item follows Windows Focus (an event, `focus_watch_bar`).
        let focus = results.iter().rev().find_map(|r| match r {
            controls::Res::Focus(f) | controls::Res::FocusSet(f) => Some(f.unwrap_or(false)),
            _ => None,
        });
        if let (Some(on), Some(bar)) = (focus, &mut self.bar) {
            if bar.focus != on {
                bar.focus = on;
                self.render_bar();
            }
        }
        if let Some(st) = &mut self.settings {
            if st.live.absorb(results) {
                self.refresh_settings(false);
            }
        }
    }

    /// The slow values, a finished padlock action or VPN news are in (`WM_APP_SETTINGS_DATA`).
    pub(super) fn settings_slow(&mut self) {
        use crate::system::vpn;
        let slow = crate::ui::settings::live::take_slow();
        let done = crate::system::admin::take_done();
        let news = vpn::take();
        let Some(st) = &mut self.settings else { return };
        let mut changed = false;
        if let Some(s) = slow {
            st.live.slow = Some(s);
            changed = true;
        }
        if !done.is_empty() {
            crate::ui::settings::panes::forget_permission();
            for (k, d) in done {
                if st.live.admin_busy == Some(k) {
                    st.live.admin_busy = None;
                }
                st.live.admin_note = d.note().map(|n| (k, n));
            }
            // What the helper changed: read again.
            crate::ui::settings::live::spawn_slow(self.dock.fg);
            changed = true;
        }
        for m in news {
            match m {
                vpn::Msg::List(list) => st.live.vpn = Some(list),
                vpn::Msg::Done { name, err } => {
                    if st.live.vpn_busy.as_deref() == Some(name.as_str()) {
                        st.live.vpn_busy = None;
                    }
                    if err != 0 {
                        let why = match err {
                            691 => "User name or password is incorrect".to_string(),
                            703 => "Needs a sign-in: connect once in Windows’ VPN settings".to_string(),
                            e => format!("Couldn’t connect (error {e})"),
                        };
                        st.live.vpn_error = Some((name, why));
                    }
                }
            }
            changed = true;
        }
        if changed {
            self.refresh_settings(false);
        }
    }

    pub(super) fn settings_outcome(&mut self, out: crate::ui::settings::Outcome) {
        use crate::ui::settings::Outcome;
        match out {
            Outcome::None => {}
            Outcome::Close => self.close_settings(),
            Outcome::Pane(old) => {
                self.settings_leave(old);
                self.settings_enter();
                self.refresh_settings(false);
            }
            Outcome::Relayout => {
                self.refresh_settings(false);
                if let Some(old) = self.settings.as_mut().and_then(|s| s.follow_search()) {
                    self.settings_leave(old);
                    self.settings_enter();
                    self.refresh_settings(false);
                }
            }
            Outcome::Popup { items, sel, at, act } => {
                let items: Vec<MenuItem> = items.into_iter().enumerate().map(|(k, l)| MenuItem::new(l, CMD_SETTINGS_PICK).data(k as isize).checked(k == sel)).collect();
                self.settings_popup = Some(act);
                self.menu_ctx = Some(MenuCtx::DockBg);
                self.show_menu(items, (at.x, at.y), false, false);
            }
            // A slider being dragged: only its latest value counts, applied on the next frame.
            Outcome::Set(a, false) => {
                self.preview_drop(a);
                self.pending_setting = Some(a);
                self.start_anim();
            }
            Outcome::Set(a, true) => {
                self.preview_drop(a);
                self.pending_setting = None;
                self.apply_setting(a, true);
                self.refresh_settings(false);
            }
        }
    }

    /// A choice in a Settings pop-up menu.
    pub(super) fn settings_pick(&mut self, k: isize) {
        if let Some(a) = self.settings_popup.take() {
            self.apply_setting(a.with_index(k.clamp(0, 255) as u8), true);
            self.refresh_settings(false);
        }
    }

    // ---- Windows integration (ADR-023) ---------------------------------------------------
    // General > Windows integration's two switches (ADR-023): 0 = "Take over Windows shortcuts",
    // 1 = "Show all notifications in Aroot".
    // Their state is read in `ui/settings/panes.rs` (`windows_integration_rows`).
    pub(super) fn windows_integration(&mut self, which: u8) {
        let todo: [fn(&mut App); 2] = [
            |app| {
                let on = !app.cfg.takeover;
                app.set_takeover(on);
            },
            |app| {
                let on = !app.cfg.notify_takeover;
                app.set_notify_takeover(on);
            },
        ];
        if let Some(f) = todo.get(which as usize) {
            f(self);
        }
    }

    /// "Open Aroot at Login" (Settings, the logo menu): the switch shows what Windows has now,
    /// also when the registry refused the change.
    pub(super) fn toggle_autostart(&mut self) {
        shell::set_autostart(!shell::autostart_enabled());
        if let Some(st) = &mut self.settings {
            st.live.autostart = shell::autostart_enabled();
        }
        self.refresh_settings(false);
    }

    /// One Settings control changed. Everything applies at once (no OK/Apply, HIG).
    pub(super) fn apply_setting(&mut self, a: Act, fin: bool) {
        use crate::config::{Accent, LookTheme, Theme, Tri};
        match a {
            Act::None | Act::Go(_) => {}
            // Windows' own page, as it is (never back into this window).
            Act::Win(uri) => defer(move || {
                shell::open_windows_page(uri);
            }),
            Act::Integration(k) => self.windows_integration(k),
            Act::Theme(k) => {
                // Appearance's pictures in macOS order: Light, Dark, Auto.
                self.cfg.theme = [Theme::Light, Theme::Dark, Theme::Auto][k.min(2) as usize];
                self.save_cfg();
                self.apply_palette();
            }
            Act::Accent(k) => {
                self.cfg.accent = Accent::SWATCHES[(k as usize).min(Accent::SWATCHES.len() - 1)];
                self.save_cfg();
                self.apply_palette();
            }
            Act::Highlight(k) => {
                self.cfg.highlight = Accent::SWATCHES[(k as usize).min(Accent::SWATCHES.len() - 1)];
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
            Act::LookTheme(k) => {
                self.cfg.look_theme = [LookTheme::Keep, LookTheme::Light, LookTheme::Dark][k.min(2) as usize];
                self.save_cfg();
            }
            Act::LookAccent => {
                self.cfg.look_accent = !self.cfg.look_accent;
                self.save_cfg();
            }
            Act::LookCursors => {
                self.cfg.look_cursors = !self.cfg.look_cursors;
                self.save_cfg();
            }
            Act::LookWallpaper => {
                self.cfg.look_wallpaper = !self.cfg.look_wallpaper;
                self.save_cfg();
            }
            // ADR-020: Windows' own settings, saved first; runs once on a worker thread.
            Act::LookApply => {
                if !crate::system::look::apply(crate::system::look::Choices::from_config(&self.cfg)) {
                    log("look: Apply did nothing (no choice, busy, or the backup could not be saved)");
                }
            }
            Act::LookRestore => {
                crate::system::look::restore();
            }
            // ADR-021: other apps' windows follow at once (off puts them back).
            Act::WinStyle => {
                self.cfg.window_style = !self.cfg.window_style;
                self.save_cfg();
                self.window_style_changed();
            }
            Act::TrafficLights => {
                self.cfg.traffic_lights = !self.cfg.traffic_lights;
                self.save_cfg();
                self.traffic_update(true);
            }
            Act::TrafficSelfdrawn => {
                self.cfg.traffic_lights_selfdrawn = !self.cfg.traffic_lights_selfdrawn;
                self.save_cfg();
                self.traffic_update(true);
            }
            Act::WinCorners => {
                self.cfg.window_corners = !self.cfg.window_corners;
                self.save_cfg();
                self.window_style_changed();
            }
            Act::WinTitlebars => {
                self.cfg.window_titlebars = !self.cfg.window_titlebars;
                self.save_cfg();
                self.window_style_changed();
            }
            Act::WinBorder(k) => {
                self.cfg.window_border = crate::config::WinBorder::ALL[(k as usize).min(2)];
                self.save_cfg();
                self.window_style_changed();
            }
            Act::WinBackdrop(k) => {
                self.cfg.window_backdrop = crate::config::WinBackdrop::ALL[(k as usize).min(2)];
                self.save_cfg();
                self.window_style_changed();
            }
            Act::ReduceMotion(k) => {
                self.cfg.reduce_motion = [Tri::Auto, Tri::On, Tri::Off][k.min(2) as usize];
                self.save_cfg();
                self.apply_palette();
            }
            Act::Autostart => self.toggle_autostart(),
            Act::Welcome => self.open_welcome(),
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
            Act::TrayMono => {
                self.cfg.tray_monochrome = !self.cfg.tray_monochrome;
                self.save_cfg();
                if let Some(b) = &mut self.bar {
                    b.tray_mono = self.cfg.tray_monochrome;
                }
                self.render_bar();
            }
            Act::LiveCapsule => {
                self.cfg.live_capsule = !self.cfg.live_capsule;
                self.save_cfg();
                self.live_config();
            }
            Act::LiveMusic => {
                self.cfg.live_music = !self.cfg.live_music;
                self.save_cfg();
                self.live_config();
            }
            Act::Font(k) => {
                let inter = k == 0;
                if inter != self.cfg.font_inter {
                    self.cfg.font_inter = inter;
                    self.save_cfg();
                    // Text formats are made and cached all over: a fresh instance picks it up.
                    self.restart();
                }
            }
            Act::TrayBanners => {
                self.cfg.tray_banners = !self.cfg.tray_banners;
                self.save_cfg();
                self.sync_balloons();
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
            Act::GlassPour => {
                self.cfg.glass_pour = !self.cfg.glass_pour;
                self.save_cfg();
            }
            Act::GlassPrism => {
                self.cfg.glass_prism = !self.cfg.glass_prism;
                self.save_cfg();
                // Every glass is drawn again.
                self.apply_palette();
            }
            Act::DockBadges => {
                self.cfg.dock_badges = !self.cfg.dock_badges;
                self.save_cfg();
                self.sync_badges();
            }
            Act::Mission => {
                let on = crate::ui::mission::hotkey_label(&self.cfg.mission_hotkey).is_some();
                self.cfg.mission_hotkey = if on { "off".into() } else { crate::ui::mission::DEFAULT_HOTKEY.into() };
                self.save_cfg();
                self.register_hotkeys(!self.game_mode);
            }
            Act::Switcher(k) => {
                self.cfg.switcher_hotkey = ["auto", "alt+`", "off"][k.min(2) as usize].into();
                self.save_cfg();
                self.register_hotkeys(!self.game_mode);
                self.refresh_settings(false);
            }
            Act::IconStyle(k) => {
                self.cfg.icon_style = crate::config::WidgetStyle::ALL[(k as usize).min(3)];
                self.save_and_apply();
            }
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
            Act::BarDisplays(k) => {
                self.cfg.menubar_displays = if k == 1 { crate::config::BarDisplays::All } else { crate::config::BarDisplays::Main };
                self.save_cfg();
                self.bar_displays_changed();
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
            Act::WidgetAdd(k, size) => self.desk_add(k, size),
            Act::WidgetRemove(k, size) => self.desk_remove(k, size),
            Act::WidgetStyle(k) => self.desk_style(k),
            Act::WidgetDim(k) => self.desk_dim(k),
            Act::DesktopIcons => self.desktop_toggle_icons(),
            Act::GameOtherDisplay => {
                self.cfg.game_other_display = !self.cfg.game_other_display;
                self.save_cfg();
                self.evaluate_game_mode();
            }
            Act::GameStats => {
                self.cfg.game_stats = !self.cfg.game_stats;
                self.save_cfg();
                self.perf_sync();
            }
            Act::WidgetsDisplay(k) => self.desk_display(k),
            Act::DockDisplay(k) => self.pick_dock_display(k),
            Act::GameDisplay(k) => self.pick_game_display(k as usize),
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
            Act::CheckUpdates => {
                crate::ui::dialog::request(crate::ui::dialog::DLG_UPDATE);
            }
            Act::Tune(k) => self.tune_toggle(k as usize),
            Act::AppTitle(k) => {
                // Native title bars: on or off in the app's own settings (refused while it runs;
                // the row then says to quit it, and the next click checks again).
                use crate::system::apptitle;
                if let Some(app) = apptitle::catalog().get(k as usize) {
                    let on = apptitle::state(app.id).is_some_and(|s| s.on);
                    let r = if on {
                        apptitle::restore(Some(&[app.id])).map(|r| {
                            if r.done.is_empty() && r.busy.is_empty() {
                                log(&format!("apptitle: {} was not set by Aroot; left as it is", app.id));
                            }
                        })
                    } else {
                        apptitle::apply(app.id)
                    };
                    if let Err(e) = r {
                        log(&format!("apptitle: {}: {e}", app.id));
                    }
                }
                if let Some(st) = &mut self.settings {
                    st.live.apptitle = apptitle::statuses();
                }
                self.refresh_settings(false);
            }
            Act::TuneAdminAll => {
                use crate::system::tune::{self, Scope, State};
                let insider = self.settings.as_ref().and_then(|s| s.live.slow.as_ref()).is_some_and(|s| s.insider);
                let ids: Vec<&'static str> = tune::catalog()
                    .iter()
                    .filter(|t| t.scope == Scope::Machine && !(t.not_on_insider && insider) && tune::state(t.id) != Some(State::On))
                    .map(|t| t.id)
                    .collect();
                if !ids.is_empty() {
                    self.tune_elevated("apply", ids);
                }
            }
            Act::TuneRestore => {
                // This user's values at once; the PC's in one elevated run (if any were saved).
                if let Err(e) = crate::system::tune::restore_all() {
                    log(&format!("tune: restore: {e}"));
                }
                if crate::system::tune::saved_machine().is_empty() {
                    self.tune_reread();
                } else {
                    self.tune_elevated("restore", Vec::new());
                }
            }
            Act::LoginItem(i) => {
                let Some(st) = &mut self.settings else { return };
                let Some(it) = st.live.slow.as_mut().and_then(|s| s.login.get_mut(i)) else { return };
                if it.toggleable() {
                    match crate::shell::startup::set_login_item(it, !it.on) {
                        Ok(()) => it.on = !it.on,
                        Err(e) => log(&format!("login items: {e}")),
                    }
                }
                self.refresh_settings(false);
            }
            _ => self.apply_windows_setting(a, fin),
        }
    }

    /// Performance: one tweak on or off. This user's apply here and now; the PC's go through one
    /// elevated `aroot --tune` run on a worker (the pane greys out until it is back).
    fn tune_toggle(&mut self, i: usize) {
        use crate::system::tune::{self, Scope, State};
        let Some(t) = tune::catalog().get(i) else { return };
        let on = tune::state(t.id) == Some(State::On);
        if t.scope == Scope::Machine {
            self.tune_elevated(if on { "restore" } else { "apply" }, vec![t.id]);
            return;
        }
        let r = if on { tune::restore(Some(&[t.id])).map(|r| if r.done.is_empty() { log(&format!("tune: {} was not set by Aroot; left as it is", t.id)) }) } else { tune::apply(&[t.id]) };
        if let Err(e) = r {
            log(&format!("tune: {}: {e}", t.id));
        }
        self.tune_reread();
    }

    /// The tweaks' state read again (registry reads only) and the pane redrawn.
    fn tune_reread(&mut self) {
        if let Some(s) = self.settings.as_mut().and_then(|st| st.live.slow.as_mut()) {
            s.tune = crate::system::tune::statuses();
        }
        self.refresh_settings(false);
    }

    fn tune_elevated(&mut self, verb: &'static str, ids: Vec<&'static str>) {
        if self.settings.is_none() {
            return;
        }
        let h = self.dock.fg.0 as isize;
        crate::system::tune::run_elevated(verb, ids, move || crate::ui::settings::live::spawn_slow(HWND(h as *mut _)));
        self.refresh_settings(false);
    }

    /// A Windows value changed in System Settings: the same calls the Control Center makes, or
    /// a per-user `SPI_*` value (`prefs`). The pane shows the new value at once; the real one
    /// follows through the result queue where Windows reports back.
    fn apply_windows_setting(&mut self, a: Act, fin: bool) {
        let origin = self.settings_origin();
        let to = self.dock.fg;
        let Some(st) = &mut self.settings else { return };
        let l = &mut st.live;
        match a {
            Act::WifiPower => {
                if let Some(w) = &mut l.wifi {
                    l.wifi_refused = None;
                    w.radio_on = !w.radio_on;
                    w.nets.clear();
                    controls::radio_set(true, w.radio_on);
                }
            }
            Act::WifiJoin(i) => {
                let Some(net) = st.live.wifi.as_ref().and_then(|w| w.nets.get(i)).cloned() else { return };
                st.live.wifi_error = None;
                let sec = crate::system::wlan::Sec::from_scan(net.auth, net.cipher, net.secure);
                if !net.profile.is_empty() || !net.secure {
                    if controls::wifi_connect(&net) {
                        st.live.wifi_busy = Some(net.ssid.clone());
                    }
                } else if sec.enterprise() || !sec.needs_key() {
                    // Sign-in with a user name, or a kind of security Aroot can't set up.
                    defer(|| {
                        shell::open_windows_page("ms-availablenetworks:");
                    });
                } else {
                    // Its password field opens with the keyboard in it.
                    st.pw_for = Some(net.ssid.clone());
                    st.set_field(String::new());
                }
            }
            Act::WifiPassword => {
                let Some(ssid) = st.pw_for.clone() else { return };
                let key = st.take_password();
                let Some(net) = st.live.wifi.as_ref().and_then(|w| w.nets.iter().find(|n| n.ssid == ssid)).cloned() else { return };
                let sec = crate::system::wlan::Sec::from_scan(net.auth, net.cipher, net.secure);
                if !crate::system::wlan::key_ok(sec, &key) {
                    // What was typed stays, to be corrected.
                    st.set_field(key);
                    st.live.wifi_error = Some((ssid, "Enter a valid password".into()));
                    return;
                }
                st.pw_for = None;
                st.live.wifi_error = None;
                st.live.wifi_busy = Some(ssid.clone());
                crate::system::wlan::join(crate::system::wlan::JoinReq { ssid, raw: net.raw.clone(), sec, cipher: net.cipher, key, ..Default::default() });
            }
            Act::WifiCancel => {
                st.live.wifi_error = None;
                st.pw_for = None;
                let _ = st.take_password();
            }
            Act::WifiDisconnect => {
                l.wifi_details = None;
                controls::wifi_disconnect();
            }
            Act::WifiDetails => {
                if l.wifi_details.take().is_none() {
                    crate::system::wlan::details();
                }
            }
            Act::WifiForget => {
                if let Some(n) = l.wifi.as_ref().and_then(|w| w.connected()).filter(|n| !n.profile.is_empty()) {
                    crate::system::wlan::forget(n.profile.clone());
                }
            }
            Act::BtPower => {
                if let Some(Some(on)) = l.bt {
                    l.bt_refused = None;
                    l.bt = Some(Some(!on));
                    controls::radio_set(false, !on);
                }
            }
            Act::BtConnect(i) => {
                if let Some(d) = l.bt_devs.as_ref().and_then(|d| d.as_ref()).and_then(|d| d.get(i)).filter(|d| d.audio) {
                    devices::bt_connect(d.id.clone(), !d.connected);
                }
            }
            Act::Hotspot => {
                if let Some(h) = &mut l.hotspot {
                    h.on = !h.on;
                    devices::hotspot_set(h.on);
                }
            }
            Act::Volume(v) => {
                if let Some(au) = &l.audio {
                    if au.set_volume(v) {
                        l.volume = au.read();
                    }
                }
            }
            Act::Mute => {
                if let Some(au) = &l.audio {
                    if au.toggle_mute() {
                        l.volume = au.read();
                    }
                }
            }
            Act::Output(i) => {
                if let Some(o) = l.outputs.as_ref().and_then(|o| o.get(i)).filter(|o| !o.default) {
                    devices::output_set(o.id.clone());
                }
            }
            Act::Bright(v) => {
                l.bright = Some(Some(v));
                controls::brightness_set(v);
            }
            Act::NightShift => {
                if let Some(n) = &l.night {
                    if display::night_set(!n.on) {
                        l.night = display::night_read();
                    } else {
                        defer(|| {
                            shell::open_windows_page("ms-settings:nightlight");
                        });
                    }
                }
            }
            Act::Hdr => {
                if let Some(h) = l.displays.as_ref().and_then(|d| d.hdr.clone()) {
                    display::hdr_set(&h, !h.on, origin);
                }
            }
            Act::DisplayMode(k) => {
                if let Some(m) = display::Mode::ALL.get(k as usize) {
                    display::mode_set(*m, origin);
                }
            }
            Act::PowerMode(k) => controls::set_power_mode(k.min(2) as usize),
            // Sliders: shown while dragged, written to Windows on release.
            Act::KeySpeed(v) => {
                l.input.key_speed = (v * 31.0).round() as u32;
                if fin {
                    prefs::set(prefs::Pref::KeySpeed(l.input.key_speed));
                }
            }
            Act::KeyDelay(v) => {
                l.input.key_delay = ((1.0 - v) * 3.0).round() as u32;
                if fin {
                    prefs::set(prefs::Pref::KeyDelay(l.input.key_delay));
                }
            }
            Act::MouseSpeed(v) => {
                l.input.mouse_speed = (1.0 + v * 19.0).round() as u32;
                if fin {
                    prefs::set(prefs::Pref::MouseSpeed(l.input.mouse_speed));
                }
            }
            Act::Wheel(v) => {
                l.input.wheel = (1.0 + v * 9.0).round() as u32;
                if fin {
                    prefs::set(prefs::Pref::Wheel(l.input.wheel));
                }
            }
            Act::Swap(k) => {
                l.input.swap = k == 1;
                prefs::set(prefs::Pref::Swap(l.input.swap));
            }
            Act::Animations => {
                l.input.animations = !l.input.animations;
                prefs::set(prefs::Pref::Animations(l.input.animations));
            }
            // The padlock: one elevated helper run per change (UAC), the row spins meanwhile.
            Act::Admin(key, v) => {
                use crate::system::admin::{Key, Op};
                let op = match key {
                    Key::TimeSync => Op::TimeSync,
                    Key::TimeAuto => Op::SetTimeAuto(v),
                    Key::TzAuto => Op::TzAuto(v),
                    Key::Privacy(d) => Op::Privacy(d, v),
                    Key::NaturalScroll => Op::NaturalScroll(v),
                    Key::Update => Op::UpdateInstall,
                    // FPS in the game stats panel (ADR-026): this account into Performance Log Users.
                    Key::PerfUsers => match crate::system::perf::etw::user_sid() {
                        Some(sid) => Op::PerfUsers(sid),
                        None => return,
                    },
                    Key::Dns | Key::ExplorerPolicy => return,
                };
                start_admin(st, to, op);
            }
            Act::DnsMode(i, mode) => {
                let Some(a) = st.live.slow.as_ref().and_then(|s| s.adapters.get(i as usize)).cloned() else { return };
                if mode == 0 {
                    st.dns_for = None;
                    let _ = st.take_password();
                    if a.dns_manual {
                        start_admin(st, to, crate::system::admin::Op::Dns { luid: a.luid, servers: Vec::new() });
                    }
                } else if st.dns_for != Some(a.luid) {
                    st.dns_for = Some(a.luid);
                    st.live.admin_note = None;
                    st.set_field(if a.dns_manual { a.dns.join(", ") } else { String::new() });
                }
            }
            Act::DnsApply => {
                let Some(luid) = st.dns_for else { return };
                let text = st.take_password();
                match crate::system::admin::parse_servers(&text) {
                    Ok(servers) => {
                        st.dns_for = None;
                        start_admin(st, to, crate::system::admin::Op::Dns { luid, servers });
                    }
                    Err(_) => {
                        st.set_field(text);
                        st.live.admin_note = Some((crate::system::admin::Key::Dns, "Enter IP addresses, separated by commas".into()));
                    }
                }
            }
            Act::DnsCancel => {
                st.dns_for = None;
                let _ = st.take_password();
            }
            Act::VpnConnect(i) => {
                let Some(e) = st.live.vpn.as_ref().and_then(|v| v.get(i)).cloned() else { return };
                if st.live.vpn_busy.is_none() {
                    st.live.vpn_busy = Some(e.name.clone());
                    st.live.vpn_error = None;
                    crate::system::vpn::set(e.name, !e.connected, to, crate::ui::settings::live::WM_APP_SETTINGS_DATA);
                }
            }
            Act::ScreenSaver(k) => {
                let secs = crate::ui::settings::model::SCREEN_SAVER.get(k as usize).map(|x| x.0).unwrap_or(0);
                l.input.ss_active = secs > 0;
                if secs > 0 {
                    l.input.ss_timeout = secs;
                }
                prefs::set(prefs::Pref::ScreenSaver(secs));
            }
            _ => {}
        }
    }
}

/// Start a padlock action unless one is running; the row shows a spinner until it ends.
fn start_admin(st: &mut crate::ui::settings::Settings, to: HWND, op: crate::system::admin::Op) {
    if st.live.admin_busy.is_some() {
        return;
    }
    let key = op.key();
    st.live.admin_note = None;
    if crate::system::admin::start(op, to, crate::ui::settings::live::WM_APP_SETTINGS_DATA) {
        st.live.admin_busy = Some(key);
    }
}

impl App {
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
        let old_font = self.cfg.font_inter;
        let old_liquid = (self.cfg.liquid_glass, self.cfg.liquid_fps);
        self.game_listed = None;
        self.preview_end();
        let old_notify = self.cfg.notify_takeover;
        // Changes of the last moment are on disk before the file is read again (beside what was
        // edited there, `Config::save`).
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
        if self.cfg.menubar != old_menubar || self.cfg.font_inter != old_font {
            // The menu bar's windows, appbar and notifications are built once at startup:
            // hand over to a fresh instance instead of rebuilding everything in place.
            if self.restart() {
                return;
            }
        }
        // Turned on or off below, with everything that belongs to it (Windows' own banners).
        let notify = std::mem::replace(&mut self.cfg.notify_takeover, old_notify);
        set_frame_period(self.cfg.max_fps);
        if self.cfg.genie != old_genie {
            self.apply_genie_setting();
        }
        self.sync_dock_comp();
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
            b.tray_mono = self.cfg.tray_monochrome;
            b.order = crate::ui::barorder::order(&self.cfg.extras_order);
        }
        self.live_config();
        self.dock.squircle = self.cfg.squircle_icons;
        self.dock.set_pins(&self.cfg.pins);
        // Look at the pinned folders again (one may have been created or removed).
        self.folders.clear();
        self.sync_folders();
        self.layout_all();
        self.show_all(!self.game_mode);
        self.dock_bg_visible = true;
        self.window_style_games_changed();
        if !self.cfg.window_style {
            crate::system::winstyle::revert_all();
        }
        self.rescan();
        self.apply_palette();
        self.apply_dock_mode();
        // spotlight_hotkey may have changed.
        self.register_hotkeys(!self.game_mode);
        // The games list, game_other_display; game_stats; the traffic lights.
        self.evaluate_game_mode();
        self.perf_sync();
        self.traffic_update(false);
        if notify != old_notify {
            self.set_notify_takeover(notify);
        }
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
