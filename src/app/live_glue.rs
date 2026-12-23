//! What the menu bar's live capsule shows (ADR-046), the timer, and their menus.
//!
//! No polling: Now Playing and the Bluetooth batteries tell us when they change, and only while
//! the bar shows and no game runs. A timer is one one-shot for its end, plus one for the next
//! change of the text (a whole minute; in the last minute a second) while it can be seen.

use super::*;
use crate::features::timer::{self, Timer};
use crate::system::btbattery;
use crate::system::controls::{self, MediaCmd, MediaInfo, MediaUser};
use crate::system::devices::BtKind;
use crate::ui::live::{Device, Live, Music, TimerView};
use crate::ui::notify::{Act, Icon, New, Origin};
use crate::ui::settings::Pane;

/// A Bluetooth battery level changed.
pub(super) const WM_APP_LIVE_BT: u32 = WM_APP + 580;

/// The capsule reads differently from now on.
pub(super) const TIMER_LIVE_TICK: usize = 480;
/// The user's timer is over (the only one of these that runs during a game).
pub(super) const TIMER_LIVE_END: usize = 481;
/// Music paused or gone for a while.
pub(super) const TIMER_LIVE_MUSIC: usize = 482;
/// Headphones were announced long enough.
pub(super) const TIMER_LIVE_DEVICE: usize = 483;

/// Start a timer (data = milliseconds), pause or resume it, more time (data), cancel it.
const CMD_TIMER_NEW: u32 = 251;
const CMD_TIMER_TOGGLE: u32 = 252;
const CMD_TIMER_ADD: u32 = 253;
const CMD_TIMER_CANCEL: u32 = 254;
/// The player (data = `PLAY`, ...).
const CMD_LIVE_MUSIC: u32 = 255;
const CMD_LIVE_BLUETOOTH: u32 = 256;
const CMD_LIVE_SETTINGS: u32 = 257;
const CMD_CLOCK_SETTINGS: u32 = 258;

const PLAY: isize = 0;
const NEXT: isize = 1;
const PREVIOUS: isize = 2;
const SHOW: isize = 3;

/// Paused music stays this long; a session that goes (the next track of some players) this long.
const PAUSED_MS: u32 = 60_000;
const GONE_MS: u32 = 1500;
/// How long headphones show after connecting.
const DEVICE_MS: u32 = 7000;
/// What is found this soon after we start to listen was connected before.
const BASELINE: Duration = Duration::from_secs(8);

const G_TIMER: char = '\u{E916}';
const ORANGE: (f32, f32, f32) = (1.0, 0.58, 0.0);

#[derive(Default)]
pub(super) struct LiveState {
    timer: Option<Timer>,
    /// It ended while nothing could be shown (when, how long it was).
    ended: Option<(u64, u64)>,
    media: Option<MediaInfo>,
    /// The music shows: it played since we listen, and isn't paused for long.
    playing: bool,
    /// The player is gone for the moment: TIMER_LIVE_MUSIC runs with GONE_MS.
    gone: bool,
    /// Bluetooth headphones and speakers connected so far.
    known: Vec<String>,
    device: Option<Device>,
    /// What we listen to: (the bar shows, Now Playing, Bluetooth).
    on: Cell<(bool, bool, bool)>,
    since: Cell<Option<Instant>>,
    /// We began to listen (again): what we knew is from before, its timers are gone.
    fresh: Cell<bool>,
    recheck: bool,
}

/// The headphones and speakers of `all`.
fn audio(all: Vec<btbattery::BtBattery>) -> Vec<Device> {
    all.into_iter().filter(|b| matches!(b.kind, BtKind::Headphones | BtKind::Speaker)).map(|b| Device { name: b.name, kind: b.kind, level: b.level }).collect()
}

/// The one of `now` to announce: connected since `known` was taken.
fn newcomer(known: &[String], now: &[Device]) -> Option<Device> {
    now.iter().find(|d| !known.contains(&d.name)).cloned()
}

/// "Blinding Lights – The Weeknd"; None = the player names neither.
fn song(m: &MediaInfo) -> Option<String> {
    let t = [m.title.trim(), m.artist.trim()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" \u{2013} ");
    (!t.is_empty()).then_some(t)
}

