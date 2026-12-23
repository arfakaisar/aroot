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
use crate::ui::icons::Pixels;
use crate::ui::notify::{self, Act, Icon, New, Origin, Place, Request};

/// wParam of `notify::WM_APP_NOTIFY` for Focus's answer (`devices::focus_ask`).
const NOTIFY_FOCUS: usize = 10;
/// wParam of `notify::WM_APP_NOTIFY`: turn the notification takeover on (lParam 1) or off (0)
/// (`aroot --notify-takeover on|off` posts this to the running instance).
pub const NOTIFY_TAKEOVER: usize = 21;
/// wParam of `notify::WM_APP_NOTIFY`: turning the takeover on finished (lParam = the request's
/// generation × 2 + 1 when done).
const NOTIFY_TAKEOVER_DONE: usize = 22;
/// wParam of `notify::WM_APP_NOTIFY`: an app's icon for its toasts is loaded (`LOADED`).
const NOTIFY_ICON: usize = 24;
/// The notification helper ended: start it once more.
pub(super) const TIMER_NOTIFY_HELPER: usize = 500;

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
    static TOAST_ICONS: RefCell<HashMap<String, Option<Arc<Pixels>>>> = RefCell::new(HashMap::new());
    /// Toasts waiting for their app's icon, in the order they came (app, note).
    static HELD: RefCell<Vec<(String, New)>> = const { RefCell::new(Vec::new()) };
    /// When the helper was last started again after it ended by itself.
    static RESTARTED: Cell<Option<u64>> = const { Cell::new(None) };
}

/// Loads the apps' icons (reading a file or asking the shell can take a while).
static ICON_LANE: crate::system::Serial = crate::system::Serial::new("aroot-toast-icon", true);
/// Icons just loaded (None: the app has none).
static LOADED: std::sync::Mutex<Vec<(String, Option<Pixels>)>> = std::sync::Mutex::new(Vec::new());

/// One icon being loaded. Whatever happens to it the notes waiting for it are shown: it says so
/// when it goes.
struct Loading {
    aumid: String,
    ctrl: isize,
    px: Option<Pixels>,
}

impl Loading {
    fn load(&mut self, logo: &str) {
        let file = (!logo.is_empty()).then(|| crate::ui::icons::load_image(logo, 64, 64)).flatten();
        self.px = file.or_else(|| crate::ui::icons::load(&format!("shell:AppsFolder\\{}", self.aumid), 64));
    }
}

impl Drop for Loading {
    fn drop(&mut self) {
        LOADED.lock().unwrap_or_else(|e| e.into_inner()).push((std::mem::take(&mut self.aumid), self.px.take()));
        unsafe {
            let _ = PostMessageW(Some(HWND(self.ctrl as *mut _)), notify::WM_APP_NOTIFY, WPARAM(NOTIFY_ICON), LPARAM(0));
        }
    }
}

