//! Pacing on one display's own vblank (ADR-016, ADR-040).
//!
//! With monitors at different refresh rates the compositor clock follows the fastest one
//! (measured: 165 Hz laptop + 75 Hz primary monitor = a 165 Hz clock). What moves on a slower one
//! got 2.2 frames per refresh from it (uneven steps, twice the work). Then frames wait for that
//! display's own vblank (a DXGI output: no device, no GPU work) on a helper thread, so the UI
//! thread can time out (a display that is off may never signal). Which display that is, `follow`
//! is told with every frame (`displays`). The helper exits 2 s after the frames stop and holds
//! nothing at rest or in game mode.
//!
//! The UI thread only ever waits for a helper that has delivered a vblank (`Pacer`). While one
//! starts, or after a vblank that didn't come, frames go on with the compositor clock and come
//! back to the vblank as soon as it ticks again. One that keeps failing is left alone for a
//! while (2 s, doubling up to 64 s) and tried again by a later frame: no timer, nothing at rest.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dxgi::IDXGIOutput;
use windows::Win32::System::Threading::*;

/// A helper that starts gets this long for its first vblank.
const WARM_MAX: Duration = Duration::from_secs(1);
/// Vblanks missed, without a good stretch in between, before it is left alone.
const STRIKES: u32 = 3;
/// This many vblanks on time forgive the misses.
const GOOD: u32 = 240;
/// First pause after it was given up; doubles each time, `BACKOFF_MAX` times at most.
const BACKOFF: Duration = Duration::from_secs(2);
const BACKOFF_MAX: u32 = 5;
/// The helper goes this long after the last frame (ms).
const PARK_MS: u32 = 2000;

// ---------------------------------------------------------------- the decision

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    /// Waiting for the helper's first vblank since then (None: since the next frame).
    Warm(Option<Instant>),
    /// Frames follow the vblank.
    Primary,
    /// Given up until then.
    Off(Instant),
}

/// Which clock a frame waits on.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Plan {
    Vblank,
    Compositor,
}

/// Which clock the frames follow, from what the helper delivers (no system calls: tested).
struct Pacer {
    state: State,
    strikes: u32,
    good: u32,
    backoff: u32,
    /// The trouble was logged and hasn't passed yet (one line each way, not one per miss).
    down: bool,
}

impl Pacer {
    const fn new() -> Pacer {
        Pacer { state: State::Warm(None), strikes: 0, good: 0, backoff: 0, down: false }
    }

    /// Should the helper run for a frame now? (false: given up, not due again yet)
    fn wants(&self, now: Instant) -> bool {
        !matches!(self.state, State::Off(until) if now < until)
    }

    /// The clock for the next frame. `ticking` = the helper has delivered a vblank of this output.
    fn next(&mut self, now: Instant, ticking: bool) -> Plan {
        if let State::Off(until) = self.state {
            if now < until {
                return Plan::Compositor;
            }
            self.state = State::Warm(None);
        }
        if ticking {
            self.state = State::Primary;
            return Plan::Vblank;
        }
        match self.state {
            State::Warm(Some(t)) if now.saturating_duration_since(t) > WARM_MAX => self.lost(now),
            State::Warm(Some(_)) => {}
            _ => self.state = State::Warm(Some(now)),
        }
        Plan::Compositor
    }

    /// The vblank came. true = the trouble has passed (log it).
    fn ticked(&mut self) -> bool {
        self.good = (self.good + 1).min(GOOD);
        if self.good < GOOD {
            return false;
        }
        self.strikes = 0;
        self.backoff = 0;
        std::mem::take(&mut self.down)
    }

    /// The vblank didn't come in time: the compositor clock until the helper ticks again.
    fn missed(&mut self, now: Instant) {
        self.good = 0;
        self.strikes += 1;
        if self.strikes >= STRIKES {
            self.lost(now);
        } else {
            self.state = State::Warm(None);
        }
    }

