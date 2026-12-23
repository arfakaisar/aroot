//! Notifications in the app (vault: Shell Mode › Notifications): what comes in (tray balloons,
//! `--notify`, today's dates, other apps' toasts with the notification takeover), when a banner
//! may show (not in game mode, not while Focus is on), what a click or a close does, and the
//! Notification Center panel.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

use super::*;
use crate::system::toasts;
use crate::system::tray;
use crate::ui::notify::{self, Act, Icon, New, Origin, Place, Request};

/// wParam of `notify::WM_APP_NOTIFY` for Focus's answer (`devices::focus_ask`).
const NOTIFY_FOCUS: usize = 10;
/// wParam of `notify::WM_APP_NOTIFY`: turn the notification takeover on (lParam 1) or off (0)
/// (`aroot --notify-takeover on|off` posts this to the running instance).
pub const NOTIFY_TAKEOVER: usize = 21;
/// wParam of `notify::WM_APP_NOTIFY`: turning the takeover on finished (lParam = the request's
/// generation × 2 + 1 when done).
const NOTIFY_TAKEOVER_DONE: usize = 22;

thread_local! {
    /// Notifications waiting for Focus's answer before their banner shows.
    static WAITING: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    /// The day today's dates were announced (days since 1970; also kept on disk).
    static DAY_DONE: Cell<i64> = const { Cell::new(i64::MIN) };
    /// Toast id → the app it came from (what a click opens).
    static TOAST_APPS: RefCell<HashMap<u32, String>> = RefCell::new(HashMap::new());
    /// What was asked of the notification takeover last.
    static ASKED: RefCell<Asked> = const { RefCell::new(Asked { gen: 0, turning_on: false }) };
    /// Each app's icon for its toasts (looked up once per app).
    static TOAST_ICONS: RefCell<HashMap<String, Option<Arc<crate::ui::icons::Pixels>>>> = RefCell::new(HashMap::new());
}

/// Turning the notification takeover on and off, in the order asked (both write the same backup).
static TAKEOVER_LANE: crate::system::Serial = crate::system::Serial::new("aroot-takeover", false);

/// Why turning it on failed last (written by the worker, shown under the switch).
static ON_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn set_on_error(e: Option<String>) {
    *ON_ERROR.lock().unwrap_or_else(|p| p.into_inner()) = e;
}

/// For the switch: is the takeover being turned on right now, and why the last try failed.
pub(super) fn takeover_news() -> (bool, Option<String>) {
    let on = ASKED.with(|a| a.borrow().turning_on);
    (on, ON_ERROR.lock().unwrap_or_else(|p| p.into_inner()).clone().filter(|_| !on))
}

/// The takeover requests in the order they came. Turning on takes a while (Windows asks the
/// user), so what counts is the last request, not the state when one was made.
struct Asked {
    /// Bumped by every request that does something: a late "on" after an "off" is dropped.
    gen: isize,
    /// The last request is an "on" that is still running.
    turning_on: bool,
}

/// What a takeover request starts.
#[derive(Debug, PartialEq)]
enum Todo {
    Nothing,
    On(isize),
    Off,
}

impl Asked {
    fn ask(&mut self, on: bool) -> Todo {
        if on && self.turning_on {
            return Todo::Nothing;
        }
        self.gen = (self.gen + 1) & 0xFFFF;
        self.turning_on = on;
        if on {
            Todo::On(self.gen)
        } else {
            Todo::Off
        }
    }

    /// The "on" of `gen` ended. true = it is still what is wanted.
    fn done(&mut self, gen: isize) -> bool {
        let wanted = self.turning_on && gen == self.gen;
        if wanted {
            self.turning_on = false;
        }
        wanted
    }
}

fn day_file() -> std::path::PathBuf {
    crate::config::dir().join("notified-day.txt")
}

impl App {
    /// Start: the mode, balloons wanted or not, where banners hang, today's dates.
    pub(super) fn notify_start(&mut self) {
        // The shell-mode core can tell the mode instead (`notify::set_shell_mode`).
        let shell = notify::shell_mode();
        log(&format!("notifications: {}", if shell { "shell mode (tray balloons as banners)" } else { "companion mode" }));
        self.sync_balloons();
        self.notify_layout();
        notify::load_mutes();
        self.notify_day();
        toasts::set_on(self.cfg.notify_takeover);
        if self.cfg.notify_takeover {
            toasts::start(ctrl_hwnd());
        }
    }

