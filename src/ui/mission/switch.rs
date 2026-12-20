//! Getting Windows from one desktop to another (ADR-035), as a pure state machine: the clock, the
//! registry's answers, the desktop slide and the safety checks all come in as arguments, what to
//! do comes out as an `Act`.
//!
//! One shortcut at a time: press, wait until the registry shows exactly the expected result, then
//! the next. Before every press the app checks again (`Guard`). Anything else (a game, a held key,
//! no answer in time, somebody else changing the desktops) stops it for good: nothing is pressed
//! twice, and the number of presses is fixed when it starts.

use crate::system::spaces::{Id, Key, Snapshot};

/// The registry has this long to show what a shortcut did.
pub(super) const CONFIRM_MS: u64 = 1500;
/// After that, how long Windows' slide may take to begin (it doesn't with animations off).
pub(super) const SETTLE_MS: u64 = 250;
/// The longest wait for a slide to end.
pub(super) const SLIDE_MS: u64 = 3000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Goal {
    /// To this desktop; `stay` = Mission Control stays open and shows it.
    Go { to: Id, stay: bool },
    /// A new desktop (Windows goes there).
    New,
    /// Close this one: go there, close it, come back.
    Close { id: Id },
}

/// What the app found right before a press.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Guard {
    Clear,
    /// A game runs (or it can't be ruled out).
    Game,
    /// A modifier key is held.
    Held,
    /// Mission Control is not in front.
    Focus,
}

