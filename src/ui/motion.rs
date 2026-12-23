//! Motion: frame pacing on the compositor clock, the UI thread's QoS while something moves,
//! Apple-style springs, and a frame profiler (`AROOT_PROF=1`).
//!
//! Pacing: every animation frame waits for the refresh of the fastest display on which something
//! moves (`displays`): the compositor clock, or that display's own vblank when a faster one drives
//! the clock (`vblank`). Each frame lands on its own refresh and steps by whole refreshes
//! (`steady`). A timer at 120 fps on a 165 Hz panel showed some frames for one refresh and some for
//! two (visible judder).
//!
//! QoS: the process runs under EcoQoS at rest (E-cores, low clock). While frames run, the UI
//! thread opts out (HighQoS) so a frame fits in one refresh; at rest it follows the process
//! again. Nothing runs at rest, so idle costs stay 0.

mod displays; // whose refresh the frames follow
mod steady; // the time a frame is drawn for
mod vblank;

use std::cell::Cell;
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::*;

pub use displays::{displays_under, due};
pub use steady::{frame_begin, frame_end, now, since};
pub use vblank::{displays_changed, follow, pace_hz, vblank_pacing, wait_frame};

type WaitClock = unsafe extern "system" fn(u32, *const HANDLE, u32) -> u32;
type Boost = unsafe extern "system" fn(BOOL) -> HRESULT;

thread_local! {
    static WAIT: Cell<Option<Option<WaitClock>>> = const { Cell::new(None) };
    static BOOST: Cell<Option<Option<Boost>>> = const { Cell::new(None) };
    static HIGH: Cell<bool> = const { Cell::new(false) };
}

fn wait_fn() -> Option<WaitClock> {
    WAIT.with(|w| {
        if let Some(f) = w.get() {
            return f;
        }
        // Windows 11 (dcomp.dll); looked up at run time so older systems still start.
        let f = unsafe {
            LoadLibraryW(w!("dcomp.dll"))
                .ok()
                .and_then(|m| GetProcAddress(m, s!("DCompositionWaitForCompositorClock")))
                .map(|p| std::mem::transmute::<_, WaitClock>(p))
        };
        w.set(Some(f));
        f
    })
}

fn boost_fn() -> Option<Boost> {
    BOOST.with(|b| {
        if let Some(f) = b.get() {
            return f;
        }
        let f = unsafe {
            LoadLibraryW(w!("dcomp.dll"))
                .ok()
                .and_then(|m| GetProcAddress(m, s!("DCompositionBoostCompositorClock")))
                .map(|p| std::mem::transmute::<_, Boost>(p))
        };
        b.set(Some(f));
        f
    })
}

/// Wait for the next compositor frame. false = no compositor clock (or it didn't tick in
/// `timeout_ms`): the caller paces with its timer.
pub fn wait_vsync(timeout_ms: u32) -> bool {
    match wait_fn() {
        // WAIT_OBJECT_0 + count (0 handles) = the clock ticked.
        Some(f) => unsafe { f(0, std::ptr::null(), timeout_ms) == 0 },
        None => false,
    }
}

/// Ask DWM for the panel's full rate, or take that back (`vblank::boost`).
fn boost_clock(on: bool) {
    if let Some(f) = boost_fn() {
        unsafe {
            let _ = f(BOOL::from(on));
        }
    }
}

/// HighQoS for this (UI) thread while frames run; `false` hands it back to the process
/// setting (EcoQoS when `eco_mode` is on). The compositor clock is boosted meanwhile where the
/// frames follow it (`vblank::boost`).
pub fn high_qos(on: bool) {
    if !on {
        // Frames stopped (or a game-mode frame, which wakes the vblank helper again).
        vblank::rest();
        steady::rest();
    }
    if HIGH.with(|h| h.replace(on)) == on {
        return;
    }
    vblank::set_high(on);
    thread_high_qos(on);
}