    /// Notification takeover on or off (the Settings switch, `aroot --notify-takeover`). On runs
    /// on a worker (identity, Windows' consent prompt, banners) and finishes in
    /// `NOTIFY_TAKEOVER_DONE`; off stops the helper at once and puts Windows' banners back on
    /// the same worker, after an "on" still running.
    pub fn set_notify_takeover(&mut self, on: bool) {
        match ASKED.with(|a| a.borrow_mut().ask(on)) {
            // It is being turned on already: the first click still counts.
            Todo::Nothing => {}
            Todo::On(gen) => {
                set_on_error(None);
                let ctrl = ctrl_hwnd().0 as isize;
                let was_on = self.cfg.notify_takeover;
                TAKEOVER_LANE.run(move || {
                    let r = toasts::set_takeover(true);
                    // Failed halfway: Windows' banners come back, or nobody would show any.
                    if r.is_err() && !was_on && toasts::takeover_state().banners_off {
                        let _ = toasts::set_takeover(false);
                    }
                    let ok = r.is_ok();
                    set_on_error(r.err());
                    unsafe {
                        let _ = PostMessageW(Some(HWND(ctrl as *mut _)), notify::WM_APP_NOTIFY, WPARAM(NOTIFY_TAKEOVER_DONE), LPARAM(gen * 2 + ok as isize));
                    }
                });
            }
            Todo::Off => {
                set_on_error(None);
                toasts::stop();
                toasts::set_on(false);
                TAKEOVER_LANE.run(|| {
                    let _ = toasts::set_takeover(false);
                });
                if self.cfg.notify_takeover {
                    self.cfg.notify_takeover = false;
                    self.save_cfg();
                    // A chosen Notification Center part may be written now.
                    self.takeover_parts_changed();
                }
            }
        }
        self.refresh_settings(false);
    }

    /// Turning it on ended (`ok`: it worked).
    fn takeover_on_done(&mut self, gen: isize, ok: bool) {
        // Turned off while turning on: the "off" queued behind it already put back what the
        // late "on" wrote.
        if !ASKED.with(|a| a.borrow_mut().done(gen)) {
            // Nor is why it failed worth showing.
            set_on_error(None);
            return self.refresh_settings(false);
        }
        if ok {
            self.cfg.notify_takeover = true;
            self.save_cfg();
            toasts::set_on(true);
            toasts::start(ctrl_hwnd());
            // Windows must keep the toasts it reads: the Notification Center part goes.
            self.takeover_parts_changed();
        }
        // The switch moves, or says why it didn't.
        self.refresh_settings(false);
    }

    /// The helper sent toasts (or one left Windows' notification center).
    fn on_toasts(&mut self) {
        let mut anim = false;
        for ev in toasts::take_events() {
            match ev {
                toasts::Event::Added(t) => {
                    if !self.cfg.notify_takeover {
                        continue;
                    }
                    toasts::banners_off_for(&t.aumid);
                    let icon = match toast_icon(&t.aumid, &t.logo) {
                        Some(px) => Icon::Image(px),
                        None => Icon::Glyph(notify::G_BELL, notify::BLUE),
                    };
                    TOAST_APPS.with(|m| {
                        let mut m = m.borrow_mut();
                        // Notes leave the list on their own (64 kept): keep this map small too.
                        if m.len() >= 256 {
                            let mut ids: Vec<u32> = m.keys().copied().collect();
                            ids.sort_unstable();
                            for id in &ids[..128] {
                                m.remove(id);
                            }
                        }
                        m.insert(t.id, t.aumid.clone());
                    });
                    let group = format!("toast:{}", t.aumid.to_lowercase());
                    self.notify_post(New { group, app: t.app, title: t.title, body: t.body, icon, origin: Origin::Toast(t.id) });
                }
                toasts::Event::Removed(id) => {
                    // Gone from Windows' center (the app took it back, or it was cleared there).
                    anim |= notify::withdraw(Origin::Toast(id));
                    TOAST_APPS.with(|m| m.borrow_mut().remove(&id));
                }
            }
        }
        self.notify_center_refresh();
        if anim {
            self.start_anim();
        }
    }

