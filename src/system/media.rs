//! Now Playing (Windows' media sessions, `Windows.Media.Control`): which player is shown, what it
//! plays and where it is in it, the commands to it, and the players to choose from.
//!
//! Everything runs on the `MISC` worker, only while the Control Center, a widget or the menu
//! bar's live capsule needs it (`MediaUser`), from the sessions' own events. The list of players and the position are only read (and their events
//! only subscribed to) while the Now Playing view is open (`media_detail`).
//!
//! The player shown stays shown while it plays, also when Windows makes another one current (a
//! video opened in a browser while music plays), and the commands go to it (`choose`).

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::channel;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    CurrentSessionChangedEventArgs, GlobalSystemMediaTransportControlsSession as MediaSession, GlobalSystemMediaTransportControlsSessionManager as MediaManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus, MediaPropertiesChangedEventArgs, PlaybackInfoChangedEventArgs, SessionsChangedEventArgs,
    TimelinePropertiesChangedEventArgs,
};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;

use super::controls::{after, coalesced, post, wait, Res, MISC};
use super::devices::{decode_art, Art};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaInfo {
    pub title: String,
    pub artist: String,
    /// Friendly name of the playing app.
    pub app: String,
    pub playing: bool,
    /// Artwork (decoded on the worker; `None` = the app gives none).
    pub art: Option<Art>,
    /// Which app plays: its AppUserModelID, or the name of its exe (desktop apps without one).
    pub app_id: String,
    pub can: MediaCan,
    /// Where it is in the track. None = not asked for (`media_detail`), or the player gives none
    /// that makes sense (a live stream).
    pub timeline: Option<Timeline>,
    /// The players there are, the one shown included (only with `media_detail`).
    pub sources: Vec<MediaSource>,
}

/// What the player takes right now (a radio stream has no next track). Everything, unless it
/// says otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaCan {
    pub prev: bool,
    pub play: bool,
    pub next: bool,
}

impl Default for MediaCan {
    fn default() -> Self {
        MediaCan { prev: true, play: true, next: true }
    }
}

/// A player to choose from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaSource {
    pub id: usize,
    pub app: String,
    pub title: String,
    pub playing: bool,
    /// The one Now Playing shows.
    pub shown: bool,
}

/// Where a player is in its track, in seconds from the track's start.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timeline {
    pub len: f64,
    /// The position at `at`; from there it goes on by itself while playing (`now`).
    pos: f64,
    at: Instant,
    rate: f64,
    /// The player lets the position be changed.
    pub seek: bool,
    /// What the player calls the track's start (nearly always 0).
    start: f64,
}

impl Timeline {
    /// For the tests and the off-screen renders.
    #[cfg(any(test, aroot_dev))]
    pub fn new(len: f64, pos: f64, seek: bool) -> Timeline {
        Timeline { len, pos, at: Instant::now(), rate: 1.0, seek, start: 0.0 }
    }

    /// The position now (s).
    pub fn now(&self, playing: bool) -> f64 {
        let on = if playing { self.at.elapsed().as_secs_f64() * self.rate } else { 0.0 };
        (self.pos + on).clamp(0.0, self.len)
    }

    /// Put it at `pos` (the user moved it: shown at once).
    pub fn put(&mut self, pos: f64) {
        self.pos = pos.clamp(0.0, self.len);
        self.at = Instant::now();
    }

    /// Hold the position while the player is paused or goes on from here (play / pause pressed).
    pub fn rest(&mut self, playing: bool) {
        let p = self.now(playing);
        self.put(p);
    }

    /// Milliseconds until the shown second changes.
    pub fn next_second(&self, playing: bool) -> u32 {
        let p = self.now(playing);
        (((p.floor() + 1.0 - p) / self.rate * 1000.0).ceil() as u32).clamp(20, 2000)
    }
}

/// What a session reports about its position (seconds).
#[derive(Clone, Copy, Debug, Default)]
struct Raw {
    start: f64,
    end: f64,
    pos: f64,
    /// Seconds since the position was true (None = the player doesn't say).
    age: Option<f64>,
    rate: f64,
    seek: bool,
}