/// HighQoS for the calling thread, or (`false`) the process setting again.
fn thread_high_qos(on: bool) {
    unsafe {
        let st = THREAD_POWER_THROTTLING_STATE {
            Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: if on { THREAD_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
            StateMask: 0,
        };
        let _ = SetThreadInformation(GetCurrentThread(), ThreadPowerThrottling, &st as *const _ as *const _, std::mem::size_of::<THREAD_POWER_THROTTLING_STATE>() as u32);
    }
}

// ---------------------------------------------------------------- springs

/// A spring in Apple's terms (SwiftUI `Spring(duration:bounce:)`): `duration` is the
/// perceptual duration (s), `bounce` 0 = critically damped, 0.15 snappy, 0.3 bouncy.
#[derive(Clone, Copy, Debug)]
pub struct Curve {
    k: f32,
    c: f32,
}

impl Curve {
    pub fn new(duration: f32, bounce: f32) -> Curve {
        let d = duration.max(0.02);
        let w = std::f32::consts::TAU / d;
        let c = if bounce >= 0.0 { 4.0 * std::f32::consts::PI * (1.0 - bounce) / d } else { 4.0 * std::f32::consts::PI / (d * (1.0 + bounce)) };
        Curve { k: w * w, c }
    }

    /// Reduce Motion (HIG): springs bounce less and settle sooner.
    pub fn tamed(self) -> Curve {
        if crate::ui::appearance::reduce_motion() {
            let w = self.k.sqrt() * 1.4;
            Curve { k: w * w, c: 2.0 * w }
        } else {
            self
        }
    }
}

/// `.smooth`: no overshoot (dock magnification, slides, resizes).
pub fn smooth(duration: f32) -> Curve {
    Curve::new(duration, 0.0).tamed()
}

/// `.snappy`: a hint of overshoot (presses, toggles, panels opening).
pub fn snappy(duration: f32) -> Curve {
    Curve::new(duration, 0.15).tamed()
}

/// A value that follows its target like a spring and keeps its velocity when the target
/// changes mid-flight (HIG: interruptible, never restarts from rest).
#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub x: f32,
    pub v: f32,
    pub target: f32,
}

impl Spring {
    pub const fn at(x: f32) -> Spring {
        Spring { x, v: 0.0, target: x }
    }

    pub fn set(&mut self, target: f32) {
        self.target = target;
    }

    /// Advance by `dt` seconds. true = still moving. `eps` = how close counts as arrived
    /// (in the value's units: 0.001 for 0..1 amounts, 0.2 for pixels).
    pub fn step(&mut self, curve: Curve, dt: f32, eps: f32) -> bool {
        step(&mut self.x, &mut self.v, self.target, curve, dt, eps)
    }
}

/// One spring step on loose fields (`x` moves towards `target` with velocity `v`).
/// true = still moving.
pub fn step(x: &mut f32, v: &mut f32, target: f32, curve: Curve, dt: f32, eps: f32) -> bool {
    if *x == target && *v == 0.0 {
        return false;
    }
    let mut left = dt.clamp(0.0, 0.064);
    // Semi-implicit Euler in steps of at most 1/480 s: stable for every curve used here.
    while left > 0.0 {
        let h = left.min(1.0 / 480.0);
        let a = -curve.k * (*x - target) - curve.c * *v;
        *v += a * h;
        *x += *v * h;
        left -= h;
    }
    if (*x - target).abs() < eps && v.abs() < eps * 12.0 {
        *x = target;
        *v = 0.0;
        return false;
    }
    true
}

/// Seconds since the last call on this clock (clamped to one long frame: a stall doesn't
/// teleport anything). Inside an animation frame: whole refreshes (`steady`).
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    last: Option<Instant>,
}

impl Clock {
    pub const fn new() -> Clock {
        Clock { last: None }
    }

    pub fn dt(&mut self) -> f32 {
        let now = steady::now();
        let dt = self.last.map(|l| now.saturating_duration_since(l).as_secs_f32()).unwrap_or(1.0 / 120.0);
        self.last = Some(now);
        dt.clamp(0.0, 0.05)
    }

