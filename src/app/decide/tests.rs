//! Sequences against a made-up desk: windows with a class, a program and a rect on displays, and
//! Aroot's state kept as `App::evaluate_game_mode` keeps it.

use super::*;
use crate::system::fullscreen::{covers, fills, Geometry, SLACK};

const fn r(l: i32, t: i32, rt: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: rt, bottom: b }
}

/// The external display (primary) with the laptop to its right.
const DESK: (RECT, f32) = (r(0, 0, 1920, 1080), 1.0);
const LAPTOP: (RECT, f32) = (r(1920, -297, 4480, 1303), 2.0);
const THIRD: (RECT, f32) = (r(-2560, 0, 0, 1440), 1.5);
/// The laptop with nothing plugged in.
const ALONE: (RECT, f32) = (r(0, 0, 2560, 1600), 2.0);

const GAME: isize = 1;
const CHAT: isize = 2;
const EDGE: isize = 3;
const LOCK: isize = 4;
const DESKTOP: isize = 5;
const DOCK: isize = 6;
const GAME2: isize = 7;
const COVER: isize = 8;

struct W {
    id: isize,
    class: &'static str,
    exe: &'static str,
    rect: RECT,
    zoomed: bool,
    cloaked: bool,
    minimized: bool,
}

struct Sim {
    displays: Vec<(RECT, f32)>,
    primary: RECT,
    wins: Vec<W>,
    front: isize,
    exclusive: bool,
    pointer: RECT,
    st: State,
    seen: Seen,
    now: Instant,
    /// The menu bar's display, and how often a look moved it.
    bar: RECT,
    moves: u32,
}

impl Sim {
    /// The first display is the primary.
    fn new(displays: &[(RECT, f32)]) -> Sim {
        let mut s = Sim {
            displays: displays.to_vec(),
            primary: displays[0].0,
            wins: Vec::new(),
            front: 0,
            exclusive: false,
            pointer: displays[0].0,
            st: State { beside: true, ..Default::default() },
            seen: Seen::default(),
            now: Instant::now(),
            bar: displays[0].0,
            moves: 0,
        };
        s.open(DOCK, "arootWnd", "aroot.exe", r(500, 1000, 1400, 1080));
        s.open(DESKTOP, "Progman", "explorer.exe", r(-5000, -5000, 5000, 5000));
        s
    }

    /// A window opens (again) in front.
    fn open(&mut self, id: isize, class: &'static str, exe: &'static str, rect: RECT) -> &mut Self {
        self.wins.retain(|w| w.id != id);
        self.wins.push(W { id, class, exe, rect, zoomed: false, cloaked: false, minimized: false });
        self.front = id;
        self
    }

    fn game(&mut self, on: RECT) -> &mut Self {
        self.open(GAME, "UnrealWindow", "game.exe", on)
    }

    fn chat(&mut self, on: RECT) -> &mut Self {
        self.open(CHAT, "Chrome_WidgetWin_1", "discord.exe", r(on.left + 50, on.top + 80, on.left + 900, on.top + 700))
    }

    fn video(&mut self, on: RECT) -> &mut Self {
        self.open(EDGE, "MozillaWindowClass", "firefox.exe", on)
    }

    /// Win+L: the lock screen comes up, then the sign-in screen (nothing in front on our desktop).
    fn lock(&mut self) -> &mut Self {
        let p = self.primary;
        self.open(LOCK, LOCK_CLASS, "LockApp.exe", p);
        assert_eq!(self.look(), Step::Keep, "the lock screen itself, before anything said so");
        self.st.away = true;
        self.focus(0);
        assert_eq!(self.look(), Step::Keep);
        self
    }

    fn unlock(&mut self, front: isize) -> &mut Self {
        self.st.away = false;
        self.close(LOCK).focus(front)
    }

    /// A snip begins: the frozen screen over a whole display.
    fn snip(&mut self, on: RECT) -> &mut Self {
        self.open(COVER, "XamlWindow", "SnippingTool.exe", on)
    }

    /// Alt+Tab, or Task View.
    fn alt_tab(&mut self, on: RECT) -> &mut Self {
        self.open(COVER, "XamlExplorerHostIslandWindow", "explorer.exe", on)
    }

    fn close(&mut self, id: isize) -> &mut Self {
        self.wins.retain(|w| w.id != id);
        if self.front == id {
            self.front = 0;
        }
        self
    }