    /// The vblank can't be had now: leave it alone for a while.
    fn lost(&mut self, now: Instant) {
        self.state = State::Off(now + BACKOFF * (1 << self.backoff));
        self.backoff = (self.backoff + 1).min(BACKOFF_MAX);
        // After the pause one more miss is enough (until a good stretch forgives it).
        self.strikes = STRIKES - 1;
        self.good = 0;
    }

    /// Given up just now and not logged yet.
    fn report(&mut self) -> bool {
        matches!(self.state, State::Off(_)) && !std::mem::replace(&mut self.down, true)
    }

    /// Frames stopped: the time at rest doesn't count against a starting helper.
    fn rest(&mut self) {
        if let State::Warm(t) = &mut self.state {
            *t = None;
        }
    }
}

/// Waits that return at once again and again (some drivers while the display is off): counted
/// over a stretch, so a helper that was scheduled late now and then is not taken for it.
struct Spin {
    n: u32,
    since: Option<Instant>,
}

impl Spin {
    const SPAN: u32 = 8;

    const fn new() -> Spin {
        Spin { n: 0, since: None }
    }

    /// A wait returned. true = the last `SPAN` came at more than twice the refresh rate.
    fn note(&mut self, now: Instant, hz: u32) -> bool {
        let Some(t0) = self.since else {
            self.since = Some(now);
            return false;
        };
        self.n += 1;
        if self.n < Self::SPAN {
            return false;
        }
        self.n = 0;
        self.since = Some(now);
        now.saturating_duration_since(t0).as_secs_f64() < Self::SPAN as f64 * 0.5 / hz.max(1) as f64
    }
}

// ---------------------------------------------------------------- shared with the helper

/// The display followed is slower than the compositor clock: its own vblank paces.
static ON: AtomicBool = AtomicBool::new(false);
/// Rate of the display followed, and of the fastest one (the compositor clock's).
static HZ: AtomicU32 = AtomicU32::new(60);
static TOP: AtomicU32 = AtomicU32::new(60);
/// The slower display the helper waits on (HMONITOR) and its rate. They stay while a faster one is
/// followed for a while: coming back to it needs no new helper.
static OUT: AtomicIsize = AtomicIsize::new(0);
static OUT_HZ: AtomicU32 = AtomicU32::new(60);
/// Counts display changes and changes of `OUT` (from 1). A helper serves one of them and leaves at
/// the next.
static GEN: AtomicU32 = AtomicU32::new(1);
/// The `GEN` of the running helper, 0 = none.
static HELPER: AtomicU32 = AtomicU32::new(0);
/// What the helper delivers: its `GEN` << 2 | one of `STARTING`, `TICKING`, `LOST`.
static DELIVERS: AtomicU32 = AtomicU32::new(0);
const STARTING: u32 = 0;
const TICKING: u32 = 1;
const LOST: u32 = 2;
/// The UI thread runs at HighQoS (never in game mode): the helper that wakes it does too.
static HIGH: AtomicBool = AtomicBool::new(false);
/// `run` was set by a frame and not reset since (saves a syscall per message at rest).
static RUN: AtomicBool = AtomicBool::new(false);
/// (tick: auto-reset, set on each vblank; run: manual-reset, set while frames run).
static EVENTS: OnceLock<(isize, isize)> = OnceLock::new();

thread_local! {
    /// The pacer of `OUT` (the UI thread's: the only one that paces frames), and those of the other
    /// slower displays: one that is off stays left alone.
    static PACER: RefCell<Pacer> = const { RefCell::new(Pacer::new()) };
    static OTHERS: RefCell<Vec<(isize, Pacer)>> = const { RefCell::new(Vec::new()) };
    static BOOSTED: Cell<bool> = const { Cell::new(false) };
}

