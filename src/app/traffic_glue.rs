//! Traffic lights (ADR-024): which windows get a plate. Only on events that already arrive: a
//! focus change, a top-level window shown or hidden, a rescan (cloak, minimize), the front app's
//! moves settling, a plate's window going, a Settings change, game mode. The plates themselves
//! (`ui/traffic_plate.rs`) follow their windows on their own threads. Nothing is polled; nothing
//! runs while a game is in front.

use super::*;
use crate::ui::traffic::{self, Kind};
use crate::ui::traffic_plate::{self as plates, Want};

thread_local! {
    /// The last foreground window that wasn't Aroot's (the active title bar).
    static LAST_ACTIVE: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    /// The traffic lights switch Terminal's tab row was last set for (None: not yet this run).
    static TAB_ROW: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

impl App {
    /// Give every eligible window its plate now (and only those).
    pub(super) fn traffic_update(&mut self, _fresh: bool) {
        // Terminal's tab row opaque while traffic lights are on (once per run and per switch;
        // its settings file, off the UI thread).
        let on = self.cfg.traffic_lights;
        if !self.cleaned_up && TAB_ROW.with(|c| c.replace(Some(on))) != Some(on) {
            let _ = std::thread::Builder::new().name("aroot-tabrow".into()).spawn(move || crate::system::apptitle::follow_traffic(on));
        }
        if !self.cfg.traffic_lights || self.cleaned_up {
            // Off: every plate goes, every window gets its own caption colours back.
            plates::destroy_all();
            return;
        }
        if self.game_mode || self.ui_hidden || self.full_app.is_some() || crate::ui::mission::is_open() {
            // Away; nothing is sent to any window now (a game may be in front).
            plates::suspend_all();
            return;
        }
        // Aroot's own menus, panels and Spotlight don't deactivate the app below (as on macOS):
        // while one of ours is in front, the last app window stays the active one.
        let fg = {
            let f = unsafe { GetForegroundWindow() };
            if !f.is_invalid() && (self.is_own(f) || plates::owns(f)) {
                HWND(LAST_ACTIVE.with(|c| c.get()) as *mut _)
            } else {
                LAST_ACTIVE.with(|c| c.set(f.0 as isize));
                f
            }
        };
        let mut want = Vec::new();
        for h in sysinfo::enum_app_windows() {
            if want.len() >= traffic::MAX_PLATES {
                break;
            }
            let Some(kind) = self.traffic_kind(h) else { continue };
            // The app's own light/dark: its DWM dark-mode flag, else Windows' app mode.
            let dark = crate::system::winstyle::get(h, crate::system::winstyle::ATTR_DARK).map_or_else(crate::system::winstyle::apps_dark, |v| v != 0);
            want.push((h, kind, Want { active: h == fg, dark, suspended: false, hover: false }));
        }
        plates::sync(&want);
    }

    /// The plate `h` gets, or None. Window handles only: nothing is sent to the window here.
    fn traffic_kind(&mut self, h: HWND) -> Option<Kind> {
        if h.is_invalid() || unsafe { !IsWindow(Some(h)).as_bool() } {
            return None;
        }
        let (style, ex) = unsafe { (GetWindowLongW(h, GWL_STYLE) as u32, GetWindowLongW(h, GWL_EXSTYLE) as u32) };
        let visible = unsafe { IsWindowVisible(h).as_bool() };
        let iconic = unsafe { IsIconic(h).as_bool() };
        let tool = ex & WS_EX_TOOLWINDOW.0 != 0;
        let child = style & WS_CHILD.0 != 0;
        if !visible || iconic || tool || child {
            return None;
        }
        if self.is_own(h) || plates::owns(h) || sysinfo::is_shell_window(h) || sysinfo::is_cloaked(h) {
            return None;
        }
        // Never a listed game (nor anything while the list is unknown): by name from the
        // Toolhelp snapshot, no process is opened.
        let pid = sysinfo::window_pid(h);
        if self.procs.name(pid).is_none_or(|n| self.cfg.protect(&n.to_lowercase())) {
            return None;
        }
        // Nor a game detected by its window (ADR-026), nor anything on its display.
        if sysinfo::is_game_pid(pid) {
            return None;
        }
        let mut r = RECT::default();
        if unsafe { GetWindowRect(h, &mut r) }.is_err() || super::game_mode::stage_touches_game(&r) {
            return None;
        }
        let cap = traffic::read_caption(h);
        let client_top = {
            let mut pt = windows::Win32::Foundation::POINT::default();
            unsafe { windows::Win32::Graphics::Gdi::ClientToScreen(h, &mut pt).as_bool() }.then_some(pt.y)
        };
        let facts = traffic::Facts {
            visible,
            iconic,
            cloaked: false,
            own: false,
            shell: false,
            tool,
            child,
            caption: style & WS_CAPTION.0 == WS_CAPTION.0,
            caption_buttons: cap.is_some_and(|c| c.buttons_left.is_some()),
            fills_monitor: covers_monitor(h, &self.mon),
            game: false,
            custom_title: cap.as_ref().is_none_or(|c| client_top.is_none_or(|t| traffic::draws_own_title(t, c))),
            frame: style & (WS_THICKFRAME.0 | WS_CAPTION.0) != 0,
        };
        traffic::kind(&facts, self.cfg.traffic_lights_selfdrawn)
    }
}