    fn focus(&mut self, id: isize) -> &mut Self {
        self.front = id;
        self
    }

    fn win(&mut self, id: isize) -> &mut W {
        self.wins.iter_mut().find(|w| w.id == id).unwrap()
    }

    fn wait(&mut self, ms: u64) -> &mut Self {
        self.now += Duration::from_millis(ms);
        self
    }

    /// The displays are now these, the first one the primary.
    fn plug(&mut self, displays: &[(RECT, f32)]) -> &mut Self {
        (self.displays, self.primary) = (displays.to_vec(), displays[0].0);
        self
    }

    fn as_win(&self, w: &W) -> Win {
        let share = |m: &RECT| (w.rect.right.min(m.right) - w.rect.left.max(m.left)).max(0) as i64 * (w.rect.bottom.min(m.bottom) - w.rect.top.max(m.top)).max(0) as i64;
        let mon = self.displays.iter().map(|d| d.0).max_by_key(share).unwrap();
        let kind = if w.id == DOCK {
            Kind::Own
        } else if crate::system::sysinfo::is_desktop_class(w.class) {
            Kind::Shell
        } else if is_lock(w.class, || Some(w.exe.into())) {
            Kind::Lock
        } else if is_cover(w.class, || Some(w.exe.into())) {
            Kind::Cover
        } else if app_class(w.class) || is_app(w.class, || Some(w.exe.into())) {
            Kind::App
        } else {
            Kind::Other
        };
        // (`Live` reads no place of a window that isn't on screen.)
        let shown = !w.cloaked && !w.minimized;
        let mon = if shown { mon } else { RECT::default() };
        let g = Geometry { window: w.rect, frame: None, monitor: mon, zoomed: w.zoomed, caption: false };
        Win {
            id: w.id,
            pid: 100 + w.id as u32,
            kind,
            listed: w.exe == "listed.exe",
            mon: if kind == Kind::Shell { self.pointer } else { mon },
            fills: fills(&g, &self.st.det),
            zoomed: w.zoomed,
            shown,
            cloaked: w.cloaked,
        }
    }

    fn judge(&mut self) -> (Step, Look) {
        self.st.main = self.bar;
        self.st.det = if self.st.staged.is_some() { self.primary } else { self.bar };
        let (mut seen, st, now) = (self.seen, self.st.clone(), self.now);
        let out = step(self, &mut seen, &st, now);
        self.seen = seen;
        out
    }

    /// Look, and do what follows.
    fn look(&mut self) -> Step {
        let step = self.judge().0;
        let st = &mut self.st;
        (st.guest, st.full_app) = match &step {
            Step::Keep | Step::Wait(_) => return step,
            Step::Hide { guest } => (guest.is_some(), None),
            Step::Show { full } => (false, *full),
            Step::Stage { .. } => (false, None),
        };
        st.game_mode = matches!(step, Step::Hide { .. });
        st.staged = if let Step::Stage { home, .. } = &step { Some(home.0) } else { None };
        // (Full game mode lays nothing out.)
        let to = st.staged.unwrap_or(self.primary);
        if !st.game_mode && to != self.bar {
            self.bar = to;
            self.moves += 1;
        }
        step
    }

    /// Look: the display the bar and the Dock are on beside a game.
    fn stage(&mut self) -> Option<RECT> {
        self.look();
        self.st.staged
    }
}

impl World for Sim {
    fn front(&mut self) -> Option<Win> {
        self.window(self.front)
    }
    fn window(&mut self, id: isize) -> Option<Win> {
        self.wins.iter().find(|w| w.id == id).map(|w| self.as_win(w))
    }
    fn covering(&mut self, _all: bool) -> Vec<Win> {
        let all = self.wins.iter().map(|w| (self.as_win(w), w.rect));
        all.filter(|(w, rect)| w.shown && matches!(w.kind, Kind::App | Kind::Other) && covers(rect, &w.mon, SLACK)).map(|w| w.0).collect()
    }
    fn displays(&mut self) -> Vec<(RECT, f32)> {
        self.displays.clone()
    }
    fn primary(&mut self) -> RECT {
        self.primary
    }
    fn exclusive(&mut self) -> bool {
        self.exclusive
    }
    fn tray_menu_over(&mut self, _: &Win) -> Option<isize> {
        None
    }
}

