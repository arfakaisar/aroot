//! How often a capture wakes us (ADR-012, amendment of 2026-12-20). Glass somebody works with, or
//! whose backdrop just started to change, follows the display. Content that simply goes on changing
//! under resting glass (a live wallpaper, a video) is followed at a fraction of that: the capture
//! session itself gets the longer interval, so the frames between don't even reach this process.
//! With nobody at the PC it is followed more slowly still, and after some minutes not at all: the
//! picture is held until input comes or something happens to the glass (amendment of 2026-12-23).
//! Only decisions here, no Windows calls.

use std::time::{Duration, Instant};

/// What the capture of one monitor is asked for.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Rate {
    /// The display's refresh (at most `glass_fps`).
    Full,
    /// Ambient motion under the Dock, the bar or a panel: `AMBIENT_HZ`.
    Ambient,
    /// Ambient motion under desktop glass only: half of that.
    Under,
    /// Nothing under glass changes while the screen goes on changing elsewhere.
    Slow,
    /// Nobody has been there for `HOLD_AFTER`: no capture at all, the glass keeps its picture.
    Held,
}

impl Rate {
    pub fn resting(self) -> bool {
        matches!(self, Rate::Ambient | Rate::Under)
    }
}

/// Ambient rate (Hz) under the Dock, the bar and panels. The Dock's blur is only 1 DIP and its rim
/// bends a sharp picture, so a lower rate shows as steps there. Desktop glass gets every second
/// frame of it, about 10: it frosts more and lies in the corner of the eye.
const AMBIENT_HZ: f64 = 20.0;
/// Changes have to go on this long, with nobody touching the glass, before the rate drops. Short
/// things (a scroll, a window opening) are over by then and were followed at full rate.
const AMBIENT_AFTER: Duration = Duration::from_millis(1500);
/// No frame for this long = the screen came to rest: the next change starts at full rate, and the
/// capture starts again once so that the glass surely shows the last picture. Longer than a
/// blinking caret's half period (530 ms).
const STILL: Duration = Duration::from_millis(600);
/// The Dock's share of the ambient rate stays this long after the last change under it (every
/// switch is a new capture session).
const LINGER: Duration = Duration::from_secs(4);
/// Nothing under glass changed for this long, and for at least `SLOW_AFTER` frames.
const SLOW_QUIET: Duration = Duration::from_millis(1500);
const SLOW_AFTER: u32 = 8;
/// While slow, a change that is followed by another within this long (two frames at the slow rate)
/// brings the full rate back. One on its own (a clock, a badge, a spinner that turned once) only draws
/// the glass: a new session each time cost more than the change.
const AGAIN: Duration = Duration::from_millis(600);
/// After a change on its own, and then no frame at all for this long: the last picture may have
/// been left out (it came too soon after the one before). Longer than a clock's second.
const LONE_STILL: Duration = Duration::from_millis(1500);
/// Nobody touched the PC for this long (reading, watching): ambient motion is followed at half its
/// rate.
const AWAY: Duration = Duration::from_secs(10);
/// For this long: not at all (`Rate::Held`).
const HOLD_AFTER: Duration = Duration::from_secs(5 * 60);
/// The ambient intervals never get longer than this many times: with more of them a frame of resting
/// desktop glass would come later than `STILL` (every one a motion that seems to have stopped).
const STRETCH_MAX: i64 = 4;

/// How many times longer the ambient intervals are now: twice on battery, twice with nobody there,
/// twice on a display `beside` the one with the Dock. (With the energy saver on glass is solid and
/// nothing is captured, `backdrop::solid`.)
pub(super) fn stretch(battery: bool, idle: Duration, beside: bool) -> i64 {
    let twice = |on: bool| if on { 2 } else { 1 };
    (twice(battery) * twice(idle >= AWAY) * twice(beside)).min(STRETCH_MAX)
}

