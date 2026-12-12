//! The genie curve and the CPU warp: animation geometry, the GPU mesh, and the per-row software
//! renderer (canvas + helper threads) used without a GPU.

use std::rc::Rc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::capture::Snapshot;
use super::pixels::{fade, half, mix, sample, Level, Tex};
use crate::ui::motion::{ease_in_out, smoothstep};

const MINIMIZE_SECS: f32 = 0.48;
const RESTORE_SECS: f32 = 0.42;

/// Samples of the vertical mapping (interpolated per screen row).
const ROWS: usize = 256;
/// The top row starts moving this much later than the bottom row (the "pour").
const DELAY: f32 = 0.36;
/// Part of the animation in which the funnel bends in.
const BEND: f32 = 0.42;

fn ease_sine(t: f32) -> f32 {
    0.5 - 0.5 * (std::f32::consts::PI * t.clamp(0.0, 1.0)).cos()
}

pub(super) fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub(super) fn to_f(r: RECT) -> [f32; 4] {
    [r.left as f32, r.top as f32, r.right as f32, r.bottom as f32]
}

/// One screen row of the warped window (canvas coordinates).
#[derive(Clone, Copy)]
struct Row {
    /// Source row, 0 = top edge, 1 = bottom edge.
    v: f32,
    /// Source pixels per screen pixel, vertically.
    sy: f32,
    l: f32,
    r: f32,
    /// Vertical edge coverage x global opacity.
    cov: f32,
}

fn fill_row(line: &mut [u32], ux0: usize, ux1: usize, row: Option<Row>, tex: &[Tex]) {
    line[ux0..ux1].fill(0);
    let Some(row) = row else { return };
    let width = row.r - row.l;
    if width < 0.05 || row.cov <= 0.0 {
        return;
    }
    // Trilinear: pick the two mip levels around the squeeze factor.
    let squeeze = (tex[0].w as f32 / width).max(row.sy).max(1.0);
    let lf = squeeze.log2().min((tex.len() - 1) as f32);
    let lev = lf as usize;
    let t = lf - lev as f32;
    let second = t > 0.02 && lev + 1 < tex.len();
    let ta = tex[lev];
    let tb = if second { tex[lev + 1] } else { ta };
    let (a0, a1, afy) = ta.rows(row.v * ta.h as f32 - 0.5);
    let (b0, b1, bfy) = tb.rows(row.v * tb.h as f32 - 0.5);
    let ft = (t * 256.0) as u32;
    let (dua, dub) = (ta.w as f32 / width, tb.w as f32 / width);
    let xs = (row.l.floor().max(0.0) as usize).min(line.len());
    let xe = (row.r.ceil().max(0.0) as usize).min(line.len());
    if xe <= xs {
        return;
    }
    let inner = (row.cov * 256.0 + 0.5) as u32;
    let off = xs as f32 + 0.5 - row.l;
    let (mut ua, mut ub) = (off * dua - 0.5, off * dub - 0.5);
    let last = xe - 1;
    for (x, d) in (xs..xe).zip(line[xs..xe].iter_mut()) {
        let mut p = sample(a0, a1, afy, ua, ta.w);
        if second {
            p = mix(p, sample(b0, b1, bfy, ub, tb.w), ft);
        }
        ua += dua;
        ub += dub;
        // Only the two edge pixels are partly covered.
        let c = if x == xs || x == last {
            let xf = x as f32;
            let cx = ((xf + 1.0).min(row.r) - xf.max(row.l)).clamp(0.0, 1.0);
            (cx * row.cov * 256.0 + 0.5) as u32
        } else {
            inner
        };
        *d = if c >= 256 { p } else { fade(p, c) };
    }
}

/// The overlay's pixels: a DIB pushed with UpdateLayeredWindowIndirect (dirty area only).
pub(super) struct Canvas {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    /// Area drawn last frame (cleared this frame).
    last: Option<RECT>,
    pub(super) fresh: bool,
    /// The warp's helper threads, made on its first frame and kept for this animation.
    workers: Option<Workers>,
}