fn events() -> Option<(HANDLE, HANDLE)> {
    let &(t, r) = EVENTS.get_or_init(|| unsafe {
        match (CreateEventW(None, false, false, PCWSTR::null()), CreateEventW(None, true, false, PCWSTR::null())) {
            (Ok(t), Ok(r)) => (t.0 as isize, r.0 as isize),
            _ => (0, 0),
        }
    });
    (t != 0).then_some((HANDLE(t as *mut _), HANDLE(r as *mut _)))
}

fn deliver(gen: u32, what: u32) {
    DELIVERS.store(gen << 2 | what, Ordering::Release);
}

fn delivers(gen: u32, what: u32) -> bool {
    DELIVERS.load(Ordering::Acquire) == gen << 2 | what
}

// ---------------------------------------------------------------- UI thread

/// After a display change: the displays and their rates are read again. Frames follow the primary
/// until something moves elsewhere (`follow`). A new output: the next frame starts a helper for it
/// (one still waiting on an output that went away holds nobody up and leaves when that wait returns).
pub fn displays_changed() {
    super::displays::reload();
    OTHERS.with(|o| o.borrow_mut().clear());
    PACER.with(|p| *p.borrow_mut() = Pacer::new());
    OUT.store(0, Ordering::Relaxed);
    new_gen();
    aim();
}

/// The frames that follow show motion in each of `areas` (screen px): they take the clock of the
/// fastest display among those. true = that is another one than before (`pace_hz` changed).
pub fn follow(areas: &[RECT]) -> bool {
    let changed = super::displays::pick(areas);
    if changed {
        aim();
    }
    changed
}

/// Refresh rate (Hz) of the display the frames follow.
pub fn pace_hz() -> u32 {
    HZ.load(Ordering::Relaxed)
}

fn new_gen() {
    let gen = (GEN.load(Ordering::Relaxed) + 1) & 0x3FFF_FFFF;
    GEN.store(gen.max(1), Ordering::Release);
}

/// Take the clock of the display followed now.
fn aim() {
    let Some((d, top)) = super::displays::current() else { return };
    let hz = d.hz.max(20);
    HZ.store(hz, Ordering::Relaxed);
    TOP.store(top.max(20), Ordering::Relaxed);
    let slow = top > hz + 2;
    ON.store(slow, Ordering::Relaxed);
    if slow && OUT.load(Ordering::Relaxed) != d.mon {
        // Another output: another helper. The pacer goes with its display.
        let was = OUT.swap(d.mon, Ordering::Relaxed);
        OUT_HZ.store(hz, Ordering::Relaxed);
        new_gen();
        OTHERS.with(|o| {
            let o = &mut *o.borrow_mut();
            let next = o.iter().position(|p| p.0 == d.mon).map_or(Pacer::new(), |k| o.swap_remove(k).1);
            let mut old = PACER.with(|p| std::mem::replace(&mut *p.borrow_mut(), next));
            old.rest();
            if was != 0 {
                o.push((was, old));
            }
        });
    }
    boost();
}

/// Frames follow a slower display's vblank (not the compositor clock).
pub fn vblank_pacing() -> bool {
    ON.load(Ordering::Relaxed) && PACER.with(|p| p.borrow().wants(Instant::now()))
}

/// With Dynamic Refresh Rate (165 Hz laptops) the desktop idles at 60 Hz and the animation frames
/// would follow it (measured: 61 fps): the compositor clock is boosted while frames run on it. Not
/// for motion on a slower display beside it, which gains nothing.
fn boost() {
    let want = HIGH.load(Ordering::Relaxed) && !ON.load(Ordering::Relaxed);
    if BOOSTED.with(|b| b.replace(want)) != want {
        super::boost_clock(want);
    }
}

/// The compositor clock's next tick.
fn wait_top(timeout_ms: u32) -> bool {
    let ok = super::wait_vsync(timeout_ms);
    super::steady::waited(if ok { TOP.load(Ordering::Relaxed) } else { 0 });
    ok
}

