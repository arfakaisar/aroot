//! "Play games on" (ADR-051): games are played on the display of the user's choice
//! (`game_display`), also the ones that open, or later jump, somewhere else.
//!
//! Nothing here touches the game: its window is not moved, its process not opened (rule 3, and a
//! game that runs as administrator would not let us). When a game fills another display in front
//! for a moment, that display goes off (`system::solo`), and Windows itself moves the game's window
//! over. The displays stay off until the game is closed: Windows puts the window back the moment its
//! old display returns.
//!
//! - Only what is surely a game: on the games list, or a game engine's window class. Anything else
//!   that fills a display (a screenshot overlay, a slide show) turns nothing off.
//! - Once per game. A display turned on again meanwhile (Win+P) stays on.
//! - No polling: looked at where game mode is (`evaluate_game_mode`), with one timer for a wait.

use super::*;
use crate::system::{fullscreen, solo, topology};

/// How long a game fills the wrong display before it counts (games change modes while they start).
const SETTLE: Duration = Duration::from_millis(1000);
/// How long a game's window is gone before its game is over (some build a new one).
const GONE: Duration = Duration::from_millis(1500);
/// Windows needs this long to turn displays off and tell everybody.
const SWITCH: Duration = Duration::from_secs(4);
/// After sleep or a lock, displays that are on again came back by themselves.
const WOKE: Duration = Duration::from_secs(20);

/// A Dock icon's menu, Play Games On: data 0 = where they open, 1.. = a display.
pub(super) const CMD_PLAY_ON: u32 = 272;

/// Window classes of game engines.
fn engine_class(c: &str) -> bool {
    matches!(c, "UnrealWindow" | "LaunchUnrealUWindowsClient" | "UnityWndClass" | "SDL_app" | "Valve001" | "CryENGINE" | "RiotWindowClass")
}

/// The game in front, filling a display.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Game {
    id: isize,
    pid: u32,
    mon: RECT,
}