    /// Animation (re)starts: the next dt is one frame, not the time since the last run.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

impl Default for Clock {
    fn default() -> Self {
        Clock::new()
    }
}

// ---------------------------------------------------------------- easing

/// 0 at `a`, 1 at `b`, Hermite in between (a plain step when `a` and `b` meet).
pub fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    if (b - a).abs() < 1e-6 {
        return if x < a { 0.0 } else { 1.0 };
    }
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Cubic ease-in-out on 0..1.
pub fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// Cubic ease-out on 0..1.
pub fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

// ---------------------------------------------------------------- profiler

/// Profiler phases (time summed per run): what a frame spends its work on.
pub const PH_LIQUID: usize = 0;
pub const PH_RENDER: usize = 1;
pub const PH_PRESENT: usize = 2;
pub const PH_PLACE: usize = 3;
const PH_NAMES: [&str; 4] = ["liquid", "render", "present", "place"];

thread_local! {
    static PHASE: Cell<[Duration; 4]> = const { Cell::new([Duration::ZERO; 4]) };
}

/// Time a phase of the frame (`AROOT_PROF=1` only; otherwise just runs `f`).
pub fn prof_phase<R>(ph: usize, f: impl FnOnce() -> R) -> R {
    if !prof_on() {
        return f();
    }
    let t = Instant::now();
    let r = f();
    let d = t.elapsed();
    PHASE.with(|p| {
        let mut a = p.get();
        a[ph] += d;
        p.set(a);
    });
    r
}

thread_local! {
    static PROF: Cell<Option<Prof>> = const { Cell::new(None) };
    static PROF_ON: Cell<Option<bool>> = const { Cell::new(None) };
}

#[derive(Clone, Copy)]
struct Prof {
    since: Instant,
    last: Option<Instant>,
    frames: u32,
    work: Duration,
    work_max: Duration,
    gap_max: Duration,
    /// Frames that took longer than one refresh to come after the previous one.
    late: u32,
    /// How far the gaps were from a whole number of refreshes, summed: the unevenness of the
    /// wake-ups that `steady` keeps out of the motion.
    uneven: f32,
}

impl Prof {
    fn new(since: Instant, last: Option<Instant>) -> Prof {
        Prof { since, last, frames: 0, work: Duration::ZERO, work_max: Duration::ZERO, gap_max: Duration::ZERO, late: 0, uneven: 0.0 }
    }
}

/// Distance (s) of a gap from the nearest whole number of periods.
fn off_beat(gap: f32, period: f32) -> f32 {
    let n = (gap / period.max(1e-4)).round().max(1.0);
    (gap - n * period).abs()
}

/// `AROOT_PROF=1`: log how long a one-off step took (e.g. building a menu before it opens).
pub fn prof_note(what: &str, since: Instant) {
    if prof_on() {
        crate::util::log(&format!("prof: {what} {:.2} ms", since.elapsed().as_secs_f32() * 1000.0));
    }
}

fn prof_on() -> bool {
    PROF_ON.with(|p| {
        if let Some(v) = p.get() {
            return v;
        }
        let v = std::env::var("AROOT_PROF").is_ok_and(|v| v == "1");
        p.set(Some(v));
        v
    })
}

/// One animation frame finished (`work` = time spent in it). Logs a summary every 2 s while
/// frames run (`AROOT_PROF=1` only).
pub fn prof_frame(start: Instant, period: Duration) {
    if !prof_on() {
        return;
    }
    let now = Instant::now();
    let work = now - start;
    PROF.with(|p| {
        let mut s = p.get().unwrap_or(Prof::new(now, None));
        if let Some(l) = s.last {
            let gap = start - l;
            s.gap_max = s.gap_max.max(gap);
            s.uneven += off_beat(gap.as_secs_f32(), period.as_secs_f32());
            if gap > period.mul_f32(1.5) {
                s.late += 1;
            }
        }
        s.last = Some(start);
        s.frames += 1;
        s.work += work;
        s.work_max = s.work_max.max(work);
        if now - s.since >= Duration::from_secs(2) {
            let secs = (now - s.since).as_secs_f32();
            crate::util::log(&format!(
                "prof: {:.0} fps, work avg {:.2} ms max {:.2} ms, gap max {:.1} ms, late {}, uneven {:.2} ms (period {:.2} ms)",
                s.frames as f32 / secs,
                s.work.as_secs_f32() * 1000.0 / s.frames.max(1) as f32,
                s.work_max.as_secs_f32() * 1000.0,
                s.gap_max.as_secs_f32() * 1000.0,
                s.late,
                s.uneven * 1000.0 / s.frames.max(1) as f32,
                period.as_secs_f32() * 1000.0
            ));
            s = Prof::new(now, s.last);
        }
        p.set(Some(s));
    });
}

/// Frames stopped: a summary of this run (short ones like a panel opening never reach the
/// 2 s report), then the next run starts fresh.
pub fn prof_idle() {
    if !prof_on() {
        return;
    }
    PROF.with(|p| {
        if let Some(s) = p.take() {
            let ph = PHASE.with(|p| p.replace([Duration::ZERO; 4]));
            if s.frames >= 8 {
                let secs = s.last.map(|l| (l - s.since).as_secs_f32()).unwrap_or(0.0).max(0.001);
                let phases: Vec<String> = ph.iter().zip(PH_NAMES).filter(|(d, _)| !d.is_zero()).map(|(d, n)| format!("{n} {:.2}", d.as_secs_f32() * 1000.0 / s.frames as f32)).collect();
                crate::util::log(&format!(
                    "prof run: {} frames in {:.0} ms ({:.0} fps), work avg {:.2} ms max {:.2} ms, gap max {:.1} ms, late {}, uneven {:.2} ms | per frame: {}",
                    s.frames,
                    secs * 1000.0,
                    (s.frames - 1) as f32 / secs,
                    s.work.as_secs_f32() * 1000.0 / s.frames as f32,
                    s.work_max.as_secs_f32() * 1000.0,
                    s.gap_max.as_secs_f32() * 1000.0,
                    s.late,
                    s.uneven * 1000.0 / s.frames as f32,
                    phases.join(", ")
                ));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_settles_on_target() {
        let mut s = Spring::at(0.0);
        s.set(1.0);
        let c = Curve::new(0.3, 0.0);
        let mut t = 0.0;
        while s.step(c, 1.0 / 120.0, 0.001) {
            t += 1.0 / 120.0;
            assert!(t < 2.0, "never settled");
        }
        assert_eq!(s.x, 1.0);
        // Critically damped: about the duration, never past the target.
        assert!(t > 0.15 && t < 0.8, "{t}");
    }

    #[test]
    fn bouncy_overshoots_smooth_does_not() {
        for (b, over) in [(0.0, false), (0.3, true)] {
            let mut s = Spring::at(0.0);
            s.set(1.0);
            let c = Curve::new(0.4, b);
            let mut peak: f32 = 0.0;
            while s.step(c, 1.0 / 165.0, 0.001) {
                peak = peak.max(s.x);
            }
            assert_eq!(peak > 1.005, over, "bounce {b}: peak {peak}");
        }
    }

    #[test]
    fn unevenness_of_gaps() {
        let p = 1.0 / 75.0;
        assert!(off_beat(p, p) < 1e-6 && off_beat(3.0 * p, p) < 1e-6);
        assert!((off_beat(p + 0.002, p) - 0.002).abs() < 1e-6 && (off_beat(2.0 * p - 0.001, p) - 0.001).abs() < 1e-5);
        assert!((off_beat(0.001, p) - (p - 0.001)).abs() < 1e-6, "woken twice in one refresh");
    }

    #[test]
    fn retarget_keeps_velocity() {
        let mut s = Spring::at(0.0);
        s.set(1.0);
        let c = Curve::new(0.3, 0.0);
        for _ in 0..10 {
            s.step(c, 1.0 / 120.0, 0.001);
        }
        let v = s.v;
        s.set(0.0);
        assert_eq!(s.v, v);
        assert!(v > 0.0);
    }
}