fn short(t: &str) -> String {
    const MAX: usize = 44;
    if t.chars().count() <= MAX {
        return t.trim().to_string();
    }
    format!("{}\u{2026}", t.chars().take(MAX - 1).collect::<String>().trim_end())
}

/// The timers to start from a menu.
fn presets() -> Vec<MenuItem> {
    timer::PRESETS
        .iter()
        .map(|&m| {
            let ms = m as u64 * 60_000;
            let name = timer::words(ms);
            // "10 Minutes": menu items are in title case.
            let name = name.split(' ').map(|w| w[..1].to_uppercase() + &w[1..]).collect::<Vec<_>>().join(" ");
            MenuItem::new(name, CMD_TIMER_NEW).data(ms as isize)
        })
        .collect()
}

/// The menus (plain data, so they can be drawn off-screen too).
impl LiveState {
    fn timer_items(&self) -> Vec<MenuItem> {
        let Some(t) = &self.timer else { return Vec::new() };
        let title = match t.end() {
            Some(end) => format!("Timer, Ends at {}", timer::clock(end)),
            None => format!("Timer, {} Left", timer::text(t.left(timer::now()), true)),
        };
        vec![
            MenuItem::header(title),
            MenuItem::new(if t.paused() { "Resume" } else { "Pause" }, CMD_TIMER_TOGGLE),
            MenuItem::new("Add 1 Minute", CMD_TIMER_ADD).data(60_000),
            MenuItem::new("Add 5 Minutes", CMD_TIMER_ADD).data(300_000),
            MenuItem::new("Cancel Timer", CMD_TIMER_CANCEL),
        ]
    }

    /// The capsule's menu: the controls of everything in it.
    pub(super) fn items(&self) -> Vec<MenuItem> {
        let mut v: Vec<MenuItem> = Vec::new();
        if let Some(d) = &self.device {
            v.push(MenuItem::header(format!("{}, {}%", short(&d.name), d.level)));
            v.push(MenuItem::new("Bluetooth Settings\u{2026}", CMD_LIVE_BLUETOOTH));
            v.push(MenuItem::sep());
        }
        let t = self.timer_items();
        if !t.is_empty() {
            v.extend(t);
            v.push(MenuItem::sep());
        }
        if let Some(m) = self.media.as_ref().filter(|_| self.playing) {
            v.push(MenuItem::header(song(m).map_or("Now Playing".into(), |t| short(&t))));
            v.push(MenuItem::new(if m.playing { "Pause" } else { "Play" }, CMD_LIVE_MUSIC).data(PLAY).enabled(m.can.play));
            v.push(MenuItem::new("Next Track", CMD_LIVE_MUSIC).data(NEXT).enabled(m.can.next));
            v.push(MenuItem::new("Previous Track", CMD_LIVE_MUSIC).data(PREVIOUS).enabled(m.can.prev));
            v.push(MenuItem::new(if m.app.trim().is_empty() { "Show Player".into() } else { format!("Show {}", short(&m.app)) }, CMD_LIVE_MUSIC).data(SHOW));
            v.push(MenuItem::sep());
        }
        v.push(MenuItem::submenu("New Timer", presets()));
        v.push(MenuItem::sep());
        v.push(MenuItem::new("Menu Bar Settings\u{2026}", CMD_LIVE_SETTINGS));
        v
    }

    /// Right click on the clock: the timer.
    pub(super) fn clock_items(&self) -> Vec<MenuItem> {
        let mut v = self.timer_items();
        if v.is_empty() {
            v.push(MenuItem::header("Start a Timer"));
            v.extend(presets());
        } else {
            v.push(MenuItem::submenu("New Timer", presets()));
        }
        v.push(MenuItem::sep());
        v.push(MenuItem::new("Date & Time Settings\u{2026}", CMD_CLOCK_SETTINGS));
        v
    }

