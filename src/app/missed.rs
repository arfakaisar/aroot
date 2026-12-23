//! System messages that arrive while the App is at work.
//!
//! Some of our own calls wait for another program (Explorer placing an AppBar, a window of ours
//! moved to another display), and Windows delivers sent messages to us in the middle of them. The
//! App is borrowed then and can't take them. Our own messages wait in line (`wndproc`); these
//! come from Windows, once, and must not get lost either: a second display change right behind
//! the first, the end of the session, another theme.
//!
//! Only what happened is noted (a burst is one bit), and looked at as a whole once the work at
//! hand is done. Nothing a message points to is kept: what it says is read here and now.

use super::*;

/// What came in meanwhile.
type What = u32;
const DISPLAY: What = 1;
const SCALE: What = 1 << 1;
const COMPOSITION: What = 1 << 2;
const RESUME: What = 1 << 3;
const POWER: What = 1 << 4;
const SETTING: What = 1 << 5;
const WALLPAPER: What = 1 << 6;
const THEME: What = 1 << 7;
const LOCALE: What = 1 << 8;
const DRIVES: What = 1 << 9;
const END: What = 1 << 10;
/// The session goes on without us (`ENDSESSION_CLOSEAPP`).
const CLOSE_APP: What = 1 << 11;

thread_local! {
    static MISSED: Cell<What> = const { Cell::new(0) };
    /// The Settings window came to a display of another scale: (dpi, the place Windows suggests).
    static SETTINGS_DPI: Cell<Option<(u32, RECT)>> = const { Cell::new(None) };
}

/// What a WM_SETTINGCHANGE is about, for Aroot.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Setting {
    pub wallpaper: bool,
    /// Light or dark, accent, transparency.
    pub theme: bool,
    /// Regional format or display language.
    pub locale: bool,
}

impl Setting {
    /// SAFETY: `lp` is a WM_SETTINGCHANGE's, during that message.
    pub unsafe fn read(wp: WPARAM, lp: LPARAM) -> Setting {
        let area = if lp.0 == 0 { String::new() } else { PCWSTR(lp.0 as *const u16).to_string().unwrap_or_default() };
        Setting::of(wp.0 as u32, &area)
    }

    fn of(action: u32, area: &str) -> Setting {
        let wallpaper = action == SPI_SETDESKWALLPAPER.0;
        Setting { wallpaper, theme: !wallpaper && area == "ImmersiveColorSet", locale: area == "intl" }
    }
}

/// What to remember of a message to a window of role `role` (0 = nothing).
/// SAFETY: `lp` is this very message's, during it.
unsafe fn what(role: isize, msg: u32, wp: WPARAM, lp: LPARAM) -> What {
    let main = role == ROLE_DOCK_FG;
    match msg {
        WM_DISPLAYCHANGE => DISPLAY,
        WM_DPICHANGED => SCALE,
        WM_DWMCOMPOSITIONCHANGED if main => COMPOSITION,
        WM_POWERBROADCAST if matches!(wp.0 as u32, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) => {
            if main {
                RESUME
            } else {
                0
            }
        }
        WM_POWERBROADCAST if matches!(role, ROLE_DOCK_FG | ROLE_BAR_FG | ROLE_PANEL_FG) => POWER,
        WM_SETTINGCHANGE if main => {
            let s = Setting::read(wp, lp);
            SETTING | if s.wallpaper { WALLPAPER } else { 0 } | if s.theme { THEME } else { 0 } | if s.locale { LOCALE } else { 0 }
        }
        WM_DEVICECHANGE if main && drive_arrived(wp, lp) => DRIVES,
        WM_ENDSESSION if wp.0 != 0 => END | if lp.0 as u32 & ENDSESSION_CLOSEAPP != 0 { CLOSE_APP } else { 0 },
        _ => 0,
    }
}

/// A WM_DEVICECHANGE says that a volume (a USB stick) is there.
/// SAFETY: `lp` is this very message's, during it.
pub(super) unsafe fn drive_arrived(wp: WPARAM, lp: LPARAM) -> bool {
    wp.0 as u32 == DBT_DEVICEARRIVAL && lp.0 != 0 && (*(lp.0 as *const DEV_BROADCAST_HDR)).dbch_devicetype == DBT_DEVTYP_VOLUME
}

/// The App can't take this message now: note it, looked at when it can. None = not one of these.
/// SAFETY: called with a message `wndproc` got, during it.
pub(super) unsafe fn note(hwnd: HWND, role: isize, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if msg == WM_DPICHANGED && role == ROLE_SETTINGS {
        SETTINGS_DPI.with(|s| s.set(Some(((wp.0 & 0xFFFF) as u32, *(lp.0 as *const RECT)))));
    }
    let w = what(role, msg, wp, lp);
    if w == 0 {
        return None;
    }
    if w & END != 0 && MISSED.with(|m| m.get()) & END == 0 {
        // Windows may end this process as soon as every window answered: the taskbar comes back
        // now, with what needs neither the App nor the heap (as in a crash). Each window of ours
        // is told; once is enough.
        shell::emergency_restore();
    }
    if MISSED.with(|m| m.replace(m.get() | w)) == 0 {
        when_free(hwnd, || {
            with_app(App::on_missed);
        });
    }
    // The answers the App gives; the rest also goes on to Windows.
    match msg {
        WM_POWERBROADCAST => Some(LRESULT(1)),
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_ENDSESSION => Some(LRESULT(0)),
        _ => None,
    }
}

/// Settings was just built for the display it was put on: what that move reported is done (taken
/// up again it would build the next window, whose move reports again, without end).
pub(super) fn settings_placed() {
    SETTINGS_DPI.with(|s| s.set(None));
}

