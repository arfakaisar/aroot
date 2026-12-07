//! Motion: frame pacing on the compositor clock, the UI thread's QoS while something moves,
//! Apple-style springs, and a frame profiler (`AROOT_PROF=1`).
//!
//! Pacing: every animation frame waits for the compositor clock (the display's vsync), so each
//! frame lands on its own refresh and motion steps are even. A timer at 120 fps on a 165 Hz
//! panel showed some frames for one refresh and some for two (visible judder).
//!
//! QoS: the process runs under EcoQoS at rest (E-cores, low clock). While frames run, the UI
//! thread opts out (HighQoS) so a frame fits in one refresh; at rest it follows the process
//! again. Nothing runs at rest, so idle costs stay 0.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::*;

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

// ---------------------------------------------------------------- primary display vblank

// With monitors at different refresh rates the compositor clock follows the fastest one
// (measured: 165 Hz laptop + 75 Hz primary monitor = a 165 Hz clock). The dock and the menu
// bar live on the primary: there the clock gave 2.2 frames per refresh (uneven steps, twice
// the work). Then frames wait for the primary display's own vblank (a DXGI output: no device,
// no GPU work) on a helper thread, so the UI thread can time out (a display that is off may
// never signal) and pumps messages meanwhile. The helper exits 2 s after the frames stop and
// holds nothing at rest or in game mode.

static VB_ON: AtomicBool = AtomicBool::new(false);
static VB_FAIL: AtomicBool = AtomicBool::new(false);
static VB_GEN: AtomicU32 = AtomicU32::new(0);
static VB_HZ: AtomicU32 = AtomicU32::new(60);
static VB_THREAD: AtomicBool = AtomicBool::new(false);
/// (tick: auto-reset, set on each vblank; run: manual-reset, set while frames run).
static VB_EVENTS: OnceLock<(isize, isize)> = OnceLock::new();

fn vb_events() -> Option<(HANDLE, HANDLE)> {
    let &(t, r) = VB_EVENTS.get_or_init(|| unsafe {
        match (CreateEventW(None, false, false, PCWSTR::null()), CreateEventW(None, true, false, PCWSTR::null())) {
            (Ok(t), Ok(r)) => (t.0 as isize, r.0 as isize),
            _ => (0, 0),
        }
    });
    (t != 0).then_some((HANDLE(t as *mut _), HANDLE(r as *mut _)))
}

/// After a display change: pace on the primary's vblank when another monitor is faster
/// (`primary_hz` < `fastest_hz`), else on the compositor clock.
pub fn set_display_rates(primary_hz: u32, fastest_hz: u32) {
    VB_HZ.store(primary_hz.max(20), Ordering::Relaxed);
    VB_ON.store(fastest_hz > primary_hz + 2, Ordering::Relaxed);
    VB_FAIL.store(false, Ordering::Relaxed);
    VB_GEN.fetch_add(1, Ordering::Relaxed);
}

/// Frames follow the primary display's vblank (not the compositor clock).
pub fn vblank_pacing() -> bool {
    VB_ON.load(Ordering::Relaxed) && !VB_FAIL.load(Ordering::Relaxed)
}

/// Wait for the next frame of the primary display. false = nothing ticked in `timeout_ms`:
/// the caller paces with its timer.
pub fn wait_frame(timeout_ms: u32) -> bool {
    if vblank_pacing() {
        if let Some((tick, run)) = vb_events() {
            unsafe {
                // The next vblank after this frame's work, not one that passed meanwhile.
                let _ = ResetEvent(tick);
                let _ = SetEvent(run);
            }
            if !VB_THREAD.swap(true, Ordering::AcqRel) && std::thread::Builder::new().name("aroot-vblank".into()).spawn(vb_worker).is_err() {
                VB_THREAD.store(false, Ordering::Release);
            }
            if unsafe { WaitForSingleObject(tick, timeout_ms) } == WAIT_OBJECT_0 {
                return true;
            }
            // No vblank (display off, output gone): the compositor clock until the next display change.
            crate::util::log("frame pacing: no vblank from the primary display, using the compositor clock");
            VB_FAIL.store(true, Ordering::Relaxed);
        }
    }
    wait_vsync(timeout_ms)
}

/// The DXGI output that shows the primary monitor.
fn primary_output() -> Option<windows::Win32::Graphics::Dxgi::IDXGIOutput> {
    use windows::Win32::Graphics::Dxgi::*;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let f = CreateDXGIFactory1::<IDXGIFactory1>().ok()?;
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            let mut j = 0;
            while let Ok(o) = a.EnumOutputs(j) {
                if o.GetDesc().is_ok_and(|d| d.AttachedToDesktop.as_bool() && d.Monitor == mon) {
                    return Some(o);
                }
                j += 1;
            }
            i += 1;
        }
        None
    }
}

