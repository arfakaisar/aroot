//! The time an animation frame is drawn for (ADR-040). A thread that waits for a display wakes up
//! a little after the refresh, now 0.1 ms, now 2 ms: motion that steps by the wake-up times moves
//! too far in one frame and too little in the next, which shows as a faint tremble at 165 Hz
//! although no frame is dropped. Frames therefore step by whole refresh periods of the clock they
//! waited for. The period is learned from the wake-ups (a 75 Hz monitor runs at 74.973 Hz, a
//! laptop with Dynamic Refresh Rate at something else than it says), so the frame time never
//! drifts away from the real one.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

/// How much of what a wake-up is off goes into the frame time, and into the period.
const PULL: f64 = 0.08;
const LEARN: f64 = 0.01;
/// A pause this long is no animation frame: start again from the real time.
const STALL: f64 = 0.12;
/// Gaps looked at to tell what the period really is.
const GAPS: usize = 15;

/// Follows the refreshes behind the wake-ups.
pub(super) struct Steady {
    /// The last frame's time and when it really woke (None: the next frame starts anew).
    at: Option<(Instant, Instant)>,
    hz: u32,
    /// The refresh period as learned (s), and the last gaps between wake-ups.
    period: f64,
    gaps: [f64; GAPS],
    seen: usize,
}

impl Steady {
    pub const fn new() -> Steady {
        Steady { at: None, hz: 0, period: 0.0, gaps: [0.0; GAPS], seen: 0 }
    }

    pub fn reset(&mut self) {
        self.at = None;
    }

    /// The frame that woke at `now` after waiting for a clock of `hz` (0 = no display's clock: the
    /// real time then).
    pub fn frame(&mut self, now: Instant, hz: u32) -> Instant {
        let Some((at, woke)) = self.at.filter(|_| hz > 0) else {
            self.at = (hz > 0).then_some((now, now));
            return now;
        };
        if hz != self.hz {
            (self.hz, self.period, self.seen) = (hz, 1.0 / hz as f64, 0);
        }
        let gap = now.saturating_duration_since(woke).as_secs_f64();
        if gap > STALL {
            self.at = Some((now, now));
            return now;
        }
        self.gaps[self.seen % GAPS] = gap;
        self.seen += 1;
        self.check();
        // (The frame time may be a little ahead of the clock.)
        let gone = if now >= at { (now - at).as_secs_f64() } else { -(at - now).as_secs_f64() };
        let next = if gone < 0.35 * self.period {
            // Woken twice in one refresh: the same picture, no step.
            at
        } else if gone < 0.6 * self.period {
            // Sooner than any lateness explains: the panel went to a faster rate (`check` learns it).
            now
        } else {
            let n = (gone / self.period).round().max(1.0);
            let off = gone - n * self.period;
            if self.seen < GAPS && off.abs() > 0.22 * self.period {
                // Not sure of the period yet.
                now
            } else {
                let step = n * self.period + PULL * off;
                self.period += LEARN * off / n;
                at + Duration::from_secs_f64(step.max(0.0))
            }
        };
        self.at = Some((next, now));
        next
    }

    /// Windows may run the panel at another rate than it says (Dynamic Refresh Rate: 60 or 120 Hz
    /// on a 165 Hz panel). Then the usual gap between wake-ups is no whole number of periods, and
    /// it is the period.
    fn check(&mut self) {
        if self.seen < GAPS {
            return;
        }
        let mut v = self.gaps;
        v.sort_by(f64::total_cmp);
        // (The mean of what is about as long as the middle one: lateness evens out in it, and a
        // dropped refresh doesn't count.)
        let mid = v[GAPS / 2];
        let like: Vec<f64> = v.into_iter().filter(|g| (0.5 * mid..=1.6 * mid).contains(g)).collect();
        let usual = like.iter().sum::<f64>() / like.len().max(1) as f64;
        let n = (usual / self.period).round().max(1.0);
        if usual > 0.002 && (usual - n * self.period).abs() > 0.1 * self.period {
            self.period = usual;
        }
    }
}