    /// Off-screen renders: everything at once, and the clock's menu without a timer.
    #[cfg(aroot_dev)]
    pub(super) fn samples() -> [(String, Vec<MenuItem>); 2] {
        let now = timer::now();
        let all = LiveState {
            timer: Some(Timer::start(18 * 60_000, now)),
            media: Some(MediaInfo { title: "Blinding Lights".into(), artist: "The Weeknd".into(), app: "Spotify".into(), playing: true, art: None, ..Default::default() }),
            playing: true,
            device: Some(Device { name: "AirPods Pro".into(), kind: BtKind::Headphones, level: 80 }),
            ..Default::default()
        };
        [("live".into(), all.items()), ("live-clock".into(), LiveState::default().clock_items())]
    }
}

impl App {
    /// At start: the timer a former session left.
    pub(super) fn live_start(&mut self) {
        let Some(t) = timer::load() else { return };
        if t.done(timer::now()) {
            timer::save(None);
            // Over while Aroot wasn't running: said, without the sound.
            self.live.ended = t.end().map(|e| (e, t.total));
            self.live_refresh();
        } else {
            self.live.timer = Some(t);
            self.live_arm_end();
        }
    }

    /// The bar shows or hides, a game came or went, a setting changed: what we listen to.
    /// (`status_watch` calls this for each of them.)
    pub(super) fn live_watch(&self, shown: bool) {
        // (Nor behind the lock screen, ADR-037: `session_leave` and `session_back` come by here.)
        let seen = !self.game_mode && !super::session::away();
        let shown = shown && seen;
        // A game on another display: the capsule only names the timer's end.
        let listen = shown && self.cfg.live_capsule && !self.staged();
        let want = (shown, listen && self.cfg.live_music, listen);
        let was = self.live.on.replace(want);
        if want.1 != was.1 {
            controls::media_watch(MediaUser::MenuBar, want.1);
        }
        if want.2 != was.2 {
            self.live.since.set(want.2.then(Instant::now));
            self.live.fresh.set(want.2);
            btbattery::watch((ctrl_hwnd().0 as isize, WM_APP_LIVE_BT, 0), want.2);
        }
        if !want.2 {
            self.kill(TIMER_LIVE_MUSIC);
            self.kill(TIMER_LIVE_DEVICE);
        }
        if !shown {
            self.kill(TIMER_LIVE_TICK);
        }
        // (Drawn from the message loop: this runs while windows are being shown.)
        if (shown && want != was) || (self.live.ended.is_some() && seen) {
            self.one_shot(TIMER_LIVE_TICK, 10);
        }
    }

    /// The PC woke up: one-shots may have slept through it.
    pub(super) fn live_resumed(&mut self) {
        self.live_arm_end();
        self.live_refresh();
    }

    /// After a pause in listening: headphones from before are no news, and music that isn't
    /// playing gets its minute again.
    fn live_catch_up(&mut self) {
        if self.live.fresh.take() {
            self.live.device = None;
            // (The Batteries widget may have had the list all along: then nobody tells it again.)
            self.live.known = audio(btbattery::latest()).into_iter().map(|d| d.name).collect();
            self.live.recheck = true;
        }
    }

    fn live_arm_end(&self) {
        match self.live.timer.as_ref().filter(|t| !t.paused()) {
            Some(t) => self.one_shot(TIMER_LIVE_END, (t.left(timer::now()) as u32).max(1)),
            None => self.kill(TIMER_LIVE_END),
        }
    }

    /// One of the capsule's timers.
    pub(super) fn on_live_timer(&mut self, id: usize) {
        self.kill(id);
        match id {
            TIMER_LIVE_END => self.live_end(),
            TIMER_LIVE_MUSIC => {
                (self.live.playing, self.live.gone) = (false, false);
                self.live_refresh();
            }
            TIMER_LIVE_DEVICE => {
                self.live.device = None;
                self.live_refresh();
            }
            _ => self.live_refresh(),
        }
    }

    fn live_end(&mut self) {
        let now = timer::now();
        let Some(t) = self.live.timer.filter(|t| !t.paused()) else { return };
        if !t.done(now) {
            // The PC's clock was set back.
            return self.live_arm_end();
        }
        self.live.timer = None;
        timer::save(None);
        timer::chime();
        // (The banner waits until the game is gone; the sound is what the user asked for.)
        self.live.ended = t.end().map(|e| (e, t.total));
        self.live_refresh();
    }