impl Canvas {
    pub(super) fn new(r: RECT) -> Option<Canvas> {
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w < 1 || h < 1 {
            return None;
        }
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            if bits.is_null() {
                let _ = DeleteObject(bmp.into());
                let _ = DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp.into());
            Some(Canvas { dc, bmp, old, bits: bits as *mut u32, x: r.left, y: r.top, w, h, last: None, fresh: true, workers: None })
        }
    }

    pub(super) fn present(&mut self, hwnd: HWND, dirty: RECT) {
        unsafe {
            let pt = POINT { x: self.x, y: self.y };
            let sz = SIZE { cx: self.w, cy: self.h };
            let zero = POINT::default();
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            let info = UPDATELAYEREDWINDOWINFO {
                cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                hdcDst: HDC::default(),
                pptDst: &pt,
                psize: &sz,
                hdcSrc: self.dc,
                pptSrc: &zero,
                crKey: COLORREF(0),
                pblend: &blend,
                dwFlags: ULW_ALPHA,
                // First frame: the whole surface (the window still has its old size).
                prcDirty: if self.fresh { std::ptr::null() } else { &dirty },
            };
            let _ = UpdateLayeredWindowIndirect(hwnd, &info);
        }
        self.fresh = false;
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Helper threads for the CPU warp, kept for one animation (they live in its canvas): a fresh set
/// of scoped threads every frame meant up to 7 thread creations per frame at 165 frames/s. Jobs
/// are handed out by index; `run` returns only when all of them are done.
struct Workers {
    shared: std::sync::Arc<WorkShared>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

struct WorkShared {
    state: std::sync::Mutex<WorkState>,
    go: std::sync::Condvar,
    done: std::sync::Condvar,
}

#[derive(Default)]
struct WorkState {
    /// The running job (lifetime erased: `run` waits until no worker uses it any more).
    job: Option<JobPtr>,
    /// Indices of this round: next to hand out, how many, how many not finished.
    next: usize,
    jobs: usize,
    left: usize,
    quit: bool,
}

#[derive(Clone, Copy)]
struct JobPtr(*const (dyn Fn(usize) + Sync));
// SAFETY: points at a Sync closure that outlives every call (see `Workers::run`).
unsafe impl Send for JobPtr {}

impl Workers {
    fn new(n: usize) -> Workers {
        let shared = std::sync::Arc::new(WorkShared { state: Default::default(), go: Default::default(), done: Default::default() });
        // `Builder::spawn`, not `thread::spawn` (which panics when no thread can be made, and a
        // panic ends the shell): with fewer helpers, or none, the caller runs more of the jobs.
        let threads = (0..n)
            .filter_map(|_| {
                let sh = shared.clone();
                let worker = move || loop {
                    let (job, i) = {
                        let mut st = sh.state.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if st.quit {
                                return;
                            }
                            if let Some(job) = st.job.filter(|_| st.next < st.jobs) {
                                st.next += 1;
                                break (job, st.next - 1);
                            }
                            st = sh.go.wait(st).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    // Counted as finished even if it panics (`run` must not wait forever).
                    let _done = Finished(&sh);
                    // SAFETY: `run` keeps the closure alive until `left` reaches 0.
                    unsafe { (*job.0)(i) };
                };
                std::thread::Builder::new().name("aroot-genie-warp".into()).spawn(worker).ok()
            })
            .collect();
        Workers { shared, threads }
    }

    /// Run `f(0..n)` on the workers and the calling thread; returns when all are done.
    fn run(&self, n: usize, f: &(dyn Fn(usize) + Sync)) {
        let sh = &*self.shared;
        // SAFETY: only the lifetime is erased; `_round` below waits until no worker uses the
        // pointer any more and drops it before `f` can end, also when a job panics.
        let job = JobPtr(unsafe { std::mem::transmute::<&(dyn Fn(usize) + Sync), &'static (dyn Fn(usize) + Sync)>(f) } as *const _);
        {
            let mut st = sh.state.lock().unwrap_or_else(|e| e.into_inner());
            *st = WorkState { job: Some(job), next: 0, jobs: n, left: n, quit: false };
        }
        let _round = Round(sh);
        sh.go.notify_all();
        // The calling thread takes jobs too.
        loop {
            let i = {
                let mut st = sh.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.next >= st.jobs {
                    break;
                }
                st.next += 1;
                st.next - 1
            };
            let _done = Finished(sh);
            f(i);
        }
    }
}

/// Marks one job finished when dropped (normal end or unwind).
struct Finished<'a>(&'a WorkShared);

impl Drop for Finished<'_> {
    fn drop(&mut self) {
        let mut st = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        st.left -= 1;
        if st.left == 0 {
            self.0.done.notify_all();
        }
    }
}

/// End of a `run` round (normal end or unwind): jobs not handed out yet are dropped, then it
/// waits for the ones in flight and clears the job pointer, so no worker can call into a stack
/// frame that is gone.
struct Round<'a>(&'a WorkShared);

impl Drop for Round<'_> {
    fn drop(&mut self) {
        let sh = self.0;
        let mut st = sh.state.lock().unwrap_or_else(|e| e.into_inner());
        let unstarted = st.jobs - st.next;
        st.next = st.jobs;
        st.left -= unstarted;
        while st.left > 0 {
            st = sh.done.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        st.job = None;
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).quit = true;
        self.shared.go.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

pub(super) enum Kind {
    /// Mesh warp of a captured snapshot (+ its mip levels).
    Warp { snap: Rc<Snapshot>, mips: Vec<Level> },
    /// Fallback without a snapshot: one DWM thumbnail zooming between window and icon.
    Zoom { sw: f32, sh: f32 },
}

pub(super) struct Anim {
    pub(super) src: HWND,
    pub(super) kind: Kind,
    pub(super) win: [f32; 4],
    pub(super) icon: [f32; 4],
    pub(super) start: Instant,
    pub(super) minimize: bool,
    pub(super) landed: bool,
    pub(super) landed_at: Option<Instant>,
    /// Held at its first frame while the capture view still covers it (see Genie::step).
    pub(super) frozen: bool,
    /// The icon is above the window (window on a monitor below the dock's): the top edge leads.
    pub(super) up: bool,
}

impl Anim {
    fn duration(&self) -> f32 {
        if self.minimize {
            MINIMIZE_SECS
        } else {
            RESTORE_SECS
        }
    }

    /// (p, done): p 0 = the window, 1 = inside the icon.
    pub(super) fn progress(&self) -> (f32, bool) {
        let t = if self.frozen { 0.0 } else { (self.start.elapsed().as_secs_f32() / self.duration()).min(1.0) };
        (if self.minimize { t } else { 1.0 - t }, t >= 1.0)
    }

    /// Turn around where it is (macOS does this): a restore clicked during the minimize (or the
    /// other way round) continues from the current shape instead of jumping.
    pub(super) fn reverse(&mut self) {
        let (p, _) = self.progress();
        self.minimize = !self.minimize;
        self.frozen = false;
        self.landed = false;
        self.landed_at = None;
        let t = if self.minimize { p } else { 1.0 - p };
        self.start = Instant::now() - Duration::from_secs_f32(t.clamp(0.0, 1.0) * self.duration());
    }

    /// Screen y of the source row `v` (0 = top edge, 1 = bottom edge) at progress `p`.
    /// The edge nearest the icon leaves first (the bottom one, normally), the other follows.
    fn row_y(&self, v: f32, p: f32) -> f32 {
        let [_, t, _, b] = self.win;
        let [_, it, _, ib] = self.icon;
        let lag = if self.up { v } else { 1.0 - v };
        let s = ease_in_out((p - DELAY * lag) / (1.0 - DELAY));
        lerp(lerp(t, b, v), lerp(it, ib, v), s)
    }

    /// Horizontal span at screen y: an S-curve from the window's width at its far edge to the
    /// icon's width at the icon; `q` bends the funnel in.
    fn span(&self, y: f32, q: f32) -> (f32, f32) {
        let [l, t, r, b] = self.win;
        let [il, it, ir, ib] = self.icon;
        let f = if self.up { (b - y) / (b - ib).max(1.0) } else { (y - t) / (it - t).max(1.0) };
        let k = q * ease_sine(f);
        (lerp(l, il, k), lerp(r, ir, k))
    }

    pub(super) fn opacity(p: f32) -> f32 {
        1.0 - smoothstep(0.82, 1.0, p)
    }
}

/// Mip chain of a snapshot for the CPU warp (level 0 is the snapshot itself).
pub(super) fn build_mips(s: &Snapshot) -> Vec<Level> {
    let mut mips: Vec<Level> = Vec::new();
    loop {
        let (w, h, px) = match mips.last() {
            Some(m) => (m.w, m.h, &m.px[..]),
            None => (s.w, s.h, &s.px[..]),
        };
        if w.max(h) <= 24 || mips.len() >= 7 {
            return mips;
        }
        let next = half(w, h, px);
        mips.push(next);
    }
}

/// GPU mesh of one frame: for each source row sample, the screen row it reaches and that row's
/// span, as a triangle strip (canvas pixels, texture uv).
pub(super) fn warp_vertices(a: &Anim, p: f32, origin: (i32, i32)) -> Vec<crate::ui::genie_gpu::Vertex> {
    use crate::ui::genie_gpu::Vertex;
    let q = ease_in_out(p / BEND);
    let (ox, oy) = (origin.0 as f32, origin.1 as f32);
    let n = ROWS * 2;
    let mut out = Vec::with_capacity((n + 1) * 2);
    let mut last_y = f32::MIN;
    for k in 0..=n {
        let v = k as f32 / n as f32;
        let y = a.row_y(v, p).max(last_y);
        last_y = y;
        let (l, r) = a.span(y, q);
        out.push(Vertex { x: l - ox, y: y - oy, u: 0.0, v });
        out.push(Vertex { x: r - ox, y: y - oy, u: 1.0, v });
    }
    out
}

/// Draw one warp frame into the canvas; returns the dirty area (canvas coordinates).
pub(super) fn render_warp(a: &Anim, snap: &Snapshot, mips: &[Level], c: &mut Canvas, p: f32, threads: usize) -> Option<RECT> {
    let q = ease_in_out(p / BEND);
    let alpha = Anim::opacity(p);
    let (ox, oy) = (c.x as f32, c.y as f32);
    // Vertical mapping (canvas y per source sample), forced monotonic.
    let mut ys = [0f32; ROWS + 1];
    for (k, y) in ys.iter_mut().enumerate() {
        *y = a.row_y(k as f32 / ROWS as f32, p) - oy;
    }
    for k in 1..=ROWS {
        ys[k] = ys[k].max(ys[k - 1]);
    }
    let (ytop, ybot) = (ys[0], ys[ROWS]);
    let ry0 = (ytop.floor().max(0.0) as i32).min(c.h);
    let ry1 = (ybot.ceil().max(0.0) as i32).min(c.h);
    let mut rows: Vec<Option<Row>> = Vec::with_capacity((ry1 - ry0).max(0) as usize);
    let (mut bx0, mut bx1) = (i32::MAX, i32::MIN);
    let mut k = 0;
    for y in ry0..ry1 {
        let yc = y as f32 + 0.5;
        while k + 1 < ROWS && ys[k + 1] <= yc {
            k += 1;
        }
        let seg = ys[k + 1] - ys[k];
        let (frac, sy) = if seg > 1e-4 {
            (((yc - ys[k]) / seg).clamp(0.0, 1.0), snap.h as f32 / ROWS as f32 / seg)
        } else {
            (0.5, snap.h as f32)
        };
        let v = (k as f32 + frac) / ROWS as f32;
        let (l, r) = a.span(yc + oy, q);
        let (l, r) = (l - ox, r - ox);
        let cov = ((y as f32 + 1.0).min(ybot) - (y as f32).max(ytop)).clamp(0.0, 1.0) * alpha;
        if cov <= 0.0 || r - l < 0.05 {
            rows.push(None);
            continue;
        }
        bx0 = bx0.min(l.floor() as i32);
        bx1 = bx1.max(r.ceil() as i32);
        rows.push(Some(Row { v, sy, l, r, cov }));
    }
    let cur = (bx1 > bx0).then(|| RECT { left: bx0.clamp(0, c.w), top: ry0, right: bx1.clamp(0, c.w), bottom: ry1 });
    let dirty = match (cur, c.last) {
        (Some(a), Some(b)) => RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) },
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => return None,
    };
    c.last = cur;
    if dirty.right <= dirty.left || dirty.bottom <= dirty.top {
        return None;
    }

    let mut tex = Vec::with_capacity(mips.len() + 1);
    tex.push(Tex { w: snap.w, h: snap.h, px: &snap.px });
    tex.extend(mips.iter().map(|m| Tex { w: m.w, h: m.h, px: &m.px }));
    let stride = c.w as usize;
    // SAFETY: the DIB holds w*h pixels and lives as long as the canvas.
    let buf = unsafe { std::slice::from_raw_parts_mut(c.bits, stride * c.h as usize) };
    let (uy0, uy1) = (dirty.top as usize, dirty.bottom as usize);
    let (ux0, ux1) = (dirty.left as usize, dirty.right as usize);
    let band = &mut buf[uy0 * stride..uy1 * stride];
    let n = uy1 - uy0;
    let t = threads.min(n / 64 + 1).max(1);
    let per = n.div_ceil(t);
    let row_at = |y: usize| -> Option<Row> {
        let y = y as i32;
        if y >= ry0 && y < ry1 {
            rows[(y - ry0) as usize]
        } else {
            None
        }
    };
    let (tex, row_at) = (&tex[..], &row_at);
    let work = move |first: usize, chunk: &mut [u32]| {
        for (j, line) in chunk.chunks_mut(stride).enumerate() {
            fill_row(line, ux0, ux1, row_at(first + j), tex);
        }
    };
    // Same bands as before; each is filled by exactly one thread.
    let chunks: Vec<std::sync::Mutex<(usize, &mut [u32])>> = band.chunks_mut(per * stride).enumerate().map(|(i, ch)| std::sync::Mutex::new((uy0 + i * per, ch))).collect();
    let job = |k: usize| {
        let mut g = chunks[k].lock().unwrap_or_else(|e| e.into_inner());
        let (first, ch) = &mut *g;
        work(*first, ch);
    };
    if chunks.len() > 1 {
        let workers = c.workers.get_or_insert_with(|| Workers::new(threads.saturating_sub(1)));
        workers.run(chunks.len(), &job);
    } else if !chunks.is_empty() {
        job(0);
    }
    Some(dirty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn workers_survive_a_panicking_job() {
        let w = Workers::new(3);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            w.run(32, &|i| {
                if i == 5 {
                    panic!("job 5");
                }
            })
        }));
        // Panicked on the calling thread (unwound out of `run`) or on a worker (absorbed): either
        // way the round is over and the next one runs every job.
        let _ = r;
        let n = AtomicUsize::new(0);
        w.run(16, &|_| {
            n.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(n.load(Ordering::Relaxed), 16);
    }
}