const NOTHING: Step = Step::Show { full: None };
const HIDDEN: Step = Step::Hide { guest: None };

// ------------------------------------------------------------ what a window is

#[test]
fn only_lockapps_core_window_is_the_lock_screen() {
    let exe = |n: &str| Some(n.to_string());
    assert!(is_lock(LOCK_CLASS, || exe("LockApp.exe")));
    assert!(is_lock(LOCK_CLASS, || exe("lockapp.EXE")));
    assert!(!is_lock(LOCK_CLASS, || exe("StartMenuExperienceHost.exe")));
    assert!(!is_lock(LOCK_CLASS, || exe("Minecraft.Windows.exe")), "a Store game stays a game");
    assert!(!is_lock(LOCK_CLASS, || None), "in doubt it is judged as ever");
    assert!(!is_lock("UnrealWindow", || panic!("the program is asked only for that class")));
}

#[test]
fn covers_are_known_by_class_and_program() {
    let exe = |n: &str| Some(n.to_string());
    assert!(is_cover("XamlWindow", || exe("snippingtool.exe")));
    assert!(is_cover("XamlExplorerHostIslandWindow", || exe("explorer.exe")));
    // Neither alone, nor crossed.
    assert!(!is_cover("XamlWindow", || exe("explorer.exe")));
    assert!(!is_cover("XamlWindow", || exe("game.exe")));
    assert!(!is_cover("XamlExplorerHostIslandWindow", || exe("game.exe")));
    assert!(!is_cover("XamlWindow", || None), "in doubt it is judged as ever");
    assert!(!is_cover("UnrealWindow", || panic!("the program is asked only for those classes")));
    assert!(program_decides("XamlWindow") && !program_decides("UnrealWindow"));
}

#[test]
fn app_classes() {
    for c in ["Chrome_WidgetWin_1", "Qt5152QWindowIcon", "MozillaWindowClass", "ApplicationFrameWindow", "mpv", "SunAwtFrame"] {
        assert!(app_class(c), "{c}");
    }
    for c in ["UnrealWindow", "UnityWndClass", "SDL_app", "Qt5152QWindow", LOCK_CLASS, "GLFW30", ""] {
        assert!(!app_class(c), "{c}");
    }
}

/// A screen share in full screen is an app in full screen; the class alone says nothing.
#[test]
fn a_full_screen_discord_call_is_no_game() {
    let share = |s: &mut Sim, exe| s.open(EDGE, "Zed::Window", exe, DESK.0).look();
    assert_eq!(share(&mut Sim::new(&[DESK]), "Discord.exe"), Step::Show { full: Some(EDGE) });
    assert_eq!(share(&mut Sim::new(&[DESK]), "game.exe"), HIDDEN);
    assert_eq!(share(&mut Sim::new(&[DESK]), "listed.exe"), HIDDEN);
    // Beside a game, or over one, it counts for as much as a browser in full screen does.
    for on in [DESK.0, LAPTOP.0] {
        let (mut s, mut b) = (Sim::new(&[DESK, LAPTOP]), Sim::new(&[DESK, LAPTOP]));
        s.game(on).look();
        b.game(on).look();
        assert_eq!(share(&mut s, "Discord.exe"), b.video(DESK.0).look());
    }
    let mut s = Sim::new(&[DESK]);
    s.exclusive = true;
    assert_eq!(share(&mut s, "Discord.exe"), HIDDEN);
}

// ------------------------------------------------------------ one look

#[test]
fn what_one_look_says() {
    let small = r(100, 100, 900, 800);
    // (class, program, rect on a single display, exclusive) -> what follows
    let cases = [
        ("UnrealWindow", "game.exe", DESK.0, false, HIDDEN),
        ("UnrealWindow", "game.exe", small, false, NOTHING),
        ("Chrome_WidgetWin_1", "chrome.exe", DESK.0, false, Step::Show { full: Some(9) }),
        ("Chrome_WidgetWin_1", "chrome.exe", small, false, NOTHING),
        // Listed: a game in a window too, whatever its class.
        ("Chrome_WidgetWin_1", "listed.exe", small, false, HIDDEN),
        ("ApplicationFrameWindow", "listed.exe", DESK.0, false, HIDDEN),
        // Exclusive or presenting: always.
        ("Chrome_WidgetWin_1", "chrome.exe", small, true, HIDDEN),
        // One pixel short is still full screen; a window under the menu bar isn't.
        ("SDL_app", "game.exe", r(0, 0, 1920, 1079), false, HIDDEN),
        ("SDL_app", "game.exe", r(0, 30, 1920, 1080), false, NOTHING),
    ];
    for (class, exe, rect, exclusive, want) in cases {
        let mut s = Sim::new(&[DESK]);
        s.open(9, class, exe, rect).exclusive = exclusive;
        assert_eq!(s.look(), want, "{class} {exe} {rect:?} exclusive={exclusive}");
    }
}