    /// Put what runs into the bar, and wake up when it reads differently.
    fn live_refresh(&mut self) {
        self.kill(TIMER_LIVE_TICK);
        // (A banner behind the lock screen would be gone before anybody is back.)
        if self.game_mode || super::session::away() {
            return;
        }
        self.live_catch_up();
        let now = timer::now();
        if let Some((end, total)) = self.live.ended.take() {
            let mut words = timer::words(total);
            words[..1].make_ascii_uppercase();
            let late = now.saturating_sub(end) > 60_000;
            let body = if late { format!("{words}, ended at {}", timer::clock(end)) } else { words };
            self.notify_post(New { group: "timer".into(), app: "Timer".into(), title: "Timer Done".into(), body, icon: Icon::Glyph(G_TIMER, ORANGE), origin: Origin::Aroot(Act::None) });
        }
        let (shown, music, listen) = self.live.on.get();
        if !shown {
            return;
        }
        if !music {
            (self.live.media, self.live.playing) = (None, false);
        }
        if !listen {
            self.live.device = None;
            self.live.known.clear();
        }
        let staged = self.staged();
        let live = if self.cfg.live_capsule {
            Live {
                device: self.live.device.clone(),
                timer: self.live.timer.as_ref().map(|t| TimerView {
                    text: match t.end().filter(|_| staged) {
                        Some(end) => format!("until {}", timer::clock(end)),
                        None => timer::text(t.left(now), t.paused()),
                    },
                    part: t.left(now) as f32 / t.total.max(1) as f32,
                    paused: t.paused(),
                }),
                music: self.live.media.as_ref().filter(|_| self.live.playing).map(|m| Music { title: m.title.trim().to_string(), playing: m.playing, art: m.art.clone() }),
            }
        } else {
            Live::default()
        };
        // (The PC's clock may have been set: the end moves with it.)
        self.live_arm_end();
        // (A little late rather than early: an early one would find the old text.)
        if let Some(ms) = self.live.timer.as_ref().filter(|_| self.cfg.live_capsule && !staged).and_then(|t| t.next_change(now)) {
            self.one_shot(TIMER_LIVE_TICK, ms as u32 + 15);
        }
        // (The other displays' bars take it over in `render_bar`.)
        if let Some(b) = self.bar.as_mut().filter(|b| b.live != live) {
            b.live = live;
            self.render_bar();
        }
    }

    /// Now Playing changed (`settings_results` sees every result first).
    pub(super) fn live_media(&mut self, results: &[controls::Res]) {
        let Some(m) = results.iter().rev().find_map(|r| if let controls::Res::Media(m) = r { Some(m) } else { None }) else { return };
        if !self.live.on.get().1 {
            return;
        }
        self.live_catch_up();
        // (A player that comes back paused gets the minute of paused music too.)
        let back = std::mem::take(&mut self.live.gone);
        let was = std::mem::take(&mut self.live.recheck) || back || self.live.media.as_ref().is_some_and(|m| m.playing);
        match m {
            Some(m) => {
                if m.playing {
                    self.kill(TIMER_LIVE_MUSIC);
                    self.live.playing = true;
                } else if was && self.live.playing {
                    self.one_shot(TIMER_LIVE_MUSIC, PAUSED_MS);
                }
                self.live.media = Some(m.clone());
            }
            // The last thing it said stays until the next track is there, or it is really over.
            None if self.live.playing => {
                self.one_shot(TIMER_LIVE_MUSIC, GONE_MS);
                self.live.gone = true;
                if let Some(m) = &mut self.live.media {
                    m.playing = false;
                }
                return;
            }
            None => self.live.media = None,
        }
        self.live_refresh();
    }