    /// The tray host keeps balloons for us: shell mode, or "Show tray notifications as banners".
    pub(super) fn sync_balloons(&mut self) {
        tray::set_balloons(notify::shell_mode() || self.cfg.tray_banners);
    }

    /// Banners hang at the top right of the primary monitor, under the menu bar.
    pub(super) fn notify_layout(&mut self) {
        let s = self.scale;
        let top = match &self.bar {
            Some(b) => b.y + b.h + (8.0 * s).round() as i32,
            None => self.mon.top + (8.0 * s).round() as i32,
        };
        notify::set_place(Place { right: self.mon.right - (16.0 * s).round() as i32, top, s });
    }

    /// Theme or glass changed (`set_palette`).
    pub(super) fn notify_palette(&mut self) {
        notify::set_palette(&self.pal);
    }

    /// A new notification: into the list, and a banner unless a game runs (then nothing shows
    /// and nothing waits: it is only in the Notification Center) or Focus is on.
    pub(super) fn notify_post(&mut self, n: New) {
        let id = notify::add(n);
        if self.game_mode || id == 0 {
            return;
        }
        let first = WAITING.with(|w| {
            let mut w = w.borrow_mut();
            w.push(id);
            w.len() == 1
        });
        // Ask Focus once for everything that comes in until it answers.
        if first {
            crate::system::devices::focus_ask(ctrl_hwnd(), notify::WM_APP_NOTIFY, NOTIFY_FOCUS);
        }
        self.notify_center_refresh();
    }

    /// `aroot --notify <title> [body] [--app name]`.
    pub(super) fn notify_script(&mut self, title: String, body: String, app: String) {
        let (group, app) = if app.is_empty() { ("aroot".to_string(), "Aroot".to_string()) } else { (format!("script:{}", app.to_lowercase()), app) };
        self.notify_post(New { group, app, title, body, icon: Icon::Glyph(notify::G_BELL, notify::BLUE), origin: Origin::Aroot(Act::None) });
    }

    /// The tray host received balloons (`WM_APP_BALLOON`).
    pub(super) fn on_balloons(&mut self) {
        let mut anim = false;
        for b in tray::take_balloons() {
            // The app's previous balloon goes (replaced, or taken back with empty text).
            anim |= notify::withdraw_tray(b.icon);
            if b.withdraw {
                continue;
            }
            // Real-time balloons only matter now: not over a game (Focus is checked later).
            if b.realtime && self.game_mode {
                continue;
            }
            let icon = match b.pixels {
                Some(px) => Icon::Image(px),
                None => Icon::Glyph(notify::G_BELL, notify::BLUE),
            };
            let group = if b.exe.is_empty() { b.app.to_lowercase() } else { b.exe.clone() };
            self.notify_post(New { group, app: b.app, title: b.title, body: b.text, icon, origin: Origin::Tray(b.icon) });
        }
        self.notify_center_refresh();
        if anim {
            self.start_anim();
        }
    }

    /// Once a day (start, the minute timer): the vault's dates that are today, one banner each.
    pub(super) fn notify_day(&mut self) {
        // An open Notification Center: "3m ago", a mute that is over, yesterday's that went.
        self.notify_center_refresh();
        let today = crate::features::today::today_number();
        if DAY_DONE.with(|d| d.get()) == today {
            return;
        }
        notify::new_day();
        self.notify_center_refresh();
        let done_before = std::fs::read_to_string(day_file()).ok().and_then(|s| s.trim().parse::<i64>().ok());
        DAY_DONE.with(|d| d.set(today));
        if done_before == Some(today) {
            return;
        }
        let _ = std::fs::write(day_file(), today.to_string());
        let events = self.wf.calendar_events();
        for e in events.into_iter().filter(|e| !e.approx && e.days == 0) {
            self.notify_post(New {
                group: "calendar".into(),
                app: "Calendar".into(),
                title: "Today".into(),
                body: e.what,
                icon: Icon::Glyph(notify::G_CALENDAR, notify::RED),
                origin: Origin::Aroot(Act::OpenDates),
            });
        }
    }