#[test]
fn the_reason_is_known() {
    let mut s = Sim::new(&[DESK, LAPTOP]);
    assert_eq!(s.judge().1.by, None);
    assert_eq!(s.game(DESK.0).judge().1.by, Some((Reason::Fills, GAME)));
    assert_eq!(s.chat(LAPTOP.0).judge().1.by, Some((Reason::Behind, GAME)));
    let mut s = Sim::new(&[DESK]);
    assert_eq!(s.open(9, "SDL_app", "listed.exe", r(0, 0, 640, 480)).judge().1.by, Some((Reason::Listed, 9)));
    // Only Windows' report: the window behind the chat that fills a display.
    let mut s = Sim::new(&[DESK, LAPTOP]);
    s.game(DESK.0).chat(LAPTOP.0).st.report = true;
    assert_eq!(s.judge().1.by, Some((Reason::Report, GAME)));
    let mut s = Sim::new(&[DESK]);
    s.chat(DESK.0).exclusive = true;
    assert_eq!(s.judge().1.by, Some((Reason::Exclusive, CHAT)));
}

#[test]
fn a_report_needs_a_game_that_fills_a_display() {
    // The shell never took its report back: an ordinary window, a browser in full screen.
    let mut s = Sim::new(&[DESK, LAPTOP]);
    s.st.report = true;
    assert_eq!(s.chat(DESK.0).look(), NOTHING);
    s.video(LAPTOP.0);
    assert_eq!(s.focus(CHAT).look(), NOTHING, "a video on the other display is no game");
    // An app in full screen stays in full screen with the report still up.
    s.video(DESK.0).look();
    assert_eq!(s.chat(LAPTOP.0).look(), Step::Show { full: Some(EDGE) });
    // A report about the lock screen while that is still closing behind the first window.
    let mut s = Sim::new(&[DESK]);
    s.chat(DESK.0).lock();
    s.st.report = true;
    s.st.away = false;
    assert_eq!(s.focus(CHAT).look(), NOTHING);
}

#[test]
fn a_maximized_frameless_app_beside_the_bar_is_no_game() {
    // Windows reports it as full screen: nothing of ours takes room on that display.
    let mut s = Sim::new(&[DESK, LAPTOP]);
    s.open(EDGE, "SomeFrameless", "tool.exe", LAPTOP.0).win(EDGE).zoomed = true;
    s.st.report = true;
    assert_eq!(s.look(), NOTHING);
    // Beside a game it doesn't move the bar either.
    let mut s = Sim::new(&[DESK, LAPTOP]);
    assert_eq!(s.game(LAPTOP.0).stage(), Some(DESK.0));
    s.open(EDGE, "SomeFrameless", "tool.exe", r(0, 30, 1920, 1080)).win(EDGE).zoomed = true;
    assert_eq!(s.stage(), Some(DESK.0));
    assert_eq!(s.moves, 0);
}

// ------------------------------------------------------------ the lock screen

#[test]
fn locking_changes_nothing() {
    for displays in [&[DESK][..], &[DESK, LAPTOP][..]] {
        let mut s = Sim::new(displays);
        s.chat(DESK.0).look();
        assert_eq!(s.lock().unlock(CHAT).look(), NOTHING);
        assert_eq!((s.moves, s.st.game_mode, s.seen.tracked), (0, false, 0));
        // An app in full screen is still in full screen behind it.
        s.video(DESK.0).look();
        s.lock();
        assert_eq!(s.st.full_app, Some(EDGE));
        assert_eq!(s.unlock(EDGE).look(), Step::Show { full: Some(EDGE) });
    }
}

