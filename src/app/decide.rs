//! The decisions behind game mode, pure: is what is in front a game, an app in full screen, the
//! desktop or the lock screen (`look`), what follows from it (`step`), and which display the menu
//! bar and the Dock live on (`stage_home`, `dock_display`).
//!
//! Everything read from Windows comes through `World`, one question at a time and only when the
//! answer matters (`game_mode::Live`). The tests (`decide/tests.rs`) play whole sequences against
//! a made-up desk: lock during a game, unplug, sleep, a game that starts or quits behind another
//! window.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;

/// What a window is, by its class (and, for the lock screen, its program).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// One of ours.
    Own,
    /// The desktop, a taskbar, the desktop switcher.
    Shell,
    /// The lock screen: says nothing about what runs behind it.
    Lock,
    /// One of Windows' own covers (`is_cover`): says nothing about what is behind it either, as
    /// long as it fills its display.
    Cover,
    /// A desktop app: filling its display it is an app in full screen.
    App,
    /// Anything else: filling its display it is taken for a game.
    Other,
}

/// The class of the lock screen's window. Store apps' and the Start menu's windows have it too:
/// only `LOCK_EXE`'s is the lock screen.
pub(super) const LOCK_CLASS: &str = "Windows.UI.Core.CoreWindow";
const LOCK_EXE: &str = "LockApp.exe";

/// The lock screen's window? (The sign-in screen after it is on a desktop of its own: nothing is
/// in front on ours then.) `exe` is asked only for a window of that class.
pub(super) fn is_lock(class: &str, exe: impl FnOnce() -> Option<String>) -> bool {
    class == LOCK_CLASS && exe().is_some_and(|n| n.eq_ignore_ascii_case(LOCK_EXE))
}

/// Windows' own full-screen covers, by class and program: the frozen screen of a snip, and what
/// Explorer lays over everything (Alt+Tab, Task View). Other programs' windows have these classes
/// too.
const COVERS: [(&str, &str); 2] = [("XamlWindow", "SnippingTool.exe"), ("XamlExplorerHostIslandWindow", "explorer.exe")];

/// Apps by class and program: Discord shows a screen share or a video in full screen in a window of
/// its own, whose class anybody's window may have.
const APPS: [(&str, &str); 1] = [("Zed::Window", "Discord.exe")];

/// Does the class of this window leave open what it is, and its program decide (`is_cover`, `is_app`)?
pub(super) fn program_decides(class: &str) -> bool {
    COVERS.iter().chain(&APPS).any(|c| c.0 == class)
}

/// An app of `APPS`? `exe` is asked only for a window of such a class.
pub(super) fn is_app(class: &str, exe: impl FnOnce() -> Option<String>) -> bool {
    APPS.iter().find(|c| c.0 == class).is_some_and(|c| exe().is_some_and(|n| n.eq_ignore_ascii_case(c.1)))
}

/// One of Windows' own covers? `exe` is asked only for a window of such a class.
pub(super) fn is_cover(class: &str, exe: impl FnOnce() -> Option<String>) -> bool {
    COVERS.iter().find(|c| c.0 == class).is_some_and(|c| exe().is_some_and(|n| n.eq_ignore_ascii_case(c.1)))
}

/// A desktop app's window, by class: browsers, Electron/Chromium apps, Store apps, video
/// players. Fullscreen, these are no game: the Dock stays reachable from the bottom edge
/// (macOS full screen). Anything else covering its monitor is taken for a game, and a listed
/// game or a D3D exclusive / presentation mode always is one.
pub(super) fn app_class(c: &str) -> bool {
    c.starts_with("Chrome_WidgetWin_")
        || (c.starts_with("Qt") && c.ends_with("QWindowIcon"))
        || matches!(
            c,
            "MozillaWindowClass"
                | "ApplicationFrameWindow"
                | "WinUIDesktopWin32WindowClass"
                | "CASCADIA_HOSTING_WINDOW_CLASS"
                | "mpv"
                | "MediaPlayerClassicW"
                | "PotPlayer64"
                | "PotPlayer"
                | "SunAwtFrame"
        )
}