/// Why it stopped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Why {
    Game,
    Held,
    Focus,
    /// Windows doesn't say which desktop is in use.
    Unknown,
    /// The keys were not taken.
    Blocked,
    /// Pressed, but the registry never showed the result.
    NoAnswer,
    /// The desktops are not the ones it started with.
    Changed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Act {
    None,
    /// Have the app check, then call `send`.
    Ask,
    /// Press this now.
    Press(Key),
    /// The last slide covers the screen: get out of the way under it.
    Under,
    /// There, and Mission Control stays: show this desktop's windows.
    Arrived,
    /// There, and Mission Control is done.
    Leave,
    Stop(Why),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Expect {
    At(Id),
    /// A desktop that was not there before is in use.
    Fresh,
    Gone(Id),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Idle,
    /// Waits for the app's check.
    Ready,
    Sent { key: Key, expect: Expect, until: u64 },
    /// The result is there; the slide is not over (or may still begin).
    Settle { until: u64, done: bool },
}

pub(super) struct Switch {
    goal: Goal,
    phase: Phase,
    /// The desktop it started on (closing another one comes back to it).
    origin: Option<Id>,
    /// Presses left.
    left: usize,
    pressed: bool,
    /// The desktops there were.
    old: Vec<Id>,
    /// Windows' slide is on screen / was since the last press.
    sliding: bool,
    slid: bool,
}

impl Default for Switch {
    fn default() -> Self {
        Switch { goal: Goal::New, phase: Phase::Idle, origin: None, left: 0, pressed: false, old: Vec::new(), sliding: false, slid: false }
    }
}

impl Switch {
    pub fn busy(&self) -> bool {
        self.phase != Phase::Idle
    }

    /// Something was pressed since it started.
    pub fn pressed(&self) -> bool {
        self.pressed
    }

    /// When `on_time` has something to do.
    pub fn deadline(&self) -> Option<u64> {
        match self.phase {
            Phase::Sent { until, .. } | Phase::Settle { until, .. } => Some(until),
            _ => None,
        }
    }

    pub fn cancel(&mut self) {
        self.phase = Phase::Idle;
    }

    pub fn start(&mut self, goal: Goal, snap: &Snapshot) -> Act {
        if self.busy() {
            return Act::None;
        }
        self.goal = goal;
        self.origin = snap.current_id();
        self.old = snap.list.iter().map(|d| d.id).collect();
        self.pressed = false;
        let steps = |to: &Id| Some(snap.index(to)?.abs_diff(snap.current?));
        self.left = match goal {
            Goal::New => 1,
            Goal::Go { to, .. } => steps(&to).unwrap_or(0),
            // There, close, and at most the same way back.
            Goal::Close { id } => steps(&id).map_or(0, |n| 2 * n + 1),
        };
        match self.next(snap) {
            Ok(Some(_)) => {
                self.phase = Phase::Ready;
                Act::Ask
            }
            Ok(None) => Act::None,
            Err(w) => Act::Stop(w),
        }
    }

    /// The next shortcut from where things are now. None = the goal is reached.
    fn next(&self, snap: &Snapshot) -> Result<Option<Key>, Why> {
        let toward = |to: &Id| -> Result<Option<Key>, Why> {
            let cur = snap.current.ok_or(Why::Unknown)?;
            let to = snap.index(to).ok_or(Why::Changed)?;
            Ok(match to.cmp(&cur) {
                std::cmp::Ordering::Less => Some(Key::Prev),
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some(Key::Next),
            })
        };
        match self.goal {
            Goal::New if self.pressed => Ok(None),
            // (Without a list there is one desktop, so no doubt about it.)
            Goal::New if snap.current.is_none() && !snap.list.is_empty() => Err(Why::Unknown),
            Goal::New => Ok(Some(Key::New)),
            Goal::Go { to, .. } => toward(&to),
            Goal::Close { id } if snap.index(&id).is_some() => {
                // The last desktop can't be closed.
                if snap.list.len() < 2 {
                    return Err(Why::Changed);
                }
                Ok(toward(&id)?.or(Some(Key::Close)))
            }
            Goal::Close { .. } => match self.origin.filter(|o| snap.index(o).is_some()) {
                Some(o) => toward(&o),
                None => Ok(None),
            },
        }
    }

    /// The app checked: press, or stop. `snap` was read just now.
    pub fn send(&mut self, snap: &Snapshot, guard: Guard, now: u64) -> Act {
        if self.phase != Phase::Ready {
            return Act::None;
        }
        match guard {
            Guard::Clear => {}
            Guard::Game => return self.stop(Why::Game),
            Guard::Held => return self.stop(Why::Held),
            Guard::Focus => return self.stop(Why::Focus),
        }
        let key = match self.next(snap) {
            Ok(Some(k)) => k,
            Ok(None) => return self.reached(now),
            Err(w) => return self.stop(w),
        };
        if self.left == 0 {
            return self.stop(Why::Changed);
        }
        let beside = |d: isize| snap.current.and_then(|c| c.checked_add_signed(d)).and_then(|i| snap.list.get(i)).map(|d| Expect::At(d.id));
        let expect = match key {
            Key::Prev => beside(-1),
            Key::Next => beside(1),
            Key::New => Some(Expect::Fresh),
            Key::Close => snap.current_id().map(Expect::Gone),
        };
        let Some(expect) = expect else { return self.stop(Why::Unknown) };
        self.left -= 1;
        self.pressed = true;
        self.slid = self.sliding;
        self.phase = Phase::Sent { key, expect, until: now + CONFIRM_MS };
        Act::Press(key)
    }

    /// The press from `send` was not taken.
    pub fn blocked(&mut self) -> Act {
        self.stop(Why::Blocked)
    }

    /// The registry changed. Windows writes several values one by one, so a state that is not the
    /// expected one is simply not the answer yet.
    pub fn on_change(&mut self, snap: &Snapshot, now: u64) -> Act {
        let Phase::Sent { key, expect, .. } = self.phase else { return Act::None };
        let Some(cur) = snap.current_id() else { return Act::None };
        let there = match expect {
            Expect::At(id) => cur == id,
            Expect::Fresh => !self.old.contains(&cur),
            Expect::Gone(id) => snap.index(&id).is_none(),
        };
        if !there {
            return Act::None;
        }
        let moves = |k: Key| matches!(k, Key::Prev | Key::Next);
        match self.next(snap) {
            Err(w) => self.stop(w),
            Ok(None) => self.reached(now),
            // Windows takes the arrows in a row; anything else waits for its slide to end.
            Ok(Some(k)) if moves(k) && moves(key) => {
                self.phase = Phase::Ready;
                Act::Ask
            }
            Ok(Some(_)) => self.settle(false, now),
        }
    }

    /// Windows' desktop slide came up or is over.
    pub fn on_slide(&mut self, up: bool, now: u64) -> Act {
        if up == self.sliding {
            return Act::None;
        }
        self.sliding = up;
        self.slid |= up;
        match self.phase {
            Phase::Settle { done, .. } => self.settle(done, now),
            _ => Act::None,
        }
    }

    /// The deadline passed.
    pub fn on_time(&mut self, now: u64) -> Act {
        match self.phase {
            Phase::Sent { until, .. } if now >= until => self.stop(Why::NoAnswer),
            Phase::Settle { until, done } if now >= until => self.settled(done),
            _ => Act::None,
        }
    }

    fn reached(&mut self, now: u64) -> Act {
        if let Goal::Go { stay: false, .. } = self.goal {
            self.phase = Phase::Idle;
            return Act::Leave;
        }
        self.settle(true, now)
    }

    fn settle(&mut self, done: bool, now: u64) -> Act {
        if self.slid && !self.sliding {
            return self.settled(done);
        }
        self.phase = Phase::Settle { until: now + if self.sliding { SLIDE_MS } else { SETTLE_MS }, done };
        if done && self.sliding {
            Act::Under
        } else {
            Act::None
        }
    }

    fn settled(&mut self, done: bool) -> Act {
        if done {
            self.phase = Phase::Idle;
            Act::Arrived
        } else {
            self.phase = Phase::Ready;
            Act::Ask
        }
    }

    fn stop(&mut self, why: Why) -> Act {
        self.phase = Phase::Idle;
        Act::Stop(why)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::spaces::Desktop;

    fn id(k: u8) -> Id {
        [k; 16]
    }

    /// Windows: the desktops, and what its shortcuts do to them.
    struct Pc {
        ids: Vec<u8>,
        cur: usize,
        presses: Vec<Key>,
    }

    impl Pc {
        fn new(n: u8, cur: usize) -> Pc {
            Pc { ids: (1..=n).collect(), cur, presses: Vec::new() }
        }
        fn snap(&self) -> Snapshot {
            Snapshot { list: self.ids.iter().map(|&k| Desktop { id: id(k), name: String::new(), wallpaper: None }).collect(), current: Some(self.cur) }
        }
        fn press(&mut self, k: Key) {
            self.presses.push(k);
            match k {
                Key::Prev => self.cur = self.cur.saturating_sub(1),
                Key::Next => self.cur = (self.cur + 1).min(self.ids.len() - 1),
                Key::New => {
                    self.ids.push(100);
                    self.cur = self.ids.len() - 1;
                }
                Key::Close => {
                    self.ids.remove(self.cur);
                    self.cur = self.cur.saturating_sub(1);
                }
            }
        }
    }

    /// Run to the end with Windows answering at once; `slides` = its animation is on.
    fn run(pc: &mut Pc, goal: Goal, slides: bool) -> Act {
        let mut sw = Switch::default();
        let mut now = 1000;
        let mut act = sw.start(goal, &pc.snap());
        for _ in 0..200 {
            now += 10;
            act = match act {
                Act::Ask => sw.send(&pc.snap(), Guard::Clear, now),
                Act::Press(k) => {
                    pc.press(k);
                    if slides {
                        assert_eq!(sw.on_slide(true, now), Act::None);
                    }
                    sw.on_change(&pc.snap(), now)
                }
                Act::Under => sw.on_slide(false, now),
                Act::None if sw.busy() && slides => sw.on_slide(false, now),
                Act::None if sw.busy() => {
                    now = sw.deadline().expect("waits for something");
                    sw.on_time(now)
                }
                end => {
                    assert!(!sw.busy() && sw.deadline().is_none());
                    return end;
                }
            };
        }
        panic!("never ends");
    }

    #[test]
    fn goes_step_by_step() {
        for slides in [false, true] {
            let mut pc = Pc::new(4, 0);
            assert_eq!(run(&mut pc, Goal::Go { to: id(4), stay: false }, slides), Act::Leave);
            assert_eq!((pc.cur, pc.presses.as_slice()), (3, [Key::Next; 3].as_slice()));
            assert_eq!(run(&mut pc, Goal::Go { to: id(2), stay: true }, slides), Act::Arrived);
            assert_eq!((pc.cur, pc.presses.len()), (1, 5));
        }
    }

    #[test]
    fn already_there_presses_nothing() {
        let mut pc = Pc::new(3, 1);
        assert_eq!(run(&mut pc, Goal::Go { to: id(2), stay: false }, false), Act::None);
        assert!(pc.presses.is_empty());
    }

    #[test]
    fn new_desktop_once() {
        for slides in [false, true] {
            let mut pc = Pc::new(1, 0);
            assert_eq!(run(&mut pc, Goal::New, slides), Act::Arrived);
            assert_eq!((pc.ids.len(), pc.cur, pc.presses.as_slice()), (2, 1, [Key::New].as_slice()));
        }
        // Before Windows ever wrote a list.
        let mut sw = Switch::default();
        assert_eq!(sw.start(Goal::New, &Snapshot::default()), Act::Ask);
        assert_eq!(sw.send(&Snapshot::default(), Guard::Clear, 0), Act::Press(Key::New));
        assert_eq!(sw.on_change(&Pc::new(2, 1).snap(), 10), Act::None);
        assert_eq!(sw.on_time(10 + SETTLE_MS), Act::Arrived);
    }

    #[test]
    fn closes_the_right_one_and_comes_back() {
        for slides in [false, true] {
            for n in 2..=5u8 {
                for from in 0..n as usize {
                    for shut in 1..=n {
                        let mut pc = Pc::new(n, from);
                        let origin = pc.ids[from];
                        assert_eq!(run(&mut pc, Goal::Close { id: id(shut) }, slides), Act::Arrived, "{n} {from} {shut}");
                        assert!(!pc.ids.contains(&shut) && pc.ids.len() == n as usize - 1);
                        assert_eq!(pc.presses.iter().filter(|k| **k == Key::Close).count(), 1);
                        if origin != shut {
                            assert_eq!(pc.ids[pc.cur], origin, "{n} {from} {shut}");
                        }
                    }
                }
            }
        }
        // The only desktop stays.
        assert_eq!(Switch::default().start(Goal::Close { id: id(1) }, &Pc::new(1, 0).snap()), Act::Stop(Why::Changed));
    }

    #[test]
    fn every_press_is_checked() {
        for (guard, why) in [(Guard::Game, Why::Game), (Guard::Held, Why::Held), (Guard::Focus, Why::Focus)] {
            let mut pc = Pc::new(3, 0);
            let mut sw = Switch::default();
            assert_eq!(sw.start(Goal::Go { to: id(3), stay: false }, &pc.snap()), Act::Ask);
            // Nothing happens without the app's answer.
            assert_eq!(sw.on_time(u64::MAX), Act::None);
            assert_eq!(sw.send(&pc.snap(), Guard::Clear, 0), Act::Press(Key::Next));
            pc.press(Key::Next);
            assert_eq!(sw.on_change(&pc.snap(), 5), Act::Ask);
            // A game came up between two steps.
            assert_eq!(sw.send(&pc.snap(), guard, 6), Act::Stop(why));
            assert!(!sw.busy());
            assert_eq!(sw.send(&pc.snap(), Guard::Clear, 7), Act::None);
        }
    }

    #[test]
    fn no_answer_stops_without_a_second_try() {
        let pc = Pc::new(3, 0);
        let mut sw = Switch::default();
        sw.start(Goal::Go { to: id(3), stay: true }, &pc.snap());
        assert_eq!(sw.send(&pc.snap(), Guard::Clear, 100), Act::Press(Key::Next));
        // Changes that are not the answer (a name, a wallpaper) don't count.
        assert_eq!(sw.on_change(&pc.snap(), 200), Act::None);
        assert_eq!(sw.on_time(100 + CONFIRM_MS - 1), Act::None);
        assert_eq!(sw.on_time(100 + CONFIRM_MS), Act::Stop(Why::NoAnswer));
        assert_eq!((sw.busy(), sw.deadline()), (false, None));
        // The answer comes after all: too late, nothing more is pressed.
        assert_eq!(sw.on_change(&Pc::new(3, 1).snap(), 9000), Act::None);
    }

    #[test]
    fn values_are_written_one_by_one() {
        let mut sw = Switch::default();
        let before = Pc::new(2, 0).snap();
        sw.start(Goal::New, &before);
        sw.send(&before, Guard::Clear, 0);
        // The list first, then the current desktop; in between it points nowhere.
        let mut half = Pc::new(3, 0).snap();
        assert_eq!(sw.on_change(&half, 10), Act::None);
        half.current = None;
        assert_eq!(sw.on_change(&half, 20), Act::None);
        assert_eq!(sw.deadline(), Some(CONFIRM_MS));
        half.current = Some(2);
        assert_eq!(sw.on_change(&half, 30), Act::None);
        assert_eq!(sw.deadline(), Some(30 + SETTLE_MS));
    }

    #[test]
    fn an_unknown_current_desktop_stops_it() {
        let mut s = Pc::new(3, 0).snap();
        s.current = None;
        for g in [Goal::New, Goal::Go { to: id(2), stay: false }, Goal::Close { id: id(2) }] {
            assert_eq!(Switch::default().start(g, &s), Act::Stop(Why::Unknown), "{g:?}");
        }
        // Lost right before the press.
        let mut sw = Switch::default();
        sw.start(Goal::Go { to: id(2), stay: false }, &Pc::new(3, 0).snap());
        assert_eq!(sw.send(&s, Guard::Clear, 0), Act::Stop(Why::Unknown));
    }

    #[test]
    fn somebody_else_moves_the_desktops() {
        // Swiped far away before the press: more steps than it set out to take.
        let mut sw = Switch::default();
        sw.start(Goal::Go { to: id(2), stay: false }, &Pc::new(4, 0).snap());
        let mut pc = Pc::new(4, 3);
        let mut act = Act::Ask;
        for _ in 0..4 {
            act = match act {
                Act::Ask => sw.send(&pc.snap(), Guard::Clear, 0),
                Act::Press(k) => {
                    pc.press(k);
                    sw.on_change(&pc.snap(), 0)
                }
                a => a,
            };
        }
        assert_eq!((act, pc.presses.len()), (Act::Stop(Why::Changed), 1));
        // The target was closed meanwhile.
        let mut sw = Switch::default();
        sw.start(Goal::Go { to: id(4), stay: false }, &Pc::new(4, 0).snap());
        assert_eq!(sw.send(&Pc::new(3, 0).snap(), Guard::Clear, 0), Act::Stop(Why::Changed));
    }

    #[test]
    fn waits_for_the_slide() {
        let mut pc = Pc::new(2, 0);
        let mut sw = Switch::default();
        sw.start(Goal::Go { to: id(2), stay: true }, &pc.snap());
        assert_eq!(sw.send(&pc.snap(), Guard::Clear, 0), Act::Press(Key::Next));
        pc.press(Key::Next);
        // The registry first, the slide a moment later.
        assert_eq!(sw.on_change(&pc.snap(), 20), Act::None);
        assert_eq!(sw.on_slide(true, 60), Act::Under);
        assert_eq!(sw.on_slide(true, 70), Act::None);
        assert_eq!(sw.on_time(20 + SETTLE_MS), Act::None);
        assert_eq!(sw.on_slide(false, 600), Act::Arrived);
        // A slide whose end is never seen does not keep it waiting forever.
        let mut sw = Switch::default();
        pc.cur = 0;
        sw.start(Goal::Go { to: id(2), stay: true }, &pc.snap());
        sw.send(&pc.snap(), Guard::Clear, 0);
        pc.cur = 1;
        sw.on_slide(true, 10);
        assert_eq!(sw.on_change(&pc.snap(), 20), Act::Under);
        assert_eq!(sw.on_time(20 + SLIDE_MS), Act::Arrived);
    }

    #[test]
    fn one_at_a_time() {
        let pc = Pc::new(3, 0);
        let mut sw = Switch::default();
        assert_eq!(sw.start(Goal::New, &pc.snap()), Act::Ask);
        assert_eq!(sw.start(Goal::Close { id: id(1) }, &pc.snap()), Act::None);
        assert_eq!(sw.send(&pc.snap(), Guard::Clear, 0), Act::Press(Key::New));
        sw.cancel();
        assert_eq!((sw.on_time(u64::MAX), sw.busy()), (Act::None, false));
    }
}