#[test]
fn a_lock_during_a_stage_moves_nothing() {
    let mut s = Sim::new(&[DESK, LAPTOP]);
    assert_eq!(s.game(DESK.0).stage(), Some(LAPTOP.0));
    s.lock();
    assert_eq!(s.unlock(GAME).stage(), Some(LAPTOP.0));
    assert_eq!(s.moves, 1);
    // Behind another window too: the game is not forgotten.
    s.chat(LAPTOP.0).look();
    s.lock();
    assert_eq!(s.unlock(CHAT).stage(), Some(LAPTOP.0));
    assert_eq!(s.moves, 1);
    // Locked again, and the game crashes behind it: noticed with the unlock.
    s.lock();
    assert_eq!(s.close(GAME).look(), Step::Keep);
    assert_eq!(s.unlock(CHAT).look(), NOTHING);
    assert_eq!((s.bar, s.moves), (DESK.0, 2));
}

#[test]
fn a_lock_during_full_game_mode_keeps_it() {
    let mut s = Sim::new(&[DESK]);
    assert_eq!(s.game(DESK.0).look(), HIDDEN);
    s.lock();
    assert!(s.st.game_mode);
    // The lock minimized an exclusive game: the desktop is back.
    s.win(GAME).minimized = true;
    assert_eq!(s.unlock(DESKTOP).look(), NOTHING);
    // The user goes back to it.
    s.win(GAME).minimized = false;
    assert_eq!(s.focus(GAME).look(), HIDDEN);
}

#[test]
fn a_game_that_started_behind_the_lock_is_seen_after_it() {
    let mut s = Sim::new(&[DESK]);
    s.lock();
    assert_eq!(s.game(DESK.0).look(), Step::Keep);
    assert_eq!(s.unlock(GAME).look(), HIDDEN);
}

#[test]
fn sleep_with_a_game_open() {
    let mut s = Sim::new(&[DESK, LAPTOP]);
    s.game(DESK.0).look();
    // Asleep, and awake behind the lock screen: the external display is late.
    s.lock();
    assert_eq!(s.wait(3_600_000).plug(&[ALONE]).look(), Step::Keep);
    assert_eq!(s.plug(&[DESK, LAPTOP]).look(), Step::Keep);
    assert_eq!(s.unlock(GAME).stage(), Some(LAPTOP.0));
    assert_eq!(s.moves, 1, "no look moved the bar while locked");
}

// ------------------------------------------------------------ a game beside the desktop

#[test]
fn a_game_that_goes_away_in_the_background_gives_the_display_back() {
    for closed in [true, false] {
        let mut s = Sim::new(&[DESK, LAPTOP]);
        s.game(DESK.0).look();
        assert_eq!(s.chat(LAPTOP.0).stage(), Some(LAPTOP.0));
        // Closed, or minimized, while the chat stays in front.
        if closed {
            s.close(GAME);
        } else {
            s.win(GAME).minimized = true;
        }
        assert_eq!(s.look(), NOTHING);
        assert_eq!((s.bar, s.seen.tracked), (DESK.0, 0));
    }
}

#[test]
fn a_game_on_another_virtual_desktop_counts_again_when_that_one_is_back() {
    let mut s = Sim::new(&[DESK, LAPTOP]);
    s.game(DESK.0).look();
    s.chat(LAPTOP.0).look();
    // Win+Ctrl+arrow: another desktop with a window on the game's display.
    s.win(GAME).cloaked = true;
    assert_eq!(s.open(EDGE, "Notepad", "notepad.exe", r(100, 100, 1200, 900)).look(), NOTHING);
    // Back, with the chat in front as before: the game itself never came to the front.
    s.win(GAME).cloaked = false;
    s.win(EDGE).cloaked = true;
    assert_eq!(s.focus(CHAT).stage(), Some(LAPTOP.0));
    // Closed on the other desktop: forgotten.
    s.win(GAME).cloaked = true;
    assert_eq!(s.look(), NOTHING);
    assert_eq!(s.close(GAME).look(), NOTHING);
    assert_eq!(s.seen.tracked, 0);
}

#[test]
fn working_over_a_game_ends_it_until_it_is_in_front_again() {
    let mut s = Sim::new(&[DESK, LAPTOP]);
    s.game(DESK.0).look();
    assert_eq!(s.chat(DESK.0).look(), NOTHING);
    assert_eq!(s.focus(GAME).stage(), Some(LAPTOP.0));
}