/// The timeline, if it makes sense: some players report an empty range, an endless one (live
/// streams) or a position from long ago. Pure: unit tested.
fn sane(r: Raw, playing: bool) -> Option<Timeline> {
    let len = r.end - r.start;
    let rate = if r.rate.is_finite() && r.rate > 0.05 && r.rate < 20.0 { r.rate } else { 1.0 };
    let pos = r.pos - r.start;
    if !(len.is_finite() && pos.is_finite()) || !(1.0..=24.0 * 3600.0).contains(&len) || pos < -1.0 || pos > len + 1.0 {
        return None;
    }
    // (A clock set back meanwhile: as if just reported.)
    let on = if playing { r.age.unwrap_or(0.0).max(0.0) * rate } else { 0.0 };
    // Past the end by far: the player stopped reporting.
    if pos + on > len + 10.0 {
        return None;
    }
    Some(Timeline { len, pos: (pos + on).clamp(0.0, len), at: Instant::now(), rate, seek: r.seek, start: r.start })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MediaCmd {
    Prev,
    PlayPause,
    Next,
}

/// The player shown (`choose`).
#[derive(Clone, Debug, PartialEq)]
struct Held {
    id: usize,
    app: String,
    /// The user chose it, or pressed one of its buttons here: it stays when it is paused.
    by_user: bool,
    /// Another one that was playing already then: it doesn't take over just by going on.
    base: Option<usize>,
}

/// A session as `choose` needs it.
#[derive(Clone, Debug)]
struct Seen {
    id: usize,
    app: String,
    playing: bool,
}

/// Which player to show. The one shown stays while it plays; one the user chose or controlled
/// also while it is paused, until another starts to play. Else Windows' current one. Pure: unit
/// tested.
fn choose(seen: &[Seen], current: Option<usize>, held: Option<&Held>) -> Option<Held> {
    let find = |id: usize| seen.iter().find(|s| s.id == id);
    let now = current.and_then(find).or_else(|| seen.iter().find(|s| s.playing)).or(seen.first())?;
    if let Some(h) = held {
        // (Asked again after a pause, Windows hands out new sessions: the app's playing one.)
        if let Some(s) = find(h.id).or_else(|| seen.iter().find(|s| s.app == h.app && s.playing)) {
            let other = Some(now).filter(|n| n.id != s.id && n.playing).map(|n| n.id);
            let base = if s.playing { other } else { h.base.filter(|b| find(*b).is_some_and(|b| b.playing)) };
            if s.playing || (h.by_user && (other.is_none() || other == base)) {
                return Some(Held { id: s.id, app: s.app.clone(), by_user: h.by_user, base });
            }
        }
    }
    Some(Held { id: now.id, app: now.app.clone(), by_user: false, base: None })
}

/// The events of one session we listen to; dropped = unsubscribed.
struct Sub {
    s: MediaSession,
    /// (Track, position) events too, next to play / pause.
    wants: (bool, bool),
    play: Option<i64>,
    track: Option<i64>,
    time: Option<i64>,
}

impl Sub {
    fn new(s: &MediaSession, wants: (bool, bool)) -> Sub {
        let play = s
            .PlaybackInfoChanged(&TypedEventHandler::<MediaSession, PlaybackInfoChangedEventArgs>::new(|_, _| {
                media_refresh();
                Ok(())
            }))
            .ok();
        let track = wants.0.then(|| {
            s.MediaPropertiesChanged(&TypedEventHandler::<MediaSession, MediaPropertiesChangedEventArgs>::new(|_, _| {
                media_refresh();
                Ok(())
            }))
            .ok()
        });
        let time = wants.1.then(|| {
            s.TimelinePropertiesChanged(&TypedEventHandler::<MediaSession, TimelinePropertiesChangedEventArgs>::new(|_, _| {
                media_refresh();
                Ok(())
            }))
            .ok()
        });
        Sub { s: s.clone(), wants, play, track: track.flatten(), time: time.flatten() }
    }
}

impl Drop for Sub {
    fn drop(&mut self) {
        if let Some(t) = self.play {
            let _ = self.s.RemovePlaybackInfoChanged(t);
        }
        if let Some(t) = self.track {
            let _ = self.s.RemoveMediaPropertiesChanged(t);
        }
        if let Some(t) = self.time {
            let _ = self.s.RemoveTimelinePropertiesChanged(t);
        }
    }
}

#[derive(Default)]
struct MediaWatch {
    mgr: Option<MediaManager>,
    /// Another current session; sessions came or went.
    tokens: (Option<i64>, Option<i64>),
    subs: Vec<Sub>,
    watching: bool,
    /// The Now Playing view is open: the position and the list of players too.
    detail: bool,
    held: Option<Held>,
    /// Windows' current session at the last look.
    current: Option<usize>,
    /// The sessions of the last look.
    list: Vec<Known>,
    /// The last id given (`numbered`).
    last_id: usize,
    /// Artwork of the last track ("app|title|artist") and the size asked for, decoded once.
    art: Option<(String, u32, Option<Art>)>,
}

thread_local! {
    static MEDIA: RefCell<MediaWatch> = RefCell::new(MediaWatch::default());
}

/// The worker holds media subscriptions while Now Playing is watched.
pub(super) fn busy() -> bool {
    MEDIA.with(|m| {
        let m = m.borrow();
        m.watching || m.tokens != (None, None) || !m.subs.is_empty()
    })
}

/// The app whose player was shown last, for when the worker has gone meanwhile.
static KEPT: Mutex<Option<String>> = Mutex::new(None);

pub(super) fn release() {
    let last = MEDIA.with(|m| m.take()).held.take();
    if let Some(h) = last {
        *KEPT.lock().unwrap_or_else(|e| e.into_inner()) = Some(h.app);
    }
}

static MEDIA_QUERY: AtomicBool = AtomicBool::new(false);

fn media_refresh() {
    coalesced(&MEDIA_QUERY, &MISC, || {
        // Queued before the panel closed: nothing to show any more.
        if MEDIA.with(|m| m.borrow().watching) {
            post(Res::Media(media_query()));
        }
    });
}

/// A session with the id it keeps from look to look.
#[derive(Clone)]
struct Known {
    id: usize,
    app: String,
    s: MediaSession,
}

/// Ids for the sessions `now` (COM identity, app), given those of the last look: the same object
/// keeps its id, and so does an app whose session came back as a new object. (Not the app alone:
/// Chrome and Edge give every media tab its own session under one app id.) Pure: unit tested.
fn numbered(old: &[(usize, usize, String)], now: &[(usize, String)], last: &mut usize) -> Vec<usize> {
    let mut left: Vec<&(usize, usize, String)> = old.iter().filter(|o| !now.iter().any(|n| n.0 == o.1)).collect();
    now.iter()
        .map(|(obj, app)| {
            if let Some(o) = old.iter().find(|o| o.1 == *obj) {
                return o.0;
            }
            match left.iter().position(|o| o.2 == *app) {
                Some(k) => left.remove(k).0,
                None => {
                    *last += 1;
                    *last
                }
            }
        })
        .collect()
}

/// COM identity = the IUnknown pointer.
fn object(s: &MediaSession) -> usize {
    s.cast::<IUnknown>().map(|u| u.as_raw() as usize).unwrap_or(0)
}

fn app_of(s: &MediaSession) -> String {
    s.SourceAppUserModelId().map(|s| s.to_string()).unwrap_or_default()
}

fn plays(s: &MediaSession) -> bool {
    s.GetPlaybackInfo().and_then(|p| p.PlaybackStatus()).is_ok_and(|p| p == PlaybackStatus::Playing)
}

/// It plays, or is between two tracks: another player doesn't take over in that moment.
fn goes_on(s: &MediaSession) -> bool {
    s.GetPlaybackInfo().and_then(|p| p.PlaybackStatus()).is_ok_and(|p| p == PlaybackStatus::Playing || p == PlaybackStatus::Changing)
}

impl MediaWatch {
    fn manager(&mut self) -> Option<MediaManager> {
        if self.mgr.is_none() {
            self.mgr = wait!(MediaManager::RequestAsync(), 5000);
        }
        self.mgr.clone()
    }

    /// The session to show, and whether it is Windows' current one.
    fn shown(&mut self) -> Option<(Known, bool)> {
        let mgr = self.manager()?;
        let current = mgr.GetCurrentSession().ok();
        let mut now: Vec<MediaSession> = mgr.GetSessions().map(|v| (0..v.Size().unwrap_or(0)).filter_map(|i| v.GetAt(i).ok()).collect()).unwrap_or_default();
        // (The current one as the list has it.)
        let cur = current.as_ref().map(object);
        let cur_app = current.as_ref().map(app_of);
        let at = now.iter().position(|s| Some(object(s)) == cur).or_else(|| now.iter().position(|s| Some(app_of(s)) == cur_app));
        let at = at.or_else(|| {
            now.push(current?);
            Some(now.len() - 1)
        });
        let keys: Vec<(usize, String)> = now.iter().map(|s| (object(s), app_of(s))).collect();
        let old: Vec<(usize, usize, String)> = self.list.iter().map(|k| (k.id, object(&k.s), k.app.clone())).collect();
        let ids = numbered(&old, &keys, &mut self.last_id);
        let list: Vec<Known> = now.into_iter().zip(keys).zip(ids).map(|((s, (_, app)), id)| Known { id, app, s }).collect();
        let cur = at.map(|i| list[i].id);
        self.current = cur;
        let seen: Vec<Seen> = list.iter().map(|k| Seen { id: k.id, app: k.app.clone(), playing: goes_on(&k.s) }).collect();
        if self.held.is_none() {
            // (No session has the id 0: it is found by its app, if that one plays.)
            self.held = KEPT.lock().unwrap_or_else(|e| e.into_inner()).take().map(|app| Held { id: 0, app, by_user: false, base: None });
        }
        // Nothing there now: what was held may come back.
        if let Some(h) = choose(&seen, cur, self.held.as_ref()) {
            self.held = Some(h);
        } else if self.held.as_ref().is_some_and(|h| h.by_user) {
            self.held = None;
        }
        self.list = list;
        let id = self.held.as_ref()?.id;
        let k = self.list.iter().find(|k| k.id == id)?.clone();
        Some((k, cur == Some(id)))
    }

    /// Listen to the shown session, to Windows' current one (it may take over when it starts to
    /// play) and, for the list of players, to all of them.
    fn subscribe(&mut self, shown: usize) {
        let detail = self.detail;
        let mut old = std::mem::take(&mut self.subs);
        for k in &self.list {
            let (id, obj) = (k.id, object(&k.s));
            let wants = if id == shown {
                (true, detail)
            } else if detail || self.current == Some(id) {
                (detail, false)
            } else {
                continue;
            };
            let sub = match old.iter().position(|o| object(&o.s) == obj && o.wants == wants) {
                Some(i) => old.swap_remove(i),
                None => Sub::new(&k.s, wants),
            };
            self.subs.push(sub);
        }
    }

    /// The user used the player that is shown.
    fn used(&mut self) {
        if let Some(h) = &mut self.held {
            h.by_user = true;
        }
    }
}

fn media_query() -> Option<MediaInfo> {
    MEDIA.with(|m| {
        let mut m = m.borrow_mut();
        let Some((Known { id: shown, app: aumid, s: session }, _)) = m.shown() else {
            m.subs.clear();
            return None;
        };
        if m.watching {
            m.subscribe(shown);
        }
        let info = session.GetPlaybackInfo().ok();
        let playing = info.as_ref().and_then(|p| p.PlaybackStatus().ok()) == Some(PlaybackStatus::Playing);
        let controls = info.as_ref().and_then(|p| p.Controls().ok());
        let can = controls.as_ref().map_or(MediaCan::default(), |c| {
            let on = |r: Result<bool>| r.unwrap_or(true);
            // Our button toggles: a player that only takes Play or Pause by itself gets the one
            // that fits (`media_cmd` falls back to the media key).
            let now = if playing { c.IsPauseEnabled() } else { c.IsPlayEnabled() };
            MediaCan { prev: on(c.IsPreviousEnabled()), play: on(c.IsPlayPauseToggleEnabled()) || on(now), next: on(c.IsNextEnabled()) }
        });
        let props = wait!(session.TryGetMediaPropertiesAsync(), 2500);
        let title = props.as_ref().and_then(|p| p.Title().ok()).map(|s| s.to_string()).unwrap_or_default();
        let artist = props.as_ref().and_then(|p| p.Artist().ok()).map(|s| s.to_string()).unwrap_or_default();
        // (One the user chose shows also when it has nothing loaded.)
        let chosen = m.detail && m.held.as_ref().is_some_and(|h| h.by_user);
        if title.is_empty() && !playing && !chosen {
            return None;
        }
        // 288 px covers the widget's and the module's artwork up to 200 % scaling; the Now
        // Playing view shows it larger.
        let size = if m.detail { 480 } else { 288 };
        let key = format!("{aumid}|{title}|{artist}");
        let art = match &m.art {
            Some((k, had, a)) if *k == key && *had >= size => a.clone(),
            _ => {
                let a = props.as_ref().and_then(|p| p.Thumbnail().ok()).and_then(|t| decode_art(&t, size));
                // Apps often send the artwork a moment after the title: only cache a hit.
                if a.is_some() {
                    m.art = Some((key, size, a.clone()));
                }
                a
            }
        };
        let (mut timeline, mut sources) = (None, Vec::new());
        if m.detail {
            let seek = controls.as_ref().is_some_and(|c| c.IsPlaybackPositionEnabled().unwrap_or(false));
            let rate = info.as_ref().and_then(|p| p.PlaybackRate().ok()).and_then(|r| r.Value().ok()).unwrap_or(1.0);
            timeline = raw_timeline(&session, rate, seek).and_then(|r| sane(r, playing));
            for Known { id, app, s } in &m.list {
                let id = *id;
                let name = if id == shown {
                    title.clone()
                } else {
                    // (A player that doesn't answer must not hold up the rest for long.)
                    wait!(s.TryGetMediaPropertiesAsync(), 600).and_then(|p| p.Title().ok()).map(|t| t.to_string()).unwrap_or_default()
                };
                let on = if id == shown { playing } else { plays(s) };
                sources.push(MediaSource { id, app: app_name(app), title: name, playing: on, shown: id == shown });
            }
        }
        Some(MediaInfo { title, artist, app: app_name(&aumid), playing, art, can, app_id: aumid, timeline, sources })
    })
}

/// 100 ns ticks to seconds.
fn secs(t: windows::Foundation::TimeSpan) -> f64 {
    t.Duration as f64 / 1e7
}

fn raw_timeline(s: &MediaSession, rate: f64, seek: bool) -> Option<Raw> {
    let t = s.GetTimelineProperties().ok()?;
    let now = unsafe { GetSystemTimeAsFileTime() };
    let now = ((now.dwHighDateTime as i64) << 32) | now.dwLowDateTime as i64;
    // (Never set = 1601.)
    let age = t.LastUpdatedTime().ok().map(|d| d.UniversalTime).filter(|d| *d > 0).map(|d| (now - d) as f64 / 1e7);
    Some(Raw { start: secs(t.StartTime().ok()?), end: secs(t.EndTime().ok()?), pos: secs(t.Position().ok()?), age, rate, seek })
}

/// Friendly app name from a media session's AppUserModelID.
fn app_name(aumid: &str) -> String {
    let l = aumid.to_ascii_lowercase();
    let known = [
        ("spotify", "Spotify"),
        ("msedge", "Edge"),
        ("chrome", "Chrome"),
        ("308046b0af4a39cb", "Firefox"),
        ("firefox", "Firefox"),
        ("zunemusic", "Media Player"),
        ("zunevideo", "Films & TV"),
        ("applemusic", "Apple Music"),
        ("itunes", "iTunes"),
        ("vlc", "VLC"),
        ("brave", "Brave"),
        ("opera", "Opera"),
        ("discord", "Discord"),
        ("youtube", "YouTube"),
    ];
    if let Some((_, n)) = known.iter().find(|(k, _)| l.contains(k)) {
        return n.to_string();
    }
    let s = aumid.rsplit('!').next().unwrap_or(aumid);
    let s = s.trim_end_matches(".exe").trim_end_matches(".EXE");
    let s = s.rsplit(['.', '\\', '/']).next().unwrap_or(s);
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Who shows Now Playing (bits: they share one subscription).
#[derive(Clone, Copy)]
pub enum MediaUser {
    ControlCenter = 1,
    Widget = 2,
    /// The live capsule (ADR-046).
    MenuBar = 4,
}

/// `users` after `who` starts or stops showing Now Playing, and what that asks for:
/// Some(true) = subscribe (and tell the state now), Some(false) = the last one left, None = nothing.
fn media_users(users: u8, who: MediaUser, on: bool) -> (u8, Option<bool>) {
    let bit = who as u8;
    if on {
        return (users | bit, Some(true));
    }
    let left = users & !bit;
    (left, (users != 0 && left == 0).then_some(false))
}

/// Watch Now Playing while the Control Center or a widget shows it -> `Res::Media`. One of them
/// closing leaves the other its updates. UI thread only.
pub fn media_watch(who: MediaUser, on: bool) {
    static USERS: AtomicU8 = AtomicU8::new(0);
    let (users, todo) = media_users(USERS.load(Ordering::Relaxed), who, on);
    USERS.store(users, Ordering::Relaxed);
    let Some(on) = todo else { return };
    MISC.run(move || {
        MEDIA.with(|m| {
            let mut m = m.borrow_mut();
            m.watching = on;
            if on {
                if m.tokens == (None, None) {
                    if let Some(mgr) = m.manager() {
                        let cur = mgr
                            .CurrentSessionChanged(&TypedEventHandler::<MediaManager, CurrentSessionChangedEventArgs>::new(|_, _| {
                                media_refresh();
                                Ok(())
                            }))
                            .ok();
                        // (The player shown may go without having been the current one.)
                        let list = mgr
                            .SessionsChanged(&TypedEventHandler::<MediaManager, SessionsChangedEventArgs>::new(|_, _| {
                                media_refresh();
                                Ok(())
                            }))
                            .ok();
                        m.tokens = (cur, list);
                    }
                }
            } else {
                m.subs.clear();
                let (cur, list) = std::mem::take(&mut m.tokens);
                if let Some(mgr) = m.mgr.take() {
                    if let Some(t) = cur {
                        let _ = mgr.RemoveCurrentSessionChanged(t);
                    }
                    if let Some(t) = list {
                        let _ = mgr.RemoveSessionsChanged(t);
                    }
                }
                m.list.clear();
                m.art = None;
                m.detail = false;
                // Next time it is still the one to show if it plays then.
                if let Some(h) = &mut m.held {
                    h.by_user = false;
                }
            }
        });
        if on {
            post(Res::Media(media_query()));
        }
    });
}

/// The Now Playing view opened or closed: with it come the position and the list of players.
pub fn media_detail(on: bool) {
    MISC.run(move || {
        let ask = MEDIA.with(|m| {
            let mut m = m.borrow_mut();
            m.detail = on;
            m.watching
        });
        if ask {
            post(Res::Media(media_query()));
        }
    });
}

/// Show this player (a `MediaSource::id`) from now on.
pub fn media_pick(id: usize) {
    MISC.run(move || {
        MEDIA.with(|m| {
            let mut m = m.borrow_mut();
            if let Some(app) = m.list.iter().find(|k| k.id == id).map(|k| k.app.clone()) {
                // The one playing now goes on without taking its place back.
                // (Windows' current one first: that is the one `choose` compares with.)
                let others = || m.list.iter().filter(|k| k.id != id && goes_on(&k.s)).map(|k| k.id);
                let base = others().find(|k| Some(*k) == m.current).or_else(|| others().next());
                m.held = Some(Held { id, app, by_user: true, base });
            }
        });
        media_refresh();
    });
}

/// After a command the player accepted: its own event tells the change at once, this look makes
/// sure (a player that says yes and does nothing: the button goes back).
const CONFIRM_MS: u32 = 900;

/// The answer of a command: Some(true) = the player took it, Some(false) = it refused, None =
/// no answer in time (it may still run).
fn answer(op: windows::core::Result<windows_future::IAsyncOperation<bool>>) -> Option<bool> {
    let Ok(op) = op else { return Some(false) };
    let (tx, rx) = channel::<bool>();
    // A failed operation counts as refused, only silence as a timeout.
    op.when(move |r| {
        let _ = tx.send(r.unwrap_or(false));
    })
    .ok()?;
    rx.recv_timeout(Duration::from_millis(2500)).ok()
}

/// Previous / play-pause / next for the player shown (media keys if there is none).
pub fn media_cmd(cmd: MediaCmd) {
    MISC.run(move || {
        // `ours` = the media key would reach this player too (it is Windows' current one).
        let (done, ours) = MEDIA.with(|m| {
            let mut m = m.borrow_mut();
            let Some((Known { s, .. }, current)) = m.shown() else { return (Some(false), true) };
            m.used();
            let op = match cmd {
                MediaCmd::Prev => s.TrySkipPreviousAsync(),
                MediaCmd::PlayPause => s.TryTogglePlayPauseAsync(),
                MediaCmd::Next => s.TrySkipNextAsync(),
            };
            (answer(op), current)
        });
        // Refused: the media key does it where the button doesn't (never after a timeout, which
        // would skip or toggle twice).
        let key = done == Some(false) && ours;
        if key {
            let vk = match cmd {
                MediaCmd::Prev => 0xB1,
                MediaCmd::PlayPause => 0xB3,
                MediaCmd::Next => 0xB0,
            };
            crate::system::shell::send_combo(&[vk]);
        }
        if done == Some(false) && !key {
            media_refresh();
        } else {
            after(CONFIRM_MS, media_refresh);
        }
    });
}

/// Go to `pos` seconds in the track of the player shown (`t` = its timeline).
pub fn media_seek(t: &Timeline, pos: f64) {
    let ticks = ((t.start + pos.clamp(0.0, t.len)) * 1e7) as i64;
    MISC.run(move || {
        let done = MEDIA.with(|m| {
            let mut m = m.borrow_mut();
            let (k, _) = m.shown()?;
            m.used();
            answer(k.s.TryChangePlaybackPositionAsync(ticks))
        });
        if done == Some(false) {
            media_refresh();
        } else {
            after(SEEK_MS + 100, media_refresh);
        }
    });
}

/// A player reports a new position a moment after it was asked for: until then the old one that
/// still comes in counts for nothing.
pub const SEEK_MS: u32 = 1200;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_playing_lasts_until_its_last_user() {
        use MediaUser::{ControlCenter as Cc, Widget as W};
        let (u, t) = media_users(0, W, true);
        assert_eq!(t, Some(true));
        let (u, t) = media_users(u, Cc, true);
        assert_eq!(t, Some(true));
        // Sliding from the Control Center to another panel: the widget keeps its updates.
        let (u, t) = media_users(u, Cc, false);
        assert_eq!((u, t), (W as u8, None));
        // Told twice: nothing more. The last one ends it, once.
        assert_eq!(media_users(u, Cc, false), (u, None));
        assert_eq!(media_users(u, W, false), (0, Some(false)));
        assert_eq!(media_users(0, W, false), (0, None));
    }

    fn seen(l: &[(usize, &str, bool)]) -> Vec<Seen> {
        l.iter().map(|(id, app, playing)| Seen { id: *id, app: app.to_string(), playing: *playing }).collect()
    }

    #[test]
    fn a_browser_video_does_not_take_over_the_music() {
        // Music plays; a video starts and Windows makes it the current one.
        let h = choose(&seen(&[(1, "spotify", true)]), Some(1), None).unwrap();
        assert_eq!(h.id, 1);
        let both = seen(&[(1, "spotify", true), (2, "chrome", true)]);
        let h = choose(&both, Some(2), Some(&h)).unwrap();
        assert_eq!(h.id, 1);
        // The music is paused in its own window: the video.
        let h2 = choose(&seen(&[(1, "spotify", false), (2, "chrome", true)]), Some(2), Some(&h)).unwrap();
        assert_eq!(h2.id, 2);
        // A new connection gives new sessions: the app that still plays.
        let h3 = choose(&seen(&[(7, "chrome", true), (8, "spotify", true)]), Some(7), Some(&h)).unwrap();
        assert_eq!(h3.id, 8);
        // Closed: the video.
        assert_eq!(choose(&seen(&[(2, "chrome", true)]), Some(2), Some(&h)).unwrap().id, 2);
        assert_eq!(choose(&[], None, Some(&h)), None);
        // Browser music alone is found like any other.
        assert_eq!(choose(&seen(&[(2, "chrome", true)]), Some(2), None).unwrap().id, 2);
    }

    #[test]
    fn sessions_keep_their_ids() {
        let n = |l: &[(usize, &str)]| l.iter().map(|(o, a)| (*o, a.to_string())).collect::<Vec<_>>();
        let mut last = 0;
        let first = numbered(&[], &n(&[(100, "chrome"), (200, "chrome"), (300, "spotify")]), &mut last);
        assert_eq!(first, [1, 2, 3]);
        let old = [(1, 100, "chrome".to_string()), (2, 200, "chrome".to_string()), (3, 300, "spotify".to_string())];
        // One tab closed, the order changed.
        assert_eq!(numbered(&old, &n(&[(300, "spotify"), (200, "chrome")]), &mut last), [3, 2]);
        // New objects for the same sessions; a third tab is a new one.
        assert_eq!(numbered(&old, &n(&[(101, "chrome"), (201, "chrome"), (301, "spotify"), (401, "chrome")]), &mut last), [1, 2, 3, 4]);
        // The new tab doesn't take the id of one that is still there.
        assert_eq!(numbered(&old[..2], &n(&[(400, "chrome"), (100, "chrome"), (200, "chrome")]), &mut last), [5, 1, 2]);
    }

    #[test]
    fn a_player_paused_here_stays_until_another_starts() {
        let play = |a: bool, b: bool| seen(&[(1, "spotify", a), (2, "chrome", b)]);
        let mut h = choose(&play(true, true), Some(1), None).unwrap();
        h.by_user = true;
        let h = choose(&play(true, true), Some(2), Some(&h)).unwrap();
        // Paused with our button while the video goes on: the button stays on the music.
        let h = choose(&play(false, true), Some(2), Some(&h)).unwrap();
        assert_eq!(h.id, 1);
        // The video pauses, then starts again: now it is the one.
        let h = choose(&play(false, false), Some(2), Some(&h)).unwrap();
        assert_eq!(h.id, 1);
        let h = choose(&play(false, true), Some(2), Some(&h)).unwrap();
        assert_eq!((h.id, h.by_user), (2, false));
        // Chosen from the list while another plays.
        let pick = Held { id: 1, app: "spotify".into(), by_user: true, base: Some(2) };
        assert_eq!(choose(&play(false, true), Some(2), Some(&pick)).unwrap().id, 1);
    }

    #[test]
    fn timelines_that_make_no_sense_are_left_out() {
        let r = Raw { end: 200.0, pos: 50.0, age: Some(4.0), rate: 1.0, seek: true, ..Default::default() };
        let t = sane(r, true).unwrap();
        assert!((t.now(false) - 54.0).abs() < 0.01 && t.seek);
        assert!((sane(r, false).unwrap().now(false) - 50.0).abs() < 0.01, "paused: it stands still");
        assert!(sane(Raw { end: 0.0, pos: 0.0, ..r }, true).is_none(), "an empty range");
        assert!(sane(Raw { end: 9e11, ..r }, true).is_none(), "a live stream");
        assert!(sane(Raw { pos: 900.0, ..r }, true).is_none());
        assert!(sane(Raw { age: Some(5000.0), ..r }, true).is_none(), "not told for an hour");
        assert!(sane(Raw { age: Some(5000.0), ..r }, false).is_some());
        assert!((sane(Raw { age: Some(-90.0), ..r }, true).unwrap().now(false) - 50.0).abs() < 0.01, "the clock was set back");
        assert!((sane(Raw { rate: 0.0, ..r }, true).unwrap().rate - 1.0).abs() < 1e-9);
        // Its start isn't always 0.
        let t = sane(Raw { start: 100.0, end: 300.0, pos: 150.0, age: None, ..r }, false).unwrap();
        assert_eq!((t.now(false), t.len, t.start), (50.0, 200.0, 100.0));
    }

    #[test]
    fn the_position_goes_on_by_itself() {
        let mut t = Timeline::new(100.0, 10.4, true);
        assert!((400..=620).contains(&t.next_second(false)));
        t.at -= Duration::from_secs(3);
        assert!((t.now(true) - 13.4).abs() < 0.1);
        assert_eq!(t.now(false), 10.4);
        t.put(500.0);
        assert_eq!(t.now(true), 100.0);
    }

    /// This PC's media sessions, only read: the same session is the same object every time.
    /// `cargo test real_sessions -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_sessions() {
        super::super::controls::keep_mta();
        let mut w = MediaWatch::default();
        let Some(mgr) = w.manager() else { return println!("no media service") };
        let ids = || {
            let v = mgr.GetSessions().unwrap();
            (0..v.Size().unwrap()).map(|i| v.GetAt(i).unwrap()).collect::<Vec<_>>()
        };
        let (a, b) = (ids(), ids());
        for (x, y) in a.iter().zip(&b) {
            println!("{} playing {} same object {}", app_of(x), plays(x), object(x) == object(y));
            println!("  {:?}", raw_timeline(x, 1.0, false).and_then(|r| sane(r, plays(x))));
        }
        println!("current is one of them: {:?}", mgr.GetCurrentSession().ok().map(|c| a.iter().any(|s| object(s) == object(&c))));
        w.detail = true;
        println!("shown: {:?}", w.shown().map(|(k, c)| (k.app, c)));
    }
}
