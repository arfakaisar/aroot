//! A landed restore stays over the real window until that window shows its content: small
//! block-averaged screen samples of its middle, compared with the snapshot and with each other.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::capture::Look;
use super::warp::Kind;
use super::Genie;

/// A landed restore waits for its window's content at most this long (after `LINGER_SECS`). Apps
/// that render on their own (WinUI, DirectComposition) show nothing or a bare backdrop for a few
/// frames after a restore; GDI apps are ready at once.
const SETTLE_MAX: f32 = 0.6;
/// Never shown earlier than this: right after a restore DWM still shows the window's frame from
/// before it was minimized (identical to the snapshot), and a WinUI app (Apple Music) draws itself
/// again only after that, with a blank frame in between: matching at once let that blink through.
const SETTLE_MIN: f32 = 0.2;
/// Content that stopped changing this long counts as shown, also when it differs from the snapshot
/// (a clock, a playing track)...
const SETTLE_STILL: f32 = 0.1;
/// ...unless it is one flat colour (a backdrop before its content): then only after this long.
const SETTLE_FLAT: f32 = 0.45;
/// Settle samples: block averages over (at most) this much of the window's middle.
const SAMPLE_GRID: (usize, usize) = (24, 16);
const SAMPLE_MAX: (i32, i32) = (480, 320);
/// At most one settle read per this long.
const SETTLE_READ: Duration = Duration::from_millis(33);

/// A landed restore waiting for its window's content to be on screen (see `Genie::settled`).
#[derive(Default)]
pub(super) struct Settle {
    /// The snapshot's samples, where it can be compared with the screen (opaque, same frame).
    want: Option<Vec<[u8; 3]>>,
    rect: RECT,
    last: Option<Vec<[u8; 3]>>,
    still_since: Option<Instant>,
    reads: u32,
    /// When the screen was last read (reads are spaced `SETTLE_READ` apart).
    read_at: Option<Instant>,
}

/// Middle of a window frame that the settle check samples.
fn sample_rect(f: RECT) -> RECT {
    let (w, h) = (f.right - f.left, f.bottom - f.top);
    let (sw, sh) = ((w * 3 / 4).min(SAMPLE_MAX.0), (h * 3 / 4).min(SAMPLE_MAX.1));
    let (x, y) = (f.left + (w - sw) / 2, f.top + (h - sh) / 2);
    RECT { left: x, top: y, right: x + sw, bottom: y + sh }
}

/// Block averages (RGB) of the region `(x0, y0, rw, rh)` of a `w`-wide BGRA image.
fn blocks(px: &[u32], w: usize, x0: usize, y0: usize, rw: usize, rh: usize) -> Vec<[u8; 3]> {
    let (gw, gh) = SAMPLE_GRID;
    let mut out = Vec::with_capacity(gw * gh);
    for by in 0..gh {
        let (ya, yb) = (y0 + by * rh / gh, y0 + ((by + 1) * rh / gh).max(by * rh / gh + 1));
        for bx in 0..gw {
            let (xa, xb) = (x0 + bx * rw / gw, x0 + ((bx + 1) * rw / gw).max(bx * rw / gw + 1));
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for y in (ya..yb).step_by(2) {
                for &p in px.get(y * w + xa..y * w + xb).unwrap_or(&[]).iter().step_by(2) {
                    r += (p >> 16) & 255;
                    g += (p >> 8) & 255;
                    b += p & 255;
                    n += 1;
                }
            }
            let n = n.max(1);
            out.push([(r / n) as u8, (g / n) as u8, (b / n) as u8]);
        }
    }
    out
}

/// Mean difference of two sample sets (0-255).
fn sample_diff(a: &[[u8; 3]], b: &[[u8; 3]]) -> f32 {
    let sum: u32 = a.iter().zip(b).map(|(x, y)| (0..3).map(|i| x[i].abs_diff(y[i]) as u32).sum::<u32>()).sum();
    sum as f32 / (a.len().max(1) * 3) as f32
}

/// One flat colour (no content drawn yet).
fn flat(a: &[[u8; 3]]) -> bool {
    let l = a.iter().map(|c| c[0] as u16 + c[1] as u16 + c[2] as u16);
    l.clone().max().unwrap_or(0) - l.min().unwrap_or(0) < 12
}