#[test]
fn a_minimized_game_makes_no_room_beside_a_listed_one() {
    // The first game is minimized as a listed one comes up in a window: which display that one
    // covers isn't known, so everything hides.
    let mut s = Sim::new(&[DESK, LAPTOP]);
    s.game(DESK.0).look();
    s.win(GAME).minimized = true;
    assert_eq!(s.open(GAME2, "SDL_app", "listed.exe", r(100, 100, 900, 800)).look(), HIDDEN);
    // The game in front goes from full screen into a window: beside it as before.
    let mut s = Sim::new(&[DESK, LAPTOP]);
    assert_eq!(s.open(GAME2, "SDL_app", "listed.exe", DESK.0).stage(), Some(LAPTOP.0));
    s.win(GAME2).rect = r(100, 100, 900, 800);
    assert_eq!(s.stage(), Some(LAPTOP.0));
}

#[test]
fn a_moment_without_a_window_keeps_the_game() {
    let mut s = Sim::new(&[DESK, LAPTOP]);
    s.game(DESK.0).look();
    assert_eq!(s.focus(0).stage(), Some(LAPTOP.0));
    // Full game mode, without a report from the shell (shell mode).
    let mut s = Sim::new(&[DESK]);
    s.game(DESK.0).look();
    assert_eq!(s.focus(0).look(), HIDDEN);
    assert_eq!(s.close(GAME).look(), NOTHING);
    // Without a game nothing starts.
    assert_eq!(Sim::new(&[DESK]).focus(0).look(), NOTHING);
}

#[test]
fn our_own_windows_and_the_desktop_change_nothing() {
    let mut s = Sim::new(&[DESK, LAPTOP]);
    s.pointer = LAPTOP.0;
    s.game(DESK.0).look();
    assert_eq!(s.focus(DOCK).stage(), Some(LAPTOP.0));
    assert_eq!(s.focus(DESKTOP).stage(), Some(LAPTOP.0));
    // The same over an app in full screen.
    let mut s = Sim::new(&[DESK, LAPTOP]);
    s.pointer = LAPTOP.0;
    let video = Step::Show { full: Some(EDGE) };
    assert_eq!(s.video(DESK.0).look(), video);
    assert_eq!(s.focus(DOCK).look(), video);
    assert_eq!(s.focus(DESKTOP).look(), video);
    assert_eq!(s.chat(LAPTOP.0).look(), video, "work goes on on the other display");
    assert_eq!(s.chat(DESK.0).look(), NOTHING);
}

#[test]
fn a_video_beside_a_game_is_no_reason_to_move() {
    let mut s = Sim::new(&[DESK, LAPTOP]);
    s.game(DESK.0).look();
    assert_eq!(s.video(LAPTOP.0).stage(), Some(LAPTOP.0));
    assert_eq!(s.moves, 1);
}

#[test]
fn with_the_setting_off_a_free_display_is_a_guest() {
    let guest = Step::Hide { guest: Some(vec![DESK.0]) };
    let mut s = Sim::new(&[DESK, LAPTOP]);
    s.st.beside = false;
    assert_eq!(s.game(DESK.0).look(), HIDDEN);
    assert_eq!(s.chat(LAPTOP.0).look(), guest);
    assert_eq!(s.focus(0).look(), guest, "a moment without a window in front");
    assert_eq!(s.focus(GAME).look(), HIDDEN);
    // One display only: nothing is free.
    let mut s = Sim::new(&[DESK]);
    s.st.beside = false;
    s.game(DESK.0).look();
    assert_eq!(s.focus(DOCK).look(), HIDDEN);
}

// ------------------------------------------------------------ displays

#[test]
fn where_the_bar_goes_beside_a_game() {
    let all = [DESK, LAPTOP, THIRD];
    let home = |games: &[RECT], now| stage_home(&all, games, now, DESK.0).map(|h| h.0);
    assert_eq!(home(&[DESK.0], None), Some(LAPTOP.0), "the largest free one");
    assert_eq!(home(&[DESK.0], Some(THIRD.0)), Some(THIRD.0), "where it is, while that is free");
    assert_eq!(home(&[DESK.0, THIRD.0], Some(THIRD.0)), Some(LAPTOP.0));
    assert_eq!(home(&[LAPTOP.0], None), Some(DESK.0), "the primary if free");
    assert_eq!(home(&[DESK.0, LAPTOP.0, THIRD.0], Some(LAPTOP.0)), None);
    assert_eq!(stage_home(&[DESK], &[DESK.0], None, DESK.0), None);
}