    /// `WM_APP_LIVE_BT`: headphones that weren't there before show for a few seconds.
    pub(super) fn on_live_bluetooth(&mut self) {
        if self.game_mode || !self.live.on.get().2 {
            return;
        }
        self.live_catch_up();
        let now = audio(btbattery::latest());
        let settled = self.live.since.get().is_some_and(|t| t.elapsed() >= BASELINE);
        if let Some(d) = newcomer(&self.live.known, &now).filter(|_| settled) {
            self.live.device = Some(d);
            self.one_shot(TIMER_LIVE_DEVICE, DEVICE_MS);
        } else if let Some(name) = self.live.device.as_ref().map(|d| d.name.clone()) {
            // Another level, or gone again.
            self.live.device = now.iter().find(|d| d.name == name).cloned();
        }
        self.live.known = now.into_iter().map(|d| d.name).collect();
        self.live_refresh();
    }

    fn live_timer_changed(&mut self) {
        timer::save(self.live.timer.as_ref());
        self.live_arm_end();
        self.live_refresh();
    }

    /// `aroot --timer`, Spotlight or a menu: start a timer (it replaces a running one), or cancel
    /// it (None). Also during a game: a timer is only a time to remember.
    pub(super) fn set_timer(&mut self, ms: Option<u64>) {
        self.live.timer = ms.map(|ms| Timer::start(ms, timer::now()));
        self.live_timer_changed();
    }

    /// What the tip of the capsule says.
    pub(super) fn live_tip(&self) -> Option<String> {
        if let Some(d) = &self.live.device {
            return Some(format!("{}: {}%", d.name, d.level));
        }
        if let Some(t) = &self.live.timer {
            return Some(match t.end() {
                Some(end) => format!("Timer, ends at {}", timer::clock(end)),
                None => "Timer, paused".into(),
            });
        }
        song(self.live.media.as_ref()?)
    }

    /// The commands of these menus. true = it was one.
    pub(super) fn live_command(&mut self, cmd: u32, data: isize) -> bool {
        match cmd {
            CMD_TIMER_NEW => self.set_timer(Some(data.max(0) as u64)),
            CMD_TIMER_CANCEL => self.set_timer(None),
            // (It may have ended while its menu was open.)
            CMD_TIMER_TOGGLE | CMD_TIMER_ADD => {
                if let Some(t) = &mut self.live.timer {
                    match cmd {
                        CMD_TIMER_TOGGLE => t.toggle(timer::now()),
                        _ => t.add(data.max(0) as u64, timer::now()),
                    }
                    self.live_timer_changed();
                }
            }
            CMD_LIVE_MUSIC => match data {
                PLAY => controls::media_cmd(MediaCmd::PlayPause),
                NEXT => controls::media_cmd(MediaCmd::Next),
                PREVIOUS => controls::media_cmd(MediaCmd::Prev),
                _ => {
                    if let Some(m) = self.live.media.clone() {
                        self.show_player(&m);
                    }
                }
            },
            CMD_LIVE_BLUETOOTH => self.open_settings(Pane::Bluetooth),
            CMD_LIVE_SETTINGS => self.open_settings(Pane::ControlCenter),
            CMD_CLOCK_SETTINGS => shell::open_async("ms-settings:dateandtime", None),
            _ => return false,
        }
        true
    }

    /// The capsule's switches in System Settings changed.
    pub(super) fn live_config(&mut self) {
        self.status_link();
        self.live_refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_headphones_are_announced() {
        let b = |name: &str, kind, level| btbattery::BtBattery { name: name.into(), kind, level };
        let now = audio(vec![b("Mouse", BtKind::Mouse, 50), b("Buds", BtKind::Headphones, 80), b("Boom", BtKind::Speaker, 30)]);
        assert_eq!(now.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["Buds", "Boom"]);
        assert_eq!(newcomer(&["Boom".into()], &now).unwrap().name, "Buds");
        assert!(newcomer(&["Boom".into(), "Buds".into()], &now).is_none());
        assert!(newcomer(&[], &[]).is_none());
    }

    #[test]
    fn menu_texts() {
        assert_eq!(presets().iter().map(|i| i.label.as_str()).take(3).collect::<Vec<_>>(), ["1 Minute", "3 Minutes", "5 Minutes"]);
        assert_eq!(presets().last().unwrap().label, "1 Hour");
        assert_eq!(short(" Song "), "Song");
        assert_eq!(short(&"\u{e9}".repeat(60)).chars().count(), 44);
    }
}