    /// `notify::WM_APP_NOTIFY`: a banner moves, was clicked or closed; Focus answered.
    pub(super) fn on_notify_message(&mut self, what: usize, arg: isize) {
        match what {
            notify::NOTIFY_ANIM if !self.game_mode => self.start_anim(),
            toasts::NOTIFY_TOASTS => self.on_toasts(),
            NOTIFY_TAKEOVER => self.set_notify_takeover(arg != 0),
            NOTIFY_TAKEOVER_DONE => self.takeover_on_done(arg >> 1, arg & 1 != 0),
            notify::NOTIFY_OPEN => self.notify_open(arg as u64),
            notify::NOTIFY_MUTE => {
                if let Some((key, app)) = notify::app_of(arg as u64) {
                    self.notify_request(Request::Mute(key, app));
                }
            }
            notify::NOTIFY_CLOSE => {
                let (n, anim) = notify::take(arg as u64);
                self.notify_closed(n.into_iter().collect());
                if anim {
                    self.start_anim();
                }
            }
            NOTIFY_FOCUS => {
                let ids = WAITING.with(|w| std::mem::take(&mut *w.borrow_mut()));
                // Focus on, or a game came in meanwhile: they stay in the list only. An open
                // Notification Center has them already (a banner would lie over it).
                if arg != 0 || self.game_mode || self.nc_open() {
                    return;
                }
                self.notify_layout();
                let bd = self._backdrop.as_ref();
                let mut anim = false;
                for id in ids {
                    anim |= notify::show(id, bd);
                }
                if anim {
                    self.start_anim();
                }
            }
            _ => {}
        }
    }

    /// Open what notification `id` is about; it leaves the list (macOS).
    fn notify_open(&mut self, id: u64) {
        let (n, anim) = notify::take(id);
        if anim {
            self.start_anim();
        }
        self.notify_center_refresh();
        let Some(n) = n else { return };
        if self.game_mode {
            return;
        }
        match n.origin {
            // The app is told after the user's click only (it usually shows its window).
            Origin::Tray(icon) => tray::balloon_event(icon, tray::NIN_BALLOONUSERCLICK),
            // The app opens as from Start (a toast's own launch arguments and buttons can't be
            // used from here); the toast leaves Windows' center as ours left the list.
            Origin::Toast(id) => {
                if let Some(aumid) = TOAST_APPS.with(|m| m.borrow_mut().remove(&id)) {
                    toasts::launch(aumid);
                }
                toasts::remove_toast(id);
            }
            Origin::Aroot(Act::OpenDates) => {
                let acts = self.wf.command(crate::features::CMD_TODAY_OPEN, 0);
                self.apply_wf(acts);
            }
            Origin::Aroot(Act::None) => {}
        }
    }

    /// The user cleared these (close button, Clear, Clear All): tray apps hear that their
    /// balloon was dismissed (`NIN_BALLOONTIMEOUT`, as when Explorer's balloon is closed).
    fn notify_closed(&mut self, notes: Vec<notify::Note>) {
        let mut helper = true;
        for n in notes {
            match n.origin {
                Origin::Tray(icon) => tray::balloon_event(icon, tray::NIN_BALLOONTIMEOUT),
                // Dismissed here = dismissed in Windows' notification center too.
                Origin::Toast(id) => {
                    TOAST_APPS.with(|m| m.borrow_mut().remove(&id));
                    // (A helper that doesn't answer isn't waited for once per toast.)
                    helper = helper && toasts::remove_toast(id);
                }
                Origin::Aroot(_) => {}
            }
        }
        self.notify_center_refresh();
    }