/// Wait for the next frame of the display followed. false = nothing ticked in `timeout_ms`:
/// the caller paces with its timer.
pub fn wait_frame(timeout_ms: u32) -> bool {
    if !ON.load(Ordering::Relaxed) {
        rest();
        return wait_top(timeout_ms);
    }
    let Some((tick, run)) = events() else { return wait_top(timeout_ms) };
    let gen = GEN.load(Ordering::Relaxed);
    let plan = PACER.with(|p| {
        let p = &mut *p.borrow_mut();
        let now = Instant::now();
        if delivers(gen, LOST) {
            deliver(gen, STARTING);
            p.lost(now);
        }
        if p.wants(now) && !start(gen, run) {
            p.lost(now);
        }
        let plan = p.next(now, delivers(gen, TICKING));
        if p.report() {
            crate::util::log("frame pacing: no vblank from the display in use, taking the compositor clock for now");
        }
        if !p.wants(now) {
            park();
        }
        plan
    });
    if plan == Plan::Compositor {
        return wait_top(timeout_ms);
    }
    // The next vblank after this frame's work, not one that passed meanwhile.
    let came = unsafe {
        let _ = ResetEvent(tick);
        WaitForSingleObject(tick, timeout_ms) == WAIT_OBJECT_0
    };
    // (No vblank: the frame that goes at once steps by the real time.)
    super::steady::waited(if came && !delivers(gen, LOST) { OUT_HZ.load(Ordering::Relaxed) } else { 0 });
    if delivers(gen, LOST) {
        // It woke us to say so: the next frame takes the other clock.
        return true;
    }
    PACER.with(|p| {
        let p = &mut *p.borrow_mut();
        if !came {
            // (Late already: the next frame goes at once, on the compositor clock until the
            // helper delivers again.)
            deliver(gen, STARTING);
            p.missed(Instant::now());
        } else if p.ticked() {
            crate::util::log("frame pacing: back on the vblank of the display in use");
        }
    });
    true
}

/// A frame needs the helper: let it run, and start one for this output if there is none.
fn start(gen: u32, run: HANDLE) -> bool {
    unsafe {
        let _ = SetEvent(run);
    }
    RUN.store(true, Ordering::Relaxed);
    if HELPER.swap(gen, Ordering::AcqRel) == gen {
        return true;
    }
    deliver(gen, STARTING);
    let (mon, hz) = (OUT.load(Ordering::Relaxed), OUT_HZ.load(Ordering::Relaxed));
    let ok = std::thread::Builder::new().name("aroot-vblank".into()).spawn(move || helper(gen, mon, hz)).is_ok();
    if !ok {
        HELPER.store(0, Ordering::Release);
    }
    ok
}

/// The helper parks (and exits soon after).
fn park() {
    if let Some(&(_, r)) = EVENTS.get().filter(|e| e.1 != 0 && RUN.swap(false, Ordering::Relaxed)) {
        unsafe {
            let _ = ResetEvent(HANDLE(r as *mut _));
        }
    }
}

/// Frames stopped. Also when HighQoS was never on: game-mode frames wake the helper too.
pub(super) fn rest() {
    if RUN.load(Ordering::Relaxed) {
        park();
        PACER.with(|p| p.borrow_mut().rest());
    }
}

/// The UI thread went to HighQoS or back.
pub(super) fn set_high(on: bool) {
    HIGH.store(on, Ordering::Relaxed);
    boost();
}

// ---------------------------------------------------------------- helper thread

/// The DXGI output that shows monitor `mon`.
fn output_for(mon: isize) -> Option<IDXGIOutput> {
    use windows::Win32::Graphics::Dxgi::*;
    unsafe {
        let f = CreateDXGIFactory1::<IDXGIFactory1>().ok()?;
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            let mut j = 0;
            while let Ok(o) = a.EnumOutputs(j) {
                if o.GetDesc().is_ok_and(|d| d.AttachedToDesktop.as_bool() && d.Monitor.0 as isize == mon) {
                    return Some(o);
                }
                j += 1;
            }
            i += 1;
        }
        None
    }
}