/// A window as it is now.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Win {
    pub id: isize,
    pub pid: u32,
    pub kind: Kind,
    /// Its program is on the games list. (`World::covering` leaves it out where the rest already
    /// says "game".)
    pub listed: bool,
    /// The display it is on (rcMonitor); for the desktop, which spans them all, the pointer's.
    pub mon: RECT,
    /// It fills that display (`system::fullscreen::fills`).
    pub fills: bool,
    pub zoomed: bool,
    /// On screen: visible, not minimized, on this virtual desktop.
    pub shown: bool,
    /// On another virtual desktop.
    pub cloaked: bool,
}

impl Win {
    /// A game: listed, or it fills its display and is no app's.
    fn is_game(&self) -> bool {
        self.listed || (self.fills && self.kind == Kind::Other)
    }
}

/// What the decisions ask Windows.
pub(super) trait World {
    /// The window in front (None: a moment while the focus changes hands).
    fn front(&mut self) -> Option<Win>;
    /// A window seen before (None: closed).
    fn window(&mut self, id: isize) -> Option<Win>;
    /// The windows over a whole display, ours, the shell's, the lock screen and covers left out. `all`:
    /// every one; otherwise it may stop at the first sure game.
    fn covering(&mut self, all: bool) -> Vec<Win>;
    /// Every display (rcMonitor, scale).
    fn displays(&mut self) -> Vec<(RECT, f32)>;
    fn primary(&mut self) -> RECT;
    /// D3D exclusive full screen or presentation mode.
    fn exclusive(&mut self) -> bool;
    /// The window in front is the menu of a tray icon on the bar over an app in full screen: that
    /// app (`bar_reveal::over_holds`).
    fn tray_menu_over(&mut self, front: &Win) -> Option<isize>;
}

/// What earlier looks left behind.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Seen {
    /// The front window and whether it filled its monitor at the last look: the front app's
    /// moves re-evaluate game mode only when this changes.
    pub last: (isize, bool),
    /// The game window last seen filling its monitor in front. While it still fills it and the
    /// window in front is on another monitor (or is one of ours), it is still a game in front of
    /// someone (rule 4): the shell's report did this in companion mode (ADR-018), shell mode has
    /// no report.
    pub tracked: isize,
    /// The window of the shell hook's `HSHELL_FULLSCREENENTER`, until its `EXIT`: counts like the
    /// shell's report (and, like it, only while some window fills a monitor).
    pub hint: isize,
    /// Since when a game that had everything hidden leaves a display free (`stage_settle`).
    pub since: Option<Instant>,
}

/// How things stand before the look.
#[derive(Clone, Debug, Default)]
pub(super) struct State {
    /// The session is locked, or nobody is connected to it: nothing is judged.
    pub away: bool,
    /// Windows says something is in full screen (AppBar report or shell hook).
    pub report: bool,
    /// The display of the main menu bar, and the one "maximized" is measured against.
    pub main: RECT,
    pub det: RECT,
    /// The app in full screen on `main`.
    pub full_app: Option<isize>,
    /// The display the bar and the Dock moved to beside a game.
    pub staged: Option<RECT>,
    pub game_mode: bool,
    /// Game mode, with the game not in front.
    pub guest: bool,
    /// The bar and the Dock may live beside a game (`game_other_display`).
    pub beside: bool,
}

/// Why something counts as a game (for the log).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reason {
    Listed,
    Fills,
    /// Not in front, but still filling its display.
    Behind,
    Report,
    Exclusive,
}

impl Reason {
    pub(super) fn text(self) -> &'static str {
        match self {
            Reason::Listed => "is on the games list",
            Reason::Fills => "fills its display",
            Reason::Behind => "still fills its display behind another window",
            Reason::Report => "fills its display, and Windows reports full screen",
            Reason::Exclusive => "in front while something is in exclusive full screen or presents",
        }
    }
}