#[derive(Clone, Copy, Debug, Default)]
struct Facts {
    /// The chosen display, while it is connected.
    want: Option<RECT>,
    /// How many displays are on.
    displays: usize,
    game: Option<Game>,
    /// The game the displays went off for still has its window.
    alive: bool,
    /// Displays are off because of us.
    dark: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct Memory {
    /// A game on the wrong display, and since when.
    seen: Option<(isize, RECT, Instant)>,
    /// The game (pid) this was done for: not again.
    done: u32,
    /// The window the displays are off for, and since when.
    dark: Option<(isize, Instant)>,
    gone: Option<Instant>,
    woke: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Do {
    Nothing,
    /// Look again after this.
    Look(Duration),
    /// Only this display stays on.
    Alone(RECT),
    /// The others on again.
    Back,
    /// They are on again already.
    Forget,
}

fn decide(m: &mut Memory, f: &Facts, now: Instant) -> Do {
    let wait = |since: Instant, all: Duration| all.saturating_sub(now.saturating_duration_since(since));
    if let Some((_, since)) = m.dark {
        if !f.dark {
            // Windows refused.
            m.dark = None;
            return Do::Nothing;
        }
        if f.displays > 1 {
            let left = wait(since, SWITCH);
            if !left.is_zero() {
                return Do::Look(left);
            }
            m.dark = None;
            m.gone = None;
            if m.woke.is_some_and(|w| !wait(w, WOKE).is_zero()) {
                // Not the user's doing: the game may be put right once more.
                m.done = 0;
            }
            return Do::Forget;
        }
        if let Some(g) = f.game.filter(|g| g.pid == m.done) {
            // (Its window may be a new one.)
            m.dark = Some((g.id, since));
        } else if !f.alive {
            let left = wait(*m.gone.get_or_insert(now), GONE);
            if !left.is_zero() {
                return Do::Look(left);
            }
            *m = Memory { woke: m.woke, ..Default::default() };
            return Do::Back;
        }
        m.gone = None;
        return Do::Nothing;
    }
    let (Some(want), Some(g)) = (f.want, f.game) else {
        m.seen = None;
        return Do::Nothing;
    };
    if g.mon == want || f.displays < 2 || g.pid == m.done {
        m.seen = None;
        return Do::Nothing;
    }
    let since = match m.seen {
        Some((id, mon, t)) if (id, mon) == (g.id, g.mon) => t,
        _ => now,
    };
    let left = wait(since, SETTLE);
    if !left.is_zero() {
        m.seen = Some((g.id, g.mon, since));
        return Do::Look(left);
    }
    *m = Memory { done: g.pid, dark: Some((g.id, now)), woke: m.woke, ..Default::default() };
    Do::Alone(want)
}

thread_local! {
    static MEMORY: std::cell::Cell<Memory> = std::cell::Cell::new(Memory::default());
}

/// Back from the lock screen or sleep.
pub(super) fn woke() {
    MEMORY.with(|c| {
        let mut m = c.get();
        m.woke = Some(Instant::now());
        c.set(m);
    });
}

impl App {
    /// After a look at what is in front (`look`): is the game where it should be?
    pub(super) fn play_on(&mut self, look: &super::decide::Look, front: isize) {
        let mut m = MEMORY.with(|c| c.get());
        if self.cfg.game_display.is_none() && m.dark.is_none() {
            return;
        }
        let game = (look.front_game && look.fills && !look.exclusive).then_some(look.front).flatten().and_then(|mon| self.sure_game(front, mon));
        // Nothing to do, as nearly always: no display is asked for.
        if game.is_none() && m.dark.is_none() {
            m.seen = None;
            MEMORY.with(|c| c.set(m));
            return;
        }
        let alive = m.dark.is_some_and(|(id, _)| {
            let h = HWND(id as *mut _);
            unsafe { IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() }
        });
        let all = topology::displays();
        let want = self.cfg.game_display.as_deref().and_then(|d| topology::position(d, &all)).map(|i| all[i].rect);
        let what = decide(&mut m, &Facts { want, displays: all.len(), game, alive, dark: solo::active() }, Instant::now());
        MEMORY.with(|c| c.set(m));
        // (Its end is noticed also while another window is in front of it.)
        fullscreen::PLAYED.store(m.dark.map_or(0, |d| d.0), Ordering::Relaxed);
        match what {
            Do::Nothing => {}
            Do::Look(d) => self.one_shot(TIMER_PLAY_ON, d.as_millis() as u32 + 20),
            Do::Alone(r) => {
                log(&format!("play games on: the game is on another display; only the one at {},{} stays on until it is closed", r.left, r.top));
                solo::keep_only((r.left, r.top));
            }
            Do::Back => {
                log("play games on: the game is over, the other displays come back");
                solo::give_back();
            }
            Do::Forget => {
                log("play games on: the other displays are on again");
                solo::forget();
            }
        }
    }

    /// The window in front as a game, if it surely is one.
    fn sure_game(&mut self, id: isize, mon: RECT) -> Option<Game> {
        let h = HWND(id as *mut _);
        let pid = sysinfo::window_pid(h);
        let sure = pid != 0 && (engine_class(&sysinfo::class_name(h)) || self.procs.name(pid).is_some_and(|n| self.cfg.is_game(&n.to_lowercase())));
        sure.then_some(Game { id, pid, mon })
    }

    /// Picked in System Settings or a game's Dock menu: 0 = where they open, 1.. = a display, in
    /// Windows' order. A game that runs follows at once.
    pub(super) fn pick_game_display(&mut self, k: usize) {
        let want = match k {
            0 => None,
            k => match topology::displays().get(k - 1) {
                Some(d) => Some(d.key()),
                None => return,
            },
        };
        self.cfg.game_display = want;
        self.save_cfg();
        MEMORY.with(|c| {
            let mut m = c.get();
            if m.dark.is_none() {
                m.done = 0;
                c.set(m);
            }
        });
        self.evaluate_game_mode();
    }

    /// Play Games On ▸, for the Dock icon of a game (listed, or running now) with two or more displays.
    pub(super) fn play_on_item(&mut self, i: usize) -> Option<MenuItem> {
        let pids: Vec<u32> = self.dock.items[i].windows.iter().map(|&h| sysinfo::window_pid(h)).collect();
        if !pids.iter().any(|&p| sysinfo::is_game_pid(p) || self.procs.name(p).is_some_and(|n| self.cfg.is_game(&n.to_lowercase()))) {
            return None;
        }
        let all = topology::displays();
        if all.len() < 2 {
            return None;
        }
        let now = self.cfg.game_display.as_deref().and_then(|d| topology::position(d, &all));
        let mut v = vec![MenuItem::new("Where They Open", CMD_PLAY_ON).checked(self.cfg.game_display.is_none()), MenuItem::sep()];
        v.extend(topology::labels(&all).into_iter().enumerate().map(|(k, n)| MenuItem::new(n, CMD_PLAY_ON).data(k as isize + 1).checked(now == Some(k))));
        Some(MenuItem::submenu("Play Games On", v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AOC: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
    const LAPTOP: RECT = RECT { left: 1920, top: -297, right: 4480, bottom: 1303 };

    /// A game, two displays, and time that passes as told.
    struct Desk {
        m: Memory,
        f: Facts,
        now: Instant,
    }

    impl Desk {
        fn new(on: RECT) -> Desk {
            Desk { m: Memory::default(), f: Facts { want: Some(AOC), displays: 2, game: Some(Game { id: 7, pid: 70, mon: on }), alive: true, dark: false }, now: Instant::now() }
        }
        /// `ms` later: what is done about it. The displays follow.
        fn after(&mut self, ms: u64) -> Do {
            self.now += Duration::from_millis(ms);
            let d = decide(&mut self.m, &self.f, self.now);
            match d {
                Do::Alone(r) => {
                    self.f.dark = true;
                    self.f.displays = 1;
                    self.f.game = self.f.game.map(|g| Game { mon: r, ..g });
                }
                Do::Back => {
                    self.f.dark = false;
                    self.f.displays = 2;
                }
                Do::Forget => self.f.dark = false,
                _ => {}
            }
            d
        }
        /// The game sat on the laptop and was put right.
        fn put_right() -> Desk {
            let mut d = Desk::new(LAPTOP);
            assert!(matches!(d.after(0), Do::Look(_)));
            assert_eq!(d.after(1000), Do::Alone(AOC));
            d
        }
        fn close_game(&mut self) {
            self.f.game = None;
            self.f.alive = false;
        }
    }

    #[test]
    fn a_game_that_jumps_away_comes_back_until_it_is_closed() {
        let mut d = Desk::new(AOC);
        assert_eq!(d.after(0), Do::Nothing);
        // Silver Palace, minutes later.
        d.f.game = Some(Game { id: 7, pid: 70, mon: LAPTOP });
        assert_eq!(d.after(160_000), Do::Look(SETTLE));
        assert_eq!(d.after(1000), Do::Alone(AOC));
        assert_eq!(d.after(5000), Do::Nothing);
        // Another window in front of it.
        d.f.game = None;
        assert_eq!(d.after(60_000), Do::Nothing);
        d.close_game();
        assert_eq!(d.after(60_000), Do::Look(GONE));
        assert_eq!(d.after(1500), Do::Back);
        assert_eq!(d.after(1000), Do::Nothing);
    }

    #[test]
    fn a_game_passing_through_is_left_alone() {
        let mut d = Desk::new(LAPTOP);
        assert!(matches!(d.after(0), Do::Look(_)));
        d.f.game = None;
        assert_eq!(d.after(500), Do::Nothing);
        // On the laptop again: it counts from the start.
        d.f.game = Some(Game { id: 7, pid: 70, mon: LAPTOP });
        assert_eq!(d.after(600), Do::Look(SETTLE));
        d.f.game = Some(Game { id: 7, pid: 70, mon: AOC });
        assert_eq!(d.after(1000), Do::Nothing);
    }

    #[test]
    fn nothing_happens_without_a_place_to_go() {
        for f in [
            Facts { want: None, ..Desk::new(LAPTOP).f },
            Facts { displays: 1, ..Desk::new(LAPTOP).f },
            Facts { game: None, ..Desk::new(LAPTOP).f },
        ] {
            let mut d = Desk { f, ..Desk::new(LAPTOP) };
            assert_eq!((d.after(0), d.after(5000)), (Do::Nothing, Do::Nothing), "{f:?}");
        }
    }

    #[test]
    fn a_new_window_of_the_game_is_still_the_game() {
        let mut d = Desk::put_right();
        d.close_game();
        assert!(matches!(d.after(5000), Do::Look(_)));
        d.f.game = Some(Game { id: 8, pid: 70, mon: AOC });
        assert_eq!(d.after(1000), Do::Nothing);
        assert_eq!(d.m.dark.map(|x| x.0), Some(8));
        // The wait starts over when that one goes.
        d.close_game();
        assert_eq!(d.after(1000), Do::Look(GONE));
    }

    #[test]
    fn displays_the_user_turns_on_stay_on() {
        let mut d = Desk::put_right();
        assert_eq!(d.after(5000), Do::Nothing);
        d.f.displays = 2;
        d.f.game = Some(Game { id: 7, pid: 70, mon: LAPTOP });
        assert_eq!(d.after(60_000), Do::Forget);
        assert_eq!((d.after(1000), d.after(5000)), (Do::Nothing, Do::Nothing), "not against the user");
        // The next game is a new start.
        d.f.game = Some(Game { id: 9, pid: 90, mon: LAPTOP });
        assert!(matches!(d.after(1000), Do::Look(_)));
        assert_eq!(d.after(1000), Do::Alone(AOC));
    }

    #[test]
    fn displays_that_wake_up_by_themselves_go_off_again() {
        let mut d = Desk::put_right();
        d.now += Duration::from_secs(3600);
        d.m.woke = Some(d.now);
        d.f.displays = 2;
        d.f.game = Some(Game { id: 7, pid: 70, mon: LAPTOP });
        assert_eq!(d.after(500), Do::Forget);
        assert!(matches!(d.after(100), Do::Look(_)));
        assert_eq!(d.after(1000), Do::Alone(AOC));
    }

    #[test]
    fn a_slow_or_refused_switch() {
        // Still two displays right after: Windows is at it.
        let mut d = Desk::put_right();
        d.f.displays = 2;
        assert!(matches!(d.after(500), Do::Look(_)));
        d.f.displays = 1;
        assert_eq!(d.after(3600), Do::Nothing);
        // Refused: not tried again for this game.
        let mut d = Desk::put_right();
        d.f = Facts { dark: false, displays: 2, ..Desk::new(LAPTOP).f };
        assert_eq!((d.after(500), d.after(5000), d.after(5000)), (Do::Nothing, Do::Nothing, Do::Nothing));
    }

    #[test]
    fn only_sure_games() {
        for c in ["UnrealWindow", "UnityWndClass", "SDL_app"] {
            assert!(engine_class(c));
        }
        for c in ["XamlExplorerHostIslandWindow", "screenClass", "Chrome_WidgetWin_1", "GLFW30", ""] {
            assert!(!engine_class(c), "{c}");
        }
    }
}