/// The helper ended at `now` (ms): start it again? Once; when it ends again within ten minutes it
/// never will stay.
fn start_again(last: Option<u64>, now: u64) -> bool {
    last.is_none_or(|t| now.saturating_sub(t) >= 10 * 60_000)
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
        // Windows' banners are off, whatever config.ini says now (deleted, edited, not readable).
        if toasts::takeover_state().banners_off && !self.cfg.notify_takeover {
            if self.cfg.is_unreadable() {
                // Ours then, for this session (nothing is saved meanwhile).
                self.cfg.notify_takeover = true;
            } else {
                TAKEOVER_LANE.run(|| {
                    let _ = toasts::set_takeover(false);
                });
            }
        }
        toasts::set_on(self.cfg.notify_takeover);
        self.notify_helper();
    }

    /// The takeover is on: its helper runs, or Windows' own banners come back.
    pub(super) fn notify_helper(&mut self) {
        if self.cfg.notify_takeover && !toasts::start(ctrl_hwnd()) {
            self.helper_lost();
        }
    }

    /// The helper ended by itself, or can't be started. Once it is started again; then the takeover
    /// goes off, or no app's notification would show anywhere.
    fn helper_lost(&mut self) {
        // (While turning on: `takeover_on_done` starts it.)
        if !self.cfg.notify_takeover || ASKED.with(|a| a.borrow().turning_on) {
            return;
        }
        let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
        let why = toasts::why_not();
        if start_again(RESTARTED.get(), now) {
            log(&format!("notification takeover: {why}; one more try"));
            RESTARTED.set(Some(now));
            return self.one_shot(TIMER_NOTIFY_HELPER, 3000);
        }
        log(&format!("notification takeover: {why}; Windows shows its own banners again"));
        self.set_notify_takeover(false);
        set_on_error(Some(why));
        self.refresh_settings(false);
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
            RESTARTED.set(None);
            // Windows must keep the toasts it reads: the Notification Center part goes.
            self.takeover_parts_changed();
        }
        // (Also when it was on before: the helper may have ended meanwhile.)
        self.notify_helper();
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
                    // (The helper tells a toast again when it isn't sure we heard it.)
                    if TOAST_APPS.with(|m| m.borrow().contains_key(&t.id)) {
                        continue;
                    }
                    toasts::banners_off_for(&t.aumid);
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
                    let icon = Icon::Glyph(notify::G_BELL, notify::BLUE);
                    self.toast_post(t.aumid, t.logo, New { group, app: t.app, title: t.title, body: t.body, icon, origin: Origin::Toast(t.id) });
                }
                toasts::Event::Removed(id) => {
                    // Gone from Windows' center (the app took it back, or it was cleared there).
                    HELD.with(|h| h.borrow_mut().retain(|(_, n)| !matches!(n.origin, Origin::Toast(i) if i == id)));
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

    /// Post an app's toast with the app's icon: the logo the helper saved, else the shell's icon
    /// for the app. The first one waits until it is loaded.
    fn toast_post(&mut self, aumid: String, logo: String, mut n: New) {
        if let Some(px) = TOAST_ICONS.with(|m| m.borrow().get(&aumid).cloned()) {
            n.icon = px.map_or(n.icon, Icon::Image);
            return self.notify_post(n);
        }
        // (Nothing is loaded over a game: it only goes into the list.)
        if self.game_mode {
            return self.notify_post(n);
        }
        let first = HELD.with(|h| {
            let mut h = h.borrow_mut();
            h.push((aumid.clone(), n));
            h.iter().filter(|(a, _)| *a == aumid).count() == 1
        });
        if first {
            let mut l = Loading { aumid, ctrl: ctrl_hwnd().0 as isize, px: None };
            ICON_LANE.run(move || l.load(&logo));
        }
    }

    /// `NOTIFY_ICON`: the toasts that waited for it.
    fn on_toast_icons(&mut self) {
        for (aumid, px) in std::mem::take(&mut *LOADED.lock().unwrap_or_else(|e| e.into_inner())) {
            let px = px.map(Arc::new);
            TOAST_ICONS.with(|m| m.borrow_mut().insert(aumid.clone(), px.clone()));
            let ready: Vec<New> = HELD.with(|h| {
                let (now, wait) = h.take().into_iter().partition::<Vec<_>, _>(|(a, _)| *a == aumid);
                *h.borrow_mut() = wait;
                now.into_iter().map(|(_, n)| n).collect()
            });
            for mut n in ready {
                n.icon = px.clone().map_or(n.icon, Icon::Image);
                self.notify_post(n);
            }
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
            NOTIFY_ICON => self.on_toast_icons(),
            toasts::NOTIFY_HELPER_GONE if toasts::helper_ended(arg) => self.helper_lost(),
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
                toasts::remove_toasts(vec![id]);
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
        let mut toasts_gone = Vec::new();
        for n in notes {
            match n.origin {
                Origin::Tray(icon) => tray::balloon_event(icon, tray::NIN_BALLOONTIMEOUT),
                // Dismissed here = dismissed in Windows' notification center too.
                Origin::Toast(id) => {
                    TOAST_APPS.with(|m| m.borrow_mut().remove(&id));
                    toasts_gone.push(id);
                }
                Origin::Aroot(_) => {}
            }
        }
        toasts::remove_toasts(toasts_gone);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_helper_that_ended_is_started_once() {
        assert!(start_again(None, 5));
        assert!(!start_again(Some(1000), 4000));
        assert!(!start_again(Some(1000), 600_999));
        assert!(start_again(Some(1000), 601_000), "it ran for a while: another try");
    }

    #[test]
    fn an_icon_that_never_loads_still_reports() {
        drop(Loading { aumid: "a!b".into(), ctrl: 0, px: None });
        let l = std::mem::take(&mut *LOADED.lock().unwrap());
        assert!(l.len() == 1 && l[0].0 == "a!b" && l[0].1.is_none());
    }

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