/// The capture intervals (100 ns units) for ambient motion on a monitor at `hz`: (Dock and panels,
/// desktop glass). Whole numbers of display frames, so the steps are even; a quarter frame less
/// than that, so a frame composed a little early is not left for the next one. Never faster
/// than `full`.
pub(super) fn rest_intervals(hz: u32, full: i64) -> (i64, i64) {
    let hz = hz as f64;
    let n = (hz / AMBIENT_HZ).round().max(1.0);
    let at = |frames: f64| ((frames - 0.25) * 10_000_000.0 / hz).round() as i64;
    (at(n).max(full), at(2.0 * n).max(full))
}

/// Is a glass last looked at `since` ago due, when it is to follow every `every` and frames come
/// every `tick` (100 ns units)? Half a tick early counts: waiting for the next one is further off.
pub(super) fn due(since: Duration, every: i64, tick: i64) -> bool {
    (since.as_nanos() / 100) as i64 + tick / 2 >= every
}

/// One monitor's pace.
pub(super) struct Pace {
    rate: Rate,
    /// Somebody last did something with the glass or a window (`stir`).
    stir: Instant,
    /// Changes under glass have gone on since.
    since: Instant,
    /// The last change under any glass, and under glass that isn't desktop glass.
    hit: Instant,
    top: Option<Instant>,
    /// The last frame (not our own redraw), and frames since `hit`.
    frame: Instant,
    misses: u32,
    /// Slow, and something under glass changed: once so far.
    lone: Option<Instant>,
}

impl Pace {
    pub fn new(now: Instant) -> Pace {
        Pace { rate: Rate::Full, stir: now, since: now, hit: now, top: None, frame: now, misses: 0, lone: None }
    }

    pub fn rate(&self) -> Rate {
        self.rate
    }

    /// Glass is placed, faded or pointed at, or a window moves or comes to the front: full rate.
    pub fn stir(&mut self, now: Instant) {
        self.stir = now;
        self.lone = None;
        self.rate = Rate::Full;
    }

    /// Nobody has touched the PC for `idle`. true = from now on the picture is held: no frame comes any
    /// more until `stir`. Never within a moment of a touch or a moving window.
    pub fn hold(&mut self, now: Instant, idle: Duration) -> bool {
        if self.rate == Rate::Held || idle < HOLD_AFTER || self.stirred(now) {
            return false;
        }
        self.rate = Rate::Held;
        self.lone = None;
        true
    }

    /// Was it stirred a moment ago?
    pub fn stirred(&self, now: Instant) -> bool {
        now.duration_since(self.stir) < AMBIENT_AFTER
    }

    /// Whether the motion stopped has to be looked at by a timer (`settle`).
    pub fn watched(&self) -> bool {
        self.rate.resting() || self.lone.is_some()
    }

    /// A capture session started, or its first (whole) frame came: says nothing about changes.
    pub fn started(&mut self, now: Instant) {
        self.frame = now;
        self.misses = 0;
    }

    /// A frame came and changed something under the Dock, the bar or a panel (`top`) or under
    /// desktop glass (`under`); `own` = it held only our own redraws. The rate from here on.
    pub fn seen(&mut self, now: Instant, top: bool, under: bool, own: bool) -> Rate {
        // (A reading of the held picture that comes back late.)
        if self.rate == Rate::Held {
            return self.rate;
        }
        let quiet = now.duration_since(self.hit) >= SLOW_QUIET;
        if top || under {
            if quiet || self.rate == Rate::Slow || now.duration_since(self.frame) >= STILL {
                self.since = now;
            }
            self.hit = now;
            if top {
                self.top = Some(now);
            }
            self.misses = 0;
            if self.rate == Rate::Slow {
                let again = self.lone.is_some_and(|t| now.duration_since(t) <= AGAIN);
                self.lone = (!again).then_some(now);
                if !again {
                    self.frame = now;
                    return self.rate;
                }
            }
            self.rate = if now.duration_since(self.since.max(self.stir)) < AMBIENT_AFTER {
                Rate::Full
            } else if self.top.is_some_and(|t| now.duration_since(t) < LINGER) {
                Rate::Ambient
            } else {
                Rate::Under
            };
        } else {
            self.misses = self.misses.saturating_add(1);
            // Frames go on coming, so nothing was left out.
            if !own && self.lone.is_some_and(|t| now.duration_since(t) > AGAIN) {
                self.lone = None;
            }
            // (Not while somebody works with the glass: our own redraws under the pointer are
            // misses too, and every move of it would start a session at full rate again.)
            if quiet && self.misses >= SLOW_AFTER && !self.stirred(now) {
                self.rate = Rate::Slow;
            }
        }
        if !own {
            self.frame = now;
        }
        self.rate
    }