#[test]
fn where_the_dock_is() {
    let all = [DESK, LAPTOP];
    let dock = |named, bar, game: Option<RECT>| dock_display(named, bar, &all, |r| Some(*r) == game);
    assert_eq!(dock(None, DESK.0, None), None, "with the menu bar");
    assert_eq!(dock(Some(LAPTOP.0), DESK.0, None), Some(LAPTOP));
    assert_eq!(dock(Some(DESK.0), DESK.0, None), None);
    assert_eq!(dock(Some(THIRD.0), DESK.0, None), None, "unplugged");
    // A game on the Dock's display: to the menu bar's.
    assert_eq!(dock(Some(LAPTOP.0), DESK.0, Some(LAPTOP.0)), None);
    // A game on the primary: the bar is on the laptop, the Dock with it.
    assert_eq!(dock(Some(LAPTOP.0), LAPTOP.0, Some(DESK.0)), None);
}

#[test]
fn a_game_on_the_docks_display_leaves_the_bar_where_it_is() {
    let mut s = Sim::new(&[DESK, LAPTOP]);
    assert_eq!(s.game(LAPTOP.0).stage(), Some(DESK.0));
    assert_eq!(s.moves, 0);
    // A second game on the bar's display: nothing is free.
    assert_eq!(s.open(GAME2, "UnityWndClass", "two.exe", DESK.0).look(), HIDDEN);
    // It quits: one display is free, but only for good after a moment.
    s.close(GAME2).focus(GAME);
    assert_eq!(s.look(), Step::Wait(STAGE_SETTLE));
    assert_eq!(s.wait(620).look(), Step::Stage { home: DESK, games: vec![LAPTOP.0], pids: vec![101], front: true });
}

#[test]
fn unplugging_during_a_game() {
    let mut s = Sim::new(&[DESK, LAPTOP]);
    s.game(DESK.0).look();
    // The free display goes: the game covers all there is. It comes back: on stage again, once.
    assert_eq!(s.plug(&[DESK]).look(), HIDDEN);
    assert_eq!(s.plug(&[DESK, LAPTOP]).look(), Step::Wait(STAGE_SETTLE));
    assert_eq!(s.wait(700).stage(), Some(LAPTOP.0));
    // The game's display goes, and Windows puts the game on the laptop, now the primary.
    s.win(GAME).rect = ALONE.0;
    assert_eq!(s.plug(&[ALONE]).look(), HIDDEN);
    assert_eq!(s.close(GAME).focus(DESKTOP).look(), NOTHING);
    assert_eq!(s.bar, ALONE.0);
}

#[test]
fn the_primary_changes_during_a_game() {
    let mut s = Sim::new(&[DESK, LAPTOP]);
    s.game(DESK.0).look();
    // The laptop is made the primary: the origin moves, and every rect with it.
    let desk = (r(-1920, 297, 0, 1377), 1.0);
    s.win(GAME).rect = desk.0;
    assert_eq!(s.plug(&[ALONE, desk]).stage(), Some(ALONE.0));
    assert_eq!(s.close(GAME).chat(ALONE.0).look(), NOTHING);
    assert_eq!(s.bar, ALONE.0);
}

// ------------------------------------------------------------ a snip, Alt+Tab

#[test]
fn a_cover_changes_nothing() {
    for cover in [Sim::snip, Sim::alt_tab] {
        // Over the desktop and over an app, also with Windows' report about it.
        let mut s = Sim::new(&[DESK, LAPTOP]);
        s.chat(DESK.0).look();
        cover(&mut s, DESK.0).st.report = true;
        assert_eq!(s.look(), Step::Keep);
        assert!(!s.st.game_mode && s.st.staged.is_none());
        s.st.report = false;
        assert_eq!(s.close(COVER).focus(CHAT).look(), NOTHING);
        // Still there behind the next window, and the report comes late: no game.
        let mut s = Sim::new(&[DESK]);
        cover(&mut s, DESK.0).chat(DESK.0).st.report = true;
        assert_eq!(s.look(), NOTHING);
        // An app in full screen stays in full screen.
        let mut s = Sim::new(&[DESK]);
        s.video(DESK.0).look();
        assert_eq!(cover(&mut s, DESK.0).look(), Step::Keep);
        assert_eq!(s.st.full_app, Some(EDGE));
        assert_eq!(s.close(COVER).focus(EDGE).look(), Step::Show { full: Some(EDGE) });
    }
}