impl Genie {
    /// A landed restore: does the real window under the overlay show its content yet? Read from
    /// the screen (the overlay is excluded from capture, so the read sees the window itself): a
    /// small block-averaged sample of its middle that matches the snapshot, or stopped changing.
    pub(super) fn settled(&mut self, since: f32) -> bool {
        let Some(src) = self.anim.as_ref().map(|a| a.src) else { return true };
        let why = if since >= SETTLE_MAX {
            Some("timeout")
        } else if unsafe { IsIconic(src).as_bool() || !IsWindowVisible(src).as_bool() } || crate::system::sysinfo::is_cloaked(src) {
            None
        } else {
            let host = if self.on_gpu { self.gpu_hwnd } else { self.hwnd };
            let mut aff = 0u32;
            let excluded = unsafe { GetWindowDisplayAffinity(host, &mut aff).is_ok() } && aff == WDA_EXCLUDEFROMCAPTURE.0;
            if excluded {
                self.sample_settled(src, since)
            } else {
                // A read would see the overlay itself: a fixed hold instead.
                (since >= 0.15).then_some("fixed")
            }
        };
        let Some(why) = why else { return false };
        if crate::util::debug() {
            crate::util::log(&format!("genie: {:?} restore shown after {:.0} ms ({why}, {} reads)", src.0, since * 1000.0, self.settle.reads));
        }
        self.settle = Settle::default();
        true
    }

    fn sample_settled(&mut self, src: HWND, since: f32) -> Option<&'static str> {
        let mut f = RECT::default();
        unsafe {
            if DwmGetWindowAttribute(src, DWMWA_EXTENDED_FRAME_BOUNDS, &mut f as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32).is_err() {
                let _ = GetWindowRect(src, &mut f);
            }
        }
        let r = sample_rect(f);
        let (rw, rh) = ((r.right - r.left).max(0) as usize, (r.bottom - r.top).max(0) as usize);
        if rw < SAMPLE_GRID.0 * 2 || rh < SAMPLE_GRID.1 * 2 {
            return (since >= 0.15).then_some("small");
        }
        if self.settle.reads == 0 || self.settle.rect != r {
            // The snapshot, where it shows what the screen will: an opaque window at the same
            // frame (a see-through one shows what is behind it as well).
            let want = match self.anim.as_ref().map(|a| &a.kind) {
                Some(Kind::Warp { snap: s, .. }) if s.look == Look::Opaque && s.frame == f && s.w > 0 && s.h > 0 => {
                    let (fw, fh) = ((f.right - f.left).max(1) as usize, (f.bottom - f.top).max(1) as usize);
                    let sx = |x: i32| (x - f.left).max(0) as usize * s.w / fw;
                    let sy = |y: i32| (y - f.top).max(0) as usize * s.h / fh;
                    let (x0, y0) = (sx(r.left), sy(r.top));
                    let (w, h) = (sx(r.right).saturating_sub(x0).max(1), sy(r.bottom).saturating_sub(y0).max(1));
                    (s.px.len() >= s.w * s.h && x0 + w <= s.w && y0 + h <= s.h).then(|| blocks(&s.px, s.w, x0, y0, w, h))
                }
                _ => None,
            };
            self.settle = Settle { want, rect: r, ..Settle::default() };
        }
        // One read per ~2 frames at 60 Hz is plenty (a read is a screen BitBlt; at 165 Hz every
        // frame read it).
        let now = Instant::now();
        if self.settle.read_at.is_some_and(|t| now.duration_since(t) < SETTLE_READ) {
            return None;
        }
        self.settle.read_at = Some(now);
        let cur = crate::ui::gfx::read_screen(r.left, r.top, rw as i32, rh as i32, true, |px| blocks(px, rw, 0, 0, rw, rh))?;
        let st = &mut self.settle;
        st.reads += 1;
        if crate::util::debug() {
            let want = st.want.as_ref().map(|w| sample_diff(w, &cur));
            let last = st.last.as_ref().map(|l| sample_diff(l, &cur));
            crate::util::log(&format!("genie: settle read {}: vs snapshot {want:?}, vs last {last:?}, flat {}", st.reads, flat(&cur)));
        }
        // Shown = unchanged for SETTLE_STILL, after SETTLE_MIN; a flat colour only when it is the
        // snapshot too (an empty page), else not before SETTLE_FLAT (a backdrop before content).
        let mut out = None;
        if st.last.as_ref().is_some_and(|l| sample_diff(l, &cur) < 1.5) {
            let t = now.duration_since(*st.still_since.get_or_insert(now)).as_secs_f32();
            let matched = st.want.as_ref().is_some_and(|w| sample_diff(w, &cur) < 6.0);
            if since >= SETTLE_MIN && t >= SETTLE_STILL && (matched || !flat(&cur) || since >= SETTLE_FLAT) {
                out = Some(if matched { "match" } else if flat(&cur) { "flat" } else { "still" });
            }
        } else {
            st.still_since = None;
        }
        st.last = Some(cur);
        out
    }
}