/// What a look found.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Look {
    pub game: bool,
    /// An app (no game) in full screen on the main bar's display.
    pub full: Option<isize>,
    /// The window in front is a game itself (fills its monitor as one, or is listed).
    pub front_game: bool,
    /// The display of the window in front (None: one of ours, or none).
    pub front: Option<RECT>,
    /// Everything hides, whatever is in front.
    pub exclusive: bool,
    /// The front window fills its display.
    pub fills: bool,
    /// Which window made it a game, and why.
    pub by: Option<(Reason, isize)>,
}

/// What to do about it.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Step {
    /// The lock screen or a cover, or nobody here: everything stays as it is.
    Keep,
    /// Everything stays hidden; look again after this.
    Wait(Duration),
    /// The bar and the Dock on `home` beside the game (ADR-026).
    Stage { home: (RECT, f32), games: Vec<RECT>, pids: Vec<u32>, front: bool },
    /// Game mode. `guest`: the displays games cover while another one is in use (ADR-025).
    Hide { guest: Option<Vec<RECT>> },
    /// No game. `full` = the app in full screen on the main bar's display.
    Show { full: Option<isize> },
}

/// Full game mode hands over to the stage only after the game has left a display free for this
/// long. A game that ends (or changes its mode) gives its displays back one by one: without the
/// wait everything came back on the stage display and, some 50 ms later, was built once more at
/// home.
const STAGE_SETTLE: Duration = Duration::from_millis(600);

/// What is left of `STAGE_SETTLE` (None = go on stage). Only full game mode waits: everything is
/// hidden there anyway.
fn stage_settle(since: &mut Option<Instant>, now: Instant, full_game_mode: bool) -> Option<Duration> {
    if !full_game_mode {
        *since = None;
        return None;
    }
    let left = STAGE_SETTLE.saturating_sub(now.saturating_duration_since(*since.get_or_insert(now)));
    if left.is_zero() {
        *since = None;
        None
    } else {
        Some(left)
    }
}

/// The game window seen filling its monitor (`Seen::tracked`) still makes this a game: it still
/// fills its monitor and the window in front (`fg`; None = one of ours) is on another monitor. A
/// window in front on the game's own monitor makes it inactive (the user works over it): it counts
/// again once it comes to the front itself.
fn tracked_holds(w: &mut impl World, seen: &mut Seen, fg: Option<&Win>) -> bool {
    if seen.tracked == 0 || fg.is_some_and(|f| f.id == seen.tracked) {
        return false;
    }
    let g = w.window(seen.tracked);
    // On another virtual desktop: no game here, but one again when that desktop comes back,
    // whichever window is in front then.
    if g.as_ref().is_some_and(|g| g.cloaked) {
        return false;
    }
    let holds = g.is_some_and(|g| g.kind != Kind::Own && g.shown && g.fills && fg.is_none_or(|f| f.mon != g.mon));
    if !holds {
        seen.tracked = 0;
    }
    holds
}

/// The app in full screen on the main bar's display stays in full screen while it still fills it
/// and the window in front (`fg`; None = one of ours) is on another display: as on macOS, working
/// on one display leaves full screen on the other alone (the menu bar stays away there, and a Dock
/// visiting the other display isn't sent home).
fn full_holds(w: &mut impl World, st: &State, fg: Option<&Win>) -> Option<isize> {
    let a = w.window(st.full_app?)?;
    (a.shown && a.fills && a.mon == st.main && fg.is_none_or(|f| f.mon != a.mon)).then_some(a.id)
}