    /// The Notification Center: open it (or close it when it is open: Win+N and the clock's
    /// "Notifications…" row toggle it, as on macOS). For the shell-mode core's Win+N.
    pub fn open_notification_center(&mut self) {
        if self.game_mode {
            return;
        }
        if self.nc_open() {
            self.close_panel(true);
            return;
        }
        if self.menu.is_open() {
            self.close_menu(false);
        }
        self.panel.set_calendar_events(self.wf.calendar_events());
        self.panel.set_notifications(notify::groups(), notify::mutes());
        // Next to Explorer the apps' own toasts are in Windows' center: linked at the bottom.
        // With the takeover on, every toast is in ours already.
        self.panel.nc_windows_link = !notify::shell_mode() && !self.cfg.notify_takeover;
        self.with_bar(self.key_bar().unwrap_or(0), |a| a.open_panel_as(Seg::Clock, PanelKind::Notifications));
        // It lists what the banners show (and hangs where they do).
        if self.nc_open() && notify::leave_all() {
            self.start_anim();
        }
    }

    fn nc_open(&self) -> bool {
        self.panel.open && self.panel.kind == Some(PanelKind::Notifications)
    }

    /// The list changed: an open Notification Center shows it.
    fn notify_center_refresh(&mut self) {
        if self.nc_open() && !self.game_mode {
            self.panel.set_notifications(notify::groups(), notify::mutes());
            self.panel.refresh(&self.gfx, &self.pal);
            // Cards come, go and close up.
            if self.panel.take_anim() {
                self.start_anim();
            }
        }
    }

    /// What the Notification Center (or the Calendar's "Notifications…" row) asks for.
    pub(super) fn notify_request(&mut self, r: Request) {
        match r {
            Request::Center => self.open_notification_center(),
            Request::Windows => {
                self.close_panel(true);
                self.pending_keys = vec![0x5B, b'N' as u16];
                self.one_shot(TIMER_KEYS, 120);
            }
            Request::ClearAll | Request::ClearGroup(_) => {
                let (gone, anim) = match &r {
                    Request::ClearGroup(k) => notify::clear(Some(k)),
                    _ => notify::clear(None),
                };
                self.notify_closed(gone);
                if anim {
                    self.start_anim();
                }
            }
            Request::Open(id) => {
                self.close_panel(false);
                self.notify_open(id);
            }
            Request::Mute(key, app) => {
                let anim = notify::mute(&key, &app);
                self.notify_center_refresh();
                if anim {
                    self.start_anim();
                }
            }
            Request::Unmute(key) => {
                notify::unmute(&key);
                self.notify_center_refresh();
            }
            Request::Dismiss(id) => {
                let (n, anim) = notify::take(id);
                self.notify_closed(n.into_iter().collect());
                if anim {
                    self.start_anim();
                }
            }
        }
    }
}

/// An app's icon for its toasts: the logo the helper saved, else the shell's icon for the app.
fn toast_icon(aumid: &str, logo: &str) -> Option<Arc<crate::ui::icons::Pixels>> {
    if let Some(hit) = TOAST_ICONS.with(|m| m.borrow().get(aumid).cloned()) {
        return hit;
    }
    let px = (!logo.is_empty())
        .then(|| crate::ui::icons::load_image(logo, 64, 64))
        .flatten()
        .or_else(|| crate::ui::icons::load(&format!("shell:AppsFolder\\{aumid}"), 64))
        .map(Arc::new);
    TOAST_ICONS.with(|m| m.borrow_mut().insert(aumid.to_string(), px.clone()));
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takeover_requests() {
        let mut a = Asked { gen: 0, turning_on: false };
        // Two clicks while Windows asks: one "on", and its result counts.
        assert_eq!(a.ask(true), Todo::On(1));
        assert_eq!(a.ask(true), Todo::Nothing);
        assert!(a.done(1));
        assert!(!a.turning_on);
        // Off while turning on: the late result is dropped.
        assert_eq!(a.ask(true), Todo::On(2));
        assert_eq!(a.ask(false), Todo::Off);
        assert!(!a.done(2));
        // On, off, on: only the last "on" counts, and it is a new run.
        assert_eq!(a.ask(true), Todo::On(4));
        assert_eq!(a.ask(false), Todo::Off);
        assert_eq!(a.ask(true), Todo::On(6));
        assert!(!a.done(4));
        assert!(a.turning_on);
        assert!(a.done(6));
        assert!(!a.done(6));
    }
}