fn vb_worker() {
    let Some((tick, run)) = vb_events() else {
        VB_THREAD.store(false, Ordering::Release);
        return;
    };
    let mut out: Option<(u32, windows::Win32::Graphics::Dxgi::IDXGIOutput)> = None;
    let mut fast = 0;
    loop {
        unsafe {
            // Frames stopped: exit after 2 s (the output goes with the thread).
            if WaitForSingleObject(run, 2000) != WAIT_OBJECT_0 {
                VB_THREAD.store(false, Ordering::Release);
                // Frames started again right then and saw this thread still running: stay.
                if WaitForSingleObject(run, 0) == WAIT_OBJECT_0 && !VB_THREAD.swap(true, Ordering::AcqRel) {
                    continue;
                }
                return;
            }
            let gen = VB_GEN.load(Ordering::Relaxed);
            if out.as_ref().map(|o| o.0) != Some(gen) {
                out = primary_output().map(|o| (gen, o));
            }
            let t = Instant::now();
            let ok = out.as_ref().is_some_and(|o| o.1.WaitForVBlank().is_ok());
            // A wait that returns at once again and again (some drivers while the display is
            // off) would spin: give up like a failed one.
            let half = Duration::from_secs_f64(0.4 / VB_HZ.load(Ordering::Relaxed) as f64);
            fast = if t.elapsed() < half { fast + 1 } else { 0 };
            if !ok || fast > 3 {
                VB_FAIL.store(true, Ordering::Relaxed);
                out = None;
                fast = 0;
                let _ = ResetEvent(run);
                continue;
            }
            let _ = SetEvent(tick);
        }
    }
}

/// HighQoS for this (UI) thread while frames run; `false` hands it back to the process
/// setting (EcoQoS when `eco_mode` is on).
///
/// Also boosts the compositor clock meanwhile: with Dynamic Refresh Rate (165 Hz laptops) the
/// desktop idles at 60 Hz and the animation frames would follow it (measured: 61 fps).
pub fn high_qos(on: bool) {
    if HIGH.with(|h| h.replace(on)) == on {
        return;
    }
    if !on {
        // Frames stopped: the vblank helper parks (and exits soon after).
        if let Some(&(_, r)) = VB_EVENTS.get().filter(|e| e.1 != 0) {
            unsafe {
                let _ = ResetEvent(HANDLE(r as *mut _));
            }
        }
    }
    if let Some(f) = boost_fn() {
        unsafe {
            let _ = f(BOOL::from(on));
        }
    }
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
/// teleport anything).
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    last: Option<Instant>,
}

impl Clock {
    pub const fn new() -> Clock {
        Clock { last: None }
    }

    pub fn dt(&mut self) -> f32 {
        let now = Instant::now();
        let dt = self.last.map(|l| (now - l).as_secs_f32()).unwrap_or(1.0 / 120.0);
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
        let mut s = p.get().unwrap_or(Prof { since: now, last: None, frames: 0, work: Duration::ZERO, work_max: Duration::ZERO, gap_max: Duration::ZERO, late: 0 });
        if let Some(l) = s.last {
            let gap = start - l;
            s.gap_max = s.gap_max.max(gap);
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
                "prof: {:.0} fps, work avg {:.2} ms max {:.2} ms, gap max {:.1} ms, late {} (period {:.2} ms)",
                s.frames as f32 / secs,
                s.work.as_secs_f32() * 1000.0 / s.frames.max(1) as f32,
                s.work_max.as_secs_f32() * 1000.0,
                s.gap_max.as_secs_f32() * 1000.0,
                s.late,
                period.as_secs_f32() * 1000.0
            ));
            s = Prof { since: now, last: s.last, frames: 0, work: Duration::ZERO, work_max: Duration::ZERO, gap_max: Duration::ZERO, late: 0 };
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
                    "prof run: {} frames in {:.0} ms ({:.0} fps), work avg {:.2} ms max {:.2} ms, gap max {:.1} ms, late {} | per frame: {}",
                    s.frames,
                    secs * 1000.0,
                    (s.frames - 1) as f32 / secs,
                    s.work.as_secs_f32() * 1000.0 / s.frames as f32,
                    s.work_max.as_secs_f32() * 1000.0,
                    s.gap_max.as_secs_f32() * 1000.0,
                    s.late,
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