/// Follow the UI thread's QoS. Left at the process' EcoQoS (and behind every busy thread of the
/// same priority) the helper woke up tens of ms late on a loaded PC, which read as a missing
/// vblank. It runs for some microseconds per refresh.
fn follow_qos(now: &mut bool) {
    let high = HIGH.load(Ordering::Relaxed);
    if high != std::mem::replace(now, high) {
        super::thread_high_qos(high);
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), if high { THREAD_PRIORITY_HIGHEST } else { THREAD_PRIORITY_NORMAL });
        }
    }
}

fn helper(gen: u32, mon: isize, hz: u32) {
    let Some((tick, run)) = events() else { return };
    let current = || GEN.load(Ordering::Acquire) == gen;
    let mut high = false;
    let mut out: Option<IDXGIOutput> = None;
    let mut retried = false;
    let mut spin = Spin::new();
    while current() {
        follow_qos(&mut high);
        if unsafe { WaitForSingleObject(run, PARK_MS) } != WAIT_OBJECT_0 {
            // Frames stopped: leave (the output goes with the thread).
            if !current() {
                return;
            }
            deliver(gen, STARTING);
            if HELPER.compare_exchange(gen, 0, Ordering::AcqRel, Ordering::Acquire).is_err() {
                return;
            }
            // Frames started again right then and saw this thread still running: stay.
            if unsafe { WaitForSingleObject(run, 0) } == WAIT_OBJECT_0 && HELPER.compare_exchange(0, gen, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                continue;
            }
            return;
        }
        if out.is_none() {
            out = output_for(mon);
        }
        let ok = out.as_ref().is_some_and(|o| unsafe { o.WaitForVBlank() }.is_ok()) && !spin.note(Instant::now(), hz);
        if !current() {
            return;
        }
        if ok {
            deliver(gen, TICKING);
        } else if !std::mem::replace(&mut retried, true) {
            // A mode change makes an output stale without it being gone: once with a new one.
            out = None;
            spin = Spin::new();
            continue;
        } else {
            deliver(gen, LOST);
            let _ = HELPER.compare_exchange(gen, 0, Ordering::AcqRel, Ordering::Acquire);
        }
        // (Lost: wakes the UI thread at once instead of after its timeout.)
        unsafe {
            let _ = SetEvent(tick);
        }
        if !ok {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    /// A pacer on the vblank, and its clock.
    fn running() -> (Pacer, Instant) {
        let (mut p, t) = (Pacer::new(), Instant::now());
        assert_eq!(p.next(t, true), Plan::Vblank);
        (p, t)
    }

    #[test]
    fn a_starting_helper_is_not_waited_for() {
        let (mut p, t) = (Pacer::new(), Instant::now());
        assert_eq!(p.next(t, false), Plan::Compositor);
        assert_eq!(p.next(t + 300 * MS, false), Plan::Compositor);
        assert!(!p.report());
        assert_eq!(p.next(t + 310 * MS, true), Plan::Vblank);
        assert_eq!(p.strikes, 0);
    }

    #[test]
    fn one_miss_comes_back_with_the_next_vblank() {
        let (mut p, t) = running();
        p.missed(t);
        assert!(p.wants(t) && !p.report(), "one late vblank is no reason to give up");
        assert_eq!(p.next(t, false), Plan::Compositor);
        assert_eq!(p.next(t + 14 * MS, true), Plan::Vblank);
        // A good stretch forgives it: never adds up over a day.
        for _ in 0..GOOD {
            assert!(!p.ticked());
        }
        assert_eq!(p.strikes, 0);
    }

    #[test]
    fn misses_in_a_row_pause_it_and_it_recovers() {
        let (mut p, t) = running();
        for _ in 0..STRIKES {
            p.missed(t);
            p.next(t, true);
        }
        assert!(p.report() && !p.report(), "logged once");
        assert!(!p.wants(t + BACKOFF - MS));
        // Ticking or not, it is left alone until then.
        assert_eq!(p.next(t + BACKOFF - MS, true), Plan::Compositor);
        let t = t + BACKOFF;
        assert!(p.wants(t));
        assert_eq!(p.next(t, false), Plan::Compositor);
        assert_eq!(p.next(t + 20 * MS, true), Plan::Vblank);
        assert_eq!((0..GOOD).filter(|_| p.ticked()).count(), 1, "recovery logged once");
        assert_eq!(p.backoff, 0);
    }

    #[test]
    fn a_display_that_stays_off_is_tried_less_and_less() {
        let (mut p, mut t) = (Pacer::new(), Instant::now());
        let mut pauses = Vec::new();
        for _ in 0..8 {
            p.next(t, false);
            t += WARM_MAX + MS;
            assert_eq!(p.next(t, false), Plan::Compositor);
            let State::Off(until) = p.state else { panic!("not given up: {:?}", p.state) };
            pauses.push((until - t).as_secs());
            t = until;
        }
        assert_eq!(pauses, [2, 4, 8, 16, 32, 64, 64, 64]);
    }

    #[test]
    fn rest_does_not_count_against_a_starting_helper() {
        let (mut p, t) = (Pacer::new(), Instant::now());
        p.next(t, false);
        p.rest();
        p.next(t + 60_000 * MS, false);
        assert_eq!(p.state, State::Warm(Some(t + 60_000 * MS)));
    }

    #[test]
    fn spinning_is_told_from_late_wakeups() {
        let t = Instant::now();
        let run = |at: &dyn Fn(u32) -> Duration| {
            let mut s = Spin::new();
            (0..40).any(|i| s.note(t + at(i), 75))
        };
        assert!(run(&|i| Duration::from_micros(50) * i), "returns at once");
        assert!(!run(&|i| Duration::from_secs_f64(i as f64 / 75.0)));
        // Woken late: several waits find their vblank close by, the rate stays the display's.
        assert!(!run(&|i| Duration::from_secs_f64(i as f64 / 75.0) + MS * if i % 5 == 0 { 12 } else { 0 }));
    }

    /// The real displays of this PC, one after the other as if something moved there: frames come at
    /// that display's rate and step by its refreshes. (Only waits: no window, nothing drawn.)
    #[test]
    #[ignore = "waits on the displays of this PC (they have to be on)"]
    fn paces_on_every_display() {
        use super::super::{displays, displays_under, steady};
        displays_changed();
        let everything = RECT { left: -100_000, top: -100_000, right: 100_000, bottom: 100_000 };
        let all = displays_under(&everything);
        assert!(!all.is_empty() && wait_frame(100), "no display is on");
        // Twice round: coming back to a display takes its clock again.
        for r in all.iter().chain(all.iter()) {
            follow(&[*r]);
            let (d, top) = displays::current().unwrap();
            assert_eq!(d.rect, *r);
            // (A new helper: some frames on the compositor clock.)
            for _ in 0..80 {
                assert!(wait_frame(100));
            }
            let (t0, n) = (Instant::now(), 300);
            let (mut last, mut step) = (None::<Instant>, Vec::new());
            for _ in 0..n {
                assert!(wait_frame(100));
                steady::frame_begin();
                let at = super::super::now();
                steady::frame_end();
                if let Some(l) = last.replace(at) {
                    step.push((at - l).as_secs_f64() * d.hz as f64);
                }
            }
            let fps = n as f64 / t0.elapsed().as_secs_f64();
            step.sort_by(f64::total_cmp);
            let (lo, hi) = (step[step.len() / 20], step[step.len() * 19 / 20]);
            println!("{} Hz (fastest {top}, own vblank {}): {fps:.2} frames/s, 90 % of the steps {lo:.3}..{hi:.3} refreshes", d.hz, vblank_pacing());
            assert!((fps - d.hz as f64).abs() < d.hz as f64 * 0.05, "{fps} frames/s on a {} Hz display", d.hz);
        }
        rest();
    }
}