fn look(w: &mut impl World, seen: &mut Seen, st: &State, fg: Option<&Win>) -> Look {
    let mut l = Look { game: st.report, ..Default::default() };
    // Something other than the shell's report says "game" (or "no game") about the window in
    // front: the report itself then needs no second look.
    let mut judged = false;
    match fg {
        Some(f) if f.kind == Kind::Own => {
            // Our Dock, a menu or Spotlight over the fullscreen app (on any display): it is still
            // there.
            if let Some(h) = full_holds(w, st, None) {
                l.game = false;
                l.full = Some(h);
            } else if tracked_holds(w, seen, None) {
                // Our window over a game that still fills its monitor: still a game.
                l.game = true;
                l.by = Some((Reason::Behind, seen.tracked));
                judged = true;
            }
        }
        // The desktop or a taskbar.
        Some(f) if f.kind == Kind::Shell => {
            l.game = false;
            judged = true;
            l.full = full_holds(w, st, Some(f));
            l.front = Some(f.mon);
            // Of another display, with a game still filling its own: still a game (nothing of
            // ours over it; ADR-025).
            if l.full.is_none() && tracked_holds(w, seen, Some(f)) {
                l.game = true;
                l.by = Some((Reason::Behind, seen.tracked));
            }
        }
        Some(f) => {
            // The shell reports a maximized frameless app on another monitor as fullscreen (no
            // work-area cut there): in front, it is no game unless listed.
            if st.report && f.zoomed && f.mon != st.det {
                l.game = false;
            }
            l.front = Some(f.mon);
            l.fills = f.fills;
            if f.is_game() {
                l.game = true;
                l.front_game = true;
                l.by = Some((if f.listed { Reason::Listed } else { Reason::Fills }, f.id));
                judged = true;
                if f.fills {
                    seen.tracked = f.id;
                }
            } else {
                if f.fills {
                    l.game = false;
                    judged = true;
                    l.full = (f.mon == st.main).then_some(f.id);
                }
                // A game still filling another monitor: a chat window in front on this one, or an
                // app in full screen on the free display. The game goes on, and the bar and Dock
                // stay (ADR-026); with that setting off everything stays hidden, as in any game.
                if tracked_holds(w, seen, Some(f)) {
                    l.game = true;
                    l.by = Some((Reason::Behind, seen.tracked));
                    judged = true;
                }
            }
            // A window in front on another display: the fullscreen app stays in full screen.
            if l.full.is_none() {
                l.full = full_holds(w, st, Some(f)).or_else(|| w.tray_menu_over(f));
            }
        }
        // No window in front, a moment while the focus changes hands: the game still fills its
        // display (the shell's report moved with the AppBar, ADR-026; shell mode has none).
        None => {
            if (st.staged.is_some() || st.game_mode) && tracked_holds(w, seen, None) {
                l.game = true;
                l.by = Some((Reason::Behind, seen.tracked));
                judged = true;
            }
        }
    }
    // The report alone, with a window in front that fills nothing: the shell sometimes never takes
    // it back (its "left full screen" half is lost), and everything stayed hidden behind an
    // ordinary window. It counts only while some window still fills a monitor (ADR-018), and only
    // a game's: a fullscreen app on one display is no game for the others. The flag is kept, so a
    // game coming back to the front is seen.
    if l.game && !judged {
        match w.covering(false).iter().find(|c| c.is_game()) {
            Some(c) => l.by = Some((Reason::Report, c.id)),
            None => l.game = false,
        }
    }
    if w.exclusive() {
        l.exclusive = true;
        if !l.game {
            l.game = true;
            l.by = Some((Reason::Exclusive, fg.map_or(0, |f| f.id)));
        }
    }
    seen.last = (fg.map_or(0, |f| f.id), l.fills);
    if l.game {
        l.full = None;
    }
    l
}

/// The displays games cover and the games' process ids (the tracked window's first).
fn game_windows(w: &mut impl World, tracked: isize, fg: Option<&Win>) -> (Vec<RECT>, Vec<u32>) {
    let (mut mons, mut pids) = (Vec::new(), Vec::new());
    let first = match fg {
        // In front: as it was judged.
        Some(f) if f.id == tracked => Some(f.clone()),
        // (One that is minimized or hidden covers nothing, and has no display to speak of.)
        _ if tracked != 0 => w.window(tracked).filter(|g| g.shown && g.fills),
        _ => None,
    };
    for g in first.into_iter().chain(w.covering(true).into_iter().filter(Win::is_game)) {
        if !mons.contains(&g.mon) {
            mons.push(g.mon);
        }
        if g.pid != 0 && !pids.contains(&g.pid) {
            pids.push(g.pid);
        }
    }
    (mons, pids)
}