thread_local! {
    static STEADY: RefCell<Steady> = const { RefCell::new(Steady::new()) };
    /// Rate of the clock the last wait ended on (0 = none, or it isn't known).
    static CLOCK: Cell<u32> = const { Cell::new(0) };
    /// The running frame's time.
    static FRAME: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// The wait before the next frame ended on a clock of `hz` (0 = on none).
pub(super) fn waited(hz: u32) {
    CLOCK.with(|c| c.set(hz));
}

/// Frames stopped: the next run starts from the real time.
pub(super) fn rest() {
    waited(0);
    STEADY.with(|s| s.borrow_mut().reset());
}

/// An animation frame begins; `frame_end` ends it. Between them `now` stands still.
pub fn frame_begin() {
    let hz = CLOCK.with(|c| c.take());
    let at = STEADY.with(|s| s.borrow_mut().frame(Instant::now(), hz));
    FRAME.with(|f| f.set(Some(at)));
}

pub fn frame_end() {
    FRAME.with(|f| f.set(None));
}

/// The time to draw for: inside an animation frame that frame's, otherwise now.
pub fn now() -> Instant {
    FRAME.with(|f| f.get()).unwrap_or_else(Instant::now)
}

/// Seconds from `t` to `now` (0 for a moment still to come).
pub fn since(t: Instant) -> f32 {
    now().saturating_duration_since(t).as_secs_f32()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Refreshes at `hz`, the thread woken `late` seconds after each; the steps of the frame time
    /// and the last frame's distance from its refresh.
    fn run(says: u32, hz: f64, frames: usize, late: &dyn Fn(usize) -> f64) -> (Vec<f64>, f64) {
        let t0 = Instant::now();
        let mut s = Steady::new();
        let mut steps = Vec::new();
        let (mut last, mut off) = (None::<Instant>, 0.0);
        for k in 0..frames {
            let real = k as f64 / hz;
            let at = s.frame(t0 + Duration::from_secs_f64(real + late(k)), says);
            if let Some(l) = last {
                steps.push(at.saturating_duration_since(l).as_secs_f64());
            }
            off = at.saturating_duration_since(t0).as_secs_f64() - real;
            last = Some(at);
        }
        (steps, off)
    }

    /// A wake-up jitter without a pattern, 0..=2 ms.
    fn jitter(k: usize) -> f64 {
        ((k * 7919 + 13) % 101) as f64 / 101.0 * 0.002
    }

    #[test]
    fn steps_are_even_although_wakeups_are_not() {
        for (says, hz) in [(165u32, 165.0003), (75, 74.973), (60, 59.94), (240, 240.0)] {
            let (steps, off) = run(says, hz, 2000, &jitter);
            let p = 1.0 / hz;
            let worst = steps[60..].iter().map(|s| (s - p).abs()).fold(0.0, f64::max);
            assert!(worst < 0.000_15, "{says} Hz: a step is {:.3} ms off", worst * 1000.0);
            assert!(off.abs() < 0.003, "{says} Hz: the frame time drifts, {:.2} ms", off * 1000.0);
        }
    }

    #[test]
    fn a_dropped_refresh_is_two_steps() {
        let t0 = Instant::now();
        let mut s = Steady::new();
        let mut at = |k: u64| s.frame(t0 + Duration::from_micros(k * 13_333), 75);
        let a: Vec<Instant> = [0, 1, 2, 4, 5].map(&mut at).to_vec();
        let d: Vec<f64> = a.windows(2).map(|w| (w[1] - w[0]).as_secs_f64() * 75.0).collect();
        assert!((d[1] - 1.0).abs() < 0.02 && (d[2] - 2.0).abs() < 0.02 && (d[3] - 1.0).abs() < 0.02, "{d:?}");
    }

    /// Dynamic Refresh Rate: Windows says 165 Hz while the panel runs at 60 or 120.
    #[test]
    fn learns_the_rate_the_panel_really_runs_at() {
        for hz in [48.0, 60.0, 82.5, 100.0, 120.0, 144.0] {
            for late in [&|_| 0.0, &jitter as &dyn Fn(usize) -> f64] {
                let (steps, off) = run(165, hz, 1000, late);
                let worst = steps[80..].iter().map(|s| (s * hz - 1.0).abs()).fold(0.0, f64::max);
                assert!(worst < 0.05, "{hz} Hz: {worst}");
                assert!(off.abs() < 0.003, "{hz} Hz: {off}");
            }
        }
    }

    /// The panel speeds up in the middle of an animation (Dynamic Refresh Rate, 60 to 165 Hz).
    #[test]
    fn no_leap_when_the_panel_speeds_up() {
        let (slow, fast) = (1.0 / 60.0, 1.0 / 165.0);
        let t0 = Instant::now();
        let mut s = Steady::new();
        let mut t = 0.0;
        for _ in 0..60 {
            t += slow;
            s.frame(t0 + Duration::from_secs_f64(t), 165);
        }
        let mut last = s.frame(t0 + Duration::from_secs_f64(t + fast), 165);
        for k in 2..60 {
            let at = s.frame(t0 + Duration::from_secs_f64(t + k as f64 * fast), 165);
            let step = at.saturating_duration_since(last).as_secs_f64() / fast;
            assert!((0.8..1.2).contains(&step), "frame {k}: a step of {step:.2} refreshes");
            last = at;
        }
    }

    #[test]
    fn real_time_without_a_display_clock() {
        let t0 = Instant::now();
        let mut s = Steady::new();
        for ms in [0u64, 7, 19, 30] {
            let t = t0 + Duration::from_millis(ms);
            assert_eq!(s.frame(t, 0), t);
        }
        // And after a stall.
        s.frame(t0 + Duration::from_millis(40), 60);
        s.frame(t0 + Duration::from_millis(57), 60);
        let t = t0 + Duration::from_millis(900);
        assert_eq!(s.frame(t, 60), t);
        // Woken again at once: no step.
        assert_eq!(s.frame(t + Duration::from_millis(1), 60), t);
    }

    #[test]
    fn time_stands_still_inside_a_frame() {
        frame_begin();
        let a = now();
        std::thread::sleep(Duration::from_millis(2));
        assert_eq!(a, now());
        assert_eq!(since(a + Duration::from_secs(1)), 0.0);
        frame_end();
        assert!(now() > a);
    }
}