#[test]
fn a_cover_over_a_game_leaves_the_game_alone() {
    for cover in [Sim::snip, Sim::alt_tab] {
        // Everything stays hidden over a game on the only display ...
        let mut s = Sim::new(&[DESK]);
        assert_eq!(s.game(DESK.0).look(), HIDDEN);
        assert_eq!(cover(&mut s, DESK.0).look(), Step::Keep);
        assert!(s.st.game_mode);
        assert_eq!(s.close(COVER).focus(GAME).look(), HIDDEN);
        // ... and the bar and the Dock stay beside it with a second one, wherever the cover is.
        for on in [DESK.0, LAPTOP.0] {
            let mut s = Sim::new(&[DESK, LAPTOP]);
            assert_eq!(s.game(DESK.0).stage(), Some(LAPTOP.0));
            assert_eq!(cover(&mut s, on).look(), Step::Keep);
            assert_eq!(s.st.staged, Some(LAPTOP.0));
            assert_eq!(s.close(COVER).focus(GAME).stage(), Some(LAPTOP.0));
            assert_eq!(s.moves, 1);
        }
        // The game quits under it: seen with the next window in front.
        let mut s = Sim::new(&[DESK]);
        s.game(DESK.0).look();
        cover(&mut s, DESK.0).look();
        assert_eq!(s.close(GAME).close(COVER).focus(DESKTOP).look(), NOTHING);
    }
}

#[test]
fn a_listed_or_exclusive_cover_is_a_game() {
    for class in ["XamlWindow", "XamlExplorerHostIslandWindow"] {
        // The class alone says nothing: a game's window, a listed one's.
        let mut s = Sim::new(&[DESK]);
        assert_eq!(s.open(COVER, class, "game.exe", DESK.0).look(), HIDDEN);
        assert_eq!(s.open(COVER, class, "listed.exe", DESK.0).look(), HIDDEN);
    }
    // The user put the program itself on the list.
    let listed = Win { id: 1, pid: 1, kind: Kind::Cover, listed: true, mon: DESK.0, fills: true, zoomed: false, shown: true, cloaked: false };
    assert!(listed.is_game());
    for cover in [Sim::snip, Sim::alt_tab] {
        let mut s = Sim::new(&[DESK]);
        cover(&mut s, DESK.0).exclusive = true;
        assert_eq!(s.look(), HIDDEN);
    }
    // One that covers no display is a window like any other.
    let mut s = Sim::new(&[DESK]);
    assert_eq!(s.snip(r(500, 0, 900, 80)).look(), NOTHING);
}

// ------------------------------------------------------------ the wait before the stage

#[test]
fn the_stage_waits_out_a_game_that_is_closing() {
    let t0 = Instant::now();
    let ms = |n| t0 + Duration::from_millis(n);
    let mut since = None;
    // A display came free: wait, and only once (later looks count from the first).
    assert_eq!(stage_settle(&mut since, t0, true), Some(STAGE_SETTLE));
    assert_eq!(stage_settle(&mut since, ms(50), true), Some(STAGE_SETTLE - Duration::from_millis(50)));
    assert_eq!(stage_settle(&mut since, ms(599), true), Some(Duration::from_millis(1)));
    assert_eq!(stage_settle(&mut since, ms(600), true), None);
    assert_eq!(since, None, "the next time starts over");
}

#[test]
fn only_full_game_mode_waits() {
    // From the desktop, and while on stage (the game moves, another app comes to the front).
    let mut since = Some(Instant::now());
    assert_eq!(stage_settle(&mut since, Instant::now(), false), None);
    assert_eq!(since, None);
}

#[test]
fn an_exclusive_game_that_quits_goes_home_without_the_stage() {
    let mut s = Sim::new(&[DESK, LAPTOP]);
    s.game(DESK.0).exclusive = true;
    assert_eq!(s.look(), HIDDEN);
    // It drops exclusive mode a moment before its window goes.
    s.exclusive = false;
    assert_eq!(s.look(), Step::Wait(STAGE_SETTLE));
    assert_eq!(s.wait(80).close(GAME).focus(DESKTOP).look(), NOTHING);
    assert_eq!((s.moves, s.seen.since), (0, None));
}