/// Settings, laid out for scale `is`, has to be built again for `dpi`.
fn settings_outdated(is: f32, dpi: u32) -> bool {
    dpi != 0 && (dpi as f32 / 96.0 - is).abs() > 0.01
}

impl App {
    /// The work at hand is done: what came in meanwhile, each kind once, as if it came now.
    fn on_missed(&mut self) {
        let w = MISSED.with(|m| m.replace(0));
        let dpi = SETTINGS_DPI.with(|s| s.take());
        if self.cleaned_up {
            return;
        }
        if crate::util::debug() {
            log(&format!("messages that came in during other work: {w:#x}"));
        }
        if w & END != 0 {
            self.end_session(w & CLOSE_APP != 0);
            return;
        }
        let (main, none) = (self.dock.fg, LPARAM(0));
        let power = |k: u32| WPARAM(k as usize);
        if w & RESUME != 0 {
            self.on_system_message(main, ROLE_DOCK_FG, WM_POWERBROADCAST, power(PBT_APMRESUMEAUTOMATIC), none);
        }
        if w & POWER != 0 {
            let bar = self.bar.as_ref().map(|b| (b.fg, ROLE_BAR_FG));
            for (h, role) in [Some((main, ROLE_DOCK_FG)), bar, Some((self.panel.fg, ROLE_PANEL_FG))].into_iter().flatten() {
                self.on_system_message(h, role, WM_POWERBROADCAST, power(PBT_APMPOWERSTATUSCHANGE), none);
            }
        }
        if w & COMPOSITION != 0 {
            self.on_system_message(main, ROLE_DOCK_FG, WM_DWMCOMPOSITIONCHANGED, WPARAM(0), none);
        }
        if w & SETTING != 0 {
            self.on_setting_change(Setting { wallpaper: w & WALLPAPER != 0, theme: w & THEME != 0, locale: w & LOCALE != 0 });
        }
        if w & DRIVES != 0 {
            crate::ui::desk::drives();
            self.retry_icons(1000);
        }
        if let Some((dpi, at)) = dpi.filter(|d| self.settings.as_ref().is_some_and(|s| settings_outdated(s.dpi_s, d.0))) {
            self.settings_dpi_changed(dpi, at);
        }
        if w & DISPLAY != 0 {
            self.display_changed();
        } else if w & SCALE != 0 {
            self.scale_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(role: isize, msg: u32, wp: usize, lp: isize) -> What {
        unsafe { what(role, msg, WPARAM(wp), LPARAM(lp)) }
    }

    #[test]
    fn what_is_kept_of_a_message() {
        // A display change reaches every window: any of them will do.
        assert_eq!(w(ROLE_GENIE, WM_DISPLAYCHANGE, 32, 0), DISPLAY);
        assert_eq!(w(ROLE_BAR_FG, WM_DPICHANGED, 0, 0), SCALE);
        // Broadcasts count once, at the window the App takes them at.
        assert_eq!(w(ROLE_DOCK_FG, WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC as usize, 0), RESUME);
        assert_eq!(w(ROLE_MENU_BG, WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC as usize, 0), 0);
        assert_eq!(w(ROLE_BAR_FG, WM_POWERBROADCAST, PBT_POWERSETTINGCHANGE as usize, 0), POWER);
        assert_eq!(w(ROLE_MENU_BG, WM_SETTINGCHANGE, 0, 0), 0);
        assert_eq!(w(ROLE_DOCK_FG, WM_SETTINGCHANGE, 0, 0), SETTING);
        assert_eq!(w(ROLE_DOCK_FG, WM_SETTINGCHANGE, SPI_SETDESKWALLPAPER.0 as usize, 0), SETTING | WALLPAPER);
        let area = crate::util::wide("ImmersiveColorSet");
        assert_eq!(w(ROLE_DOCK_FG, WM_SETTINGCHANGE, 0, area.as_ptr() as isize), SETTING | THEME);
        // The end of the session, not one that was called off.
        assert_eq!(w(ROLE_BAR_BG, WM_ENDSESSION, 1, 0), END);
        assert_eq!(w(ROLE_BAR_BG, WM_ENDSESSION, 1, ENDSESSION_CLOSEAPP as isize), END | CLOSE_APP);
        assert_eq!(w(ROLE_BAR_BG, WM_ENDSESSION, 1, ENDSESSION_LOGOFF as i32 as isize), END);
        assert_eq!(w(ROLE_BAR_BG, WM_ENDSESSION, 0, 0), 0);
        // Everything else is not our business.
        assert_eq!(w(ROLE_DOCK_FG, WM_PAINT, 0, 0), 0);
        assert_eq!(w(ROLE_DOCK_FG, WM_DEVICECHANGE, DBT_DEVICEARRIVAL as usize, 0), 0);
    }

    #[test]
    fn settings_is_built_once_for_a_display() {
        assert!(settings_outdated(1.0, 192));
        assert!(!settings_outdated(2.0, 192), "already built for it");
        assert!(!settings_outdated(1.5, 144) && !settings_outdated(1.0, 0));
        // The move at the end of a rebuild reports the same change: not taken up again.
        let r = RECT { left: 5, top: 5, right: 9, bottom: 9 };
        SETTINGS_DPI.with(|s| s.set(Some((192, r))));
        settings_placed();
        assert_eq!(SETTINGS_DPI.with(|s| s.get()), None);
    }

    #[test]
    fn setting_changes() {
        assert_eq!(Setting::of(0, "intl"), Setting { locale: true, ..Default::default() });
        assert_eq!(Setting::of(0, "Policy"), Setting::default());
        assert_eq!(Setting::of(SPI_SETDESKWALLPAPER.0, ""), Setting { wallpaper: true, ..Default::default() });
    }
}