    /// Looked at by a one-shot timer while `watched`. Some = look again in this long; None = the
    /// screen is still (or nothing is watched): full rate, for one last frame and whatever is next.
    pub fn settle(&mut self, now: Instant) -> Option<Duration> {
        if !self.watched() {
            return None;
        }
        let still = if self.rate == Rate::Slow { LONE_STILL } else { STILL };
        let age = now.duration_since(self.frame);
        if age < still {
            return Some(still - age);
        }
        self.lone = None;
        self.rate = Rate::Full;
        self.since = now;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    /// Frames every `step` ms from `from` to `to` (ms after `t0`); the rate after the last one.
    fn run(p: &mut Pace, t0: Instant, from: u64, to: u64, step: u64, top: bool, under: bool) -> Rate {
        let mut t = from;
        while t <= to {
            p.seen(t0 + ms(t), top, under, false);
            t += step;
        }
        p.rate()
    }

    #[test]
    fn ambient_motion_slows_down_and_a_touch_brings_it_back() {
        let t0 = Instant::now();
        let mut p = Pace::new(t0);
        assert_eq!(run(&mut p, t0, 16, 1480, 16, true, true), Rate::Full);
        assert_eq!(run(&mut p, t0, 1500, 1600, 16, true, true), Rate::Ambient);
        assert_eq!(run(&mut p, t0, 1650, 60_000, 50, true, true), Rate::Ambient, "for as long as it goes on");
        p.stir(t0 + ms(60_010));
        assert_eq!(p.rate(), Rate::Full, "at once");
        assert_eq!(run(&mut p, t0, 60_020, 61_500, 16, true, false), Rate::Full);
        assert_eq!(run(&mut p, t0, 61_520, 61_530, 16, true, false), Rate::Ambient);
    }

    #[test]
    fn only_desktop_glass_goes_slower() {
        let t0 = Instant::now();
        let mut p = Pace::new(t0);
        assert_eq!(run(&mut p, t0, 16, 2000, 16, false, true), Rate::Under);
        // Something under the Dock too: its rate, and back some time after that stopped.
        assert_eq!(run(&mut p, t0, 2100, 2100, 100, true, true), Rate::Ambient);
        assert_eq!(run(&mut p, t0, 2150, 5000, 50, false, true), Rate::Ambient);
        assert_eq!(run(&mut p, t0, 5050, 6200, 50, false, true), Rate::Under);
    }

    #[test]
    fn bursts_start_at_full_rate() {
        let t0 = Instant::now();
        let mut p = Pace::new(t0);
        // Scrolling a page under the Dock for a second at a time, reading in between.
        for k in 0..10u64 {
            assert_eq!(run(&mut p, t0, 5000 + k * 2000, 6000 + k * 2000, 16, true, false), Rate::Full);
        }
        // A clock that ticks once a second on a still screen never counts as motion.
        let mut p = Pace::new(t0);
        assert_eq!(run(&mut p, t0, 1000, 30_000, 1000, true, false), Rate::Full);
    }

    #[test]
    fn a_still_screen_ends_it() {
        let t0 = Instant::now();
        let mut p = Pace::new(t0);
        assert_eq!(run(&mut p, t0, 16, 3000, 16, true, false), Rate::Ambient);
        let last = 16 + (3000 - 16) / 16 * 16;
        assert_eq!(p.settle(t0 + ms(last + 100)), Some(STILL - ms(100)));
        // Our own redraws don't keep it awake.
        p.seen(t0 + ms(last + 500), false, false, true);
        assert_eq!(p.settle(t0 + ms(last + 600)), None);
        assert_eq!(p.rate(), Rate::Full);
        assert_eq!(p.settle(t0 + ms(last + 700)), None, "nothing more to look at");
    }

    #[test]
    fn slow_while_the_changes_are_elsewhere() {
        let t0 = Instant::now();
        let mut p = Pace::new(t0);
        // Time alone is not enough, nor are frames alone.
        assert_eq!(p.seen(t0 + ms(1600), false, false, false), Rate::Full);
        let mut p = Pace::new(t0);
        assert_eq!(run(&mut p, t0, 16, 1490, 16, false, false), Rate::Full);
        assert_eq!(run(&mut p, t0, 1500, 1530, 16, false, false), Rate::Slow);
        // Slow until changes reach glass, then full with the second one (and ambient if they go on).
        assert_eq!(run(&mut p, t0, 1750, 9000, 250, false, false), Rate::Slow);
        assert_eq!(p.seen(t0 + ms(9000), true, false, false), Rate::Slow);
        assert_eq!(p.seen(t0 + ms(9250), true, false, false), Rate::Full);
        assert_eq!(run(&mut p, t0, 9266, 11_000, 16, true, false), Rate::Ambient);
        // From ambient too.
        assert_eq!(run(&mut p, t0, 11_050, 13_000, 50, false, false), Rate::Slow);
    }

    #[test]
    fn a_change_now_and_then_stays_slow() {
        let t0 = Instant::now();
        let mut p = Pace::new(t0);
        assert_eq!(run(&mut p, t0, 16, 5000, 16, false, false), Rate::Slow);
        // A spinner elsewhere, a clock under the glass once a second: no new session.
        for k in 0..8u64 {
            assert_eq!(p.seen(t0 + ms(6000 + k * 1000), true, false, false), Rate::Slow);
            assert!(p.watched());
            assert_eq!(run(&mut p, t0, 6250 + k * 1000, 6750 + k * 1000, 250, false, false), Rate::Slow);
            assert_eq!(p.settle(t0 + ms(6800 + k * 1000)), None);
            assert_eq!(p.rate(), Rate::Slow);
        }
        // The clock alone: its next second comes before the timer gives up.
        for k in 0..5u64 {
            assert_eq!(p.seen(t0 + ms(20_000 + k * 1000), true, false, false), Rate::Slow);
            assert!(p.settle(t0 + ms(20_999 + k * 1000)).is_some());
        }
        // The last change and then nothing: one more look at full rate.
        assert_eq!(p.settle(t0 + ms(25_500)), None);
        assert_eq!(p.rate(), Rate::Full);
        assert!(!p.watched());
        // Somebody comes: at once, the change before doesn't count any more.
        assert_eq!(run(&mut p, t0, 30_000, 35_000, 16, false, false), Rate::Slow);
        p.seen(t0 + ms(35_100), true, false, false);
        p.stir(t0 + ms(35_110));
        assert!(p.rate() == Rate::Full && !p.watched());
    }

    #[test]
    fn slower_on_battery_and_with_nobody_there() {
        let (now, gone) = (ms(9_900), ms(10_000));
        assert_eq!([stretch(false, now, false), stretch(true, now, false), stretch(false, gone, false), stretch(true, gone, false)], [1, 2, 2, 4]);
        // A display without the Dock: half of what the one with it gets, down to the limit.
        assert_eq!([stretch(false, now, true), stretch(true, now, true), stretch(false, gone, true), stretch(true, gone, true)], [2, 4, 4, 4]);
        // Even then frames come sooner than the screen would count as still.
        for hz in [50u32, 60, 75, 144, 165] {
            let (top, under) = rest_intervals(hz, 10_000_000 / hz as i64);
            assert!(Duration::from_nanos((top.max(under) * STRETCH_MAX) as u64 * 100) < STILL);
        }
    }

    #[test]
    fn with_nobody_there_the_picture_is_held() {
        let t0 = Instant::now();
        let mut p = Pace::new(t0);
        assert_eq!(run(&mut p, t0, 16, 3000, 16, true, true), Rate::Ambient);
        assert!(!p.hold(t0 + ms(3000), HOLD_AFTER - ms(1)));
        assert!(p.hold(t0 + ms(3000), HOLD_AFTER));
        // Nothing to look at by a timer, and nothing that was still under way starts it again.
        assert!(!p.watched() && !p.rate().resting());
        assert_eq!(p.settle(t0 + ms(9000)), None);
        assert_eq!(p.seen(t0 + ms(3010), true, true, false), Rate::Held);
        assert!(!p.hold(t0 + ms(9000), HOLD_AFTER), "told once");
        // Input, or a window that comes to the front by itself: full rate at once.
        p.stir(t0 + ms(60_000));
        assert_eq!(p.rate(), Rate::Full);
        assert!(!p.hold(t0 + ms(60_000) + AMBIENT_AFTER - ms(1), HOLD_AFTER), "not while something happens to it");
        assert_eq!(run(&mut p, t0, 60_016, 61_400, 16, true, false), Rate::Full);
        // Still nobody there: held again when that is over, whatever the rate.
        assert!(p.hold(t0 + ms(61_500), HOLD_AFTER));
        let mut p = Pace::new(t0);
        assert_eq!(run(&mut p, t0, 16, 5000, 16, false, false), Rate::Slow);
        assert!(p.hold(t0 + ms(5000), HOLD_AFTER), "frames of changes elsewhere wake us too");
    }

    #[test]
    fn never_slow_under_the_pointer() {
        let t0 = Instant::now();
        let mut p = Pace::new(t0);
        assert_eq!(run(&mut p, t0, 16, 5000, 16, false, false), Rate::Slow);
        // The pointer along the Dock: only our own redraws come, for seconds.
        let mut t = 5000;
        while t < 9000 {
            p.stir(t0 + ms(t));
            for k in 1..=20 {
                assert_eq!(p.seen(t0 + ms(t + k * 8), false, false, true), Rate::Full, "no new session with every move");
            }
            t += 160;
        }
        // It left: slow again after a moment.
        assert_eq!(run(&mut p, t0, t, t + 1200, 16, false, false), Rate::Full);
        assert_eq!(run(&mut p, t0, t + 1210, t + 1600, 16, false, false), Rate::Slow);
    }

    #[test]
    fn intervals_are_whole_display_frames() {
        for hz in [50u32, 60, 75, 100, 120, 144, 165, 240] {
            let frame = 10_000_000.0 / hz as f64;
            let (top, under) = rest_intervals(hz, frame as i64);
            let fps = |v: i64| hz as f64 / (v as f64 / frame).ceil();
            assert!((15.0..=22.0).contains(&fps(top)), "{hz} Hz: {}", fps(top));
            assert!((fps(under) * 2.0 - fps(top)).abs() < 1e-6, "{hz} Hz: {}", fps(under));
        }
        // A low `glass_fps` stays the limit.
        assert_eq!(rest_intervals(60, 666_667).0, 666_667);
    }

    #[test]
    fn desktop_glass_takes_every_second_frame() {
        let (top, under) = rest_intervals(60, 166_667);
        assert!(!due(ms(50), under, top) && due(ms(100), under, top));
        assert!(!due(ms(52), under, top) && due(ms(97), under, top), "uneven frames");
    }
}