/// Where the menu bar and the Dock go beside a game: the display they are on (`now`) while it is
/// free; else the primary if free; else the largest free one. None = games cover every display.
fn stage_home(displays: &[(RECT, f32)], games: &[RECT], now: Option<RECT>, primary: RECT) -> Option<(RECT, f32)> {
    let free = || displays.iter().filter(|m| !games.contains(&m.0));
    let area = |r: &RECT| (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
    free()
        .find(|m| Some(m.0) == now)
        .or_else(|| free().find(|m| m.0 == primary))
        .or_else(|| free().max_by_key(|m| area(&m.0)))
        .copied()
}

/// Game mode with the game not in front (ADR-025): the monitors games cover, when some display is
/// free of them and the window in front (`front`: its monitor, None = one of ours) is on such a
/// display. None = full game mode.
fn guest_room(displays: &[(RECT, f32)], games: Vec<RECT>, front: Option<RECT>) -> Option<Vec<RECT>> {
    // No game window found (a report only): nothing is known to be free.
    let free = !games.is_empty() && displays.iter().any(|m| !games.contains(&m.0));
    // (A display that went while it was asked has no rect.)
    let away = front.is_none_or(|r| r != RECT::default() && !games.contains(&r));
    (free && away).then_some(games)
}

/// The Dock's own display: the one the setting names or it was called to (`named`). None = with
/// the menu bar (`bar`): no display named, it is gone, it has the menu bar, or a game covers it.
pub(super) fn dock_display(named: Option<RECT>, bar: RECT, displays: &[(RECT, f32)], game: impl Fn(&RECT) -> bool) -> Option<(RECT, f32)> {
    let r = named.filter(|r| *r != bar && !game(r))?;
    displays.iter().find(|m| m.0 == r).copied()
}

/// One look: what is in front, and what follows.
pub(super) fn step(w: &mut impl World, seen: &mut Seen, st: &State, now: Instant) -> (Step, Look) {
    if st.away {
        return (Step::Keep, Look::default());
    }
    let front = w.front();
    let fg = front.as_ref();
    if fg.is_some_and(|f| f.kind == Kind::Lock) {
        return (Step::Keep, Look::default());
    }
    // A snip or Alt+Tab, over the desktop or over a game: it is gone in a moment, and the window
    // in front then is looked at. (Exclusive full screen hides everything, whatever is in front.)
    if fg.is_some_and(|f| f.kind == Kind::Cover && f.fills && !f.listed) && !w.exclusive() {
        return (Step::Keep, Look::default());
    }
    let l = look(w, seen, st, fg);
    if !l.game {
        seen.since = None;
        return (Step::Show { full: l.full }, l);
    }
    let stage_asks = !l.exclusive && st.beside;
    let guest_asks = !l.exclusive && !l.front_game && (fg.is_some() || st.guest);
    // Looked up once, for whichever of the two needs them.
    let (games, pids) = if stage_asks || guest_asks { game_windows(w, seen.tracked, fg) } else { Default::default() };
    let displays = if games.is_empty() { Vec::new() } else { w.displays() };
    let home = if stage_asks && !games.is_empty() { stage_home(&displays, &games, st.staged, w.primary()) } else { None };
    let Some(home) = home else {
        seen.since = None;
        let guest = if guest_asks { guest_room(&displays, games, l.front) } else { None };
        return (Step::Hide { guest }, l);
    };
    match stage_settle(&mut seen.since, now, st.game_mode) {
        Some(left) => (Step::Wait(left), l),
        None => (Step::Stage { home, games, pids, front: l.front_game }, l),
    }
}

#[cfg(test)]
mod tests;
