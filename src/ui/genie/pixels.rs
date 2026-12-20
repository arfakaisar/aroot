//! Pixel work on snapshots (premultiplied BGRA): blending, mip levels, matting, keying.

/// Snapshots are stored with at most this many pixels (a 5K/6K window is shrunk to about 4K): the
/// warp never shows them larger than the window, and the cache stays bounded.
const MAX_SNAP_PX: usize = 3840 * 2160;

const M: u32 = 0x00ff_00ff;

/// a..b by f/256 (f = 0..=256), all four channels.
#[inline(always)]
pub(super) fn mix(a: u32, b: u32, f: u32) -> u32 {
    let g = 256 - f;
    let rb = (((a & M) * g + (b & M) * f) >> 8) & M;
    let ag = (((a >> 8) & M) * g + ((b >> 8) & M) * f) & !M;
    rb | ag
}

/// p * c/256 (c = 0..=256).
#[inline(always)]
pub(super) fn fade(p: u32, c: u32) -> u32 {
    ((((p & M) * c) >> 8) & M) | ((((p >> 8) & M) * c) & !M)
}

#[inline(always)]
fn avg4(a: u32, b: u32, c: u32, d: u32) -> u32 {
    let rb = (((a & M) + (b & M) + (c & M) + (d & M) + 0x0002_0002) >> 2) & M;
    let ag = ((((a >> 8) & M) + ((b >> 8) & M) + ((c >> 8) & M) + ((d >> 8) & M) + 0x0002_0002) >> 2) & M;
    rb | (ag << 8)
}

pub(super) struct Level {
    pub(super) w: usize,
    pub(super) h: usize,
    pub(super) px: Vec<u32>,
}

/// Next mip level (2x2 box filter).
pub(super) fn half(w: usize, h: usize, px: &[u32]) -> Level {
    let (nw, nh) = (w.div_ceil(2), h.div_ceil(2));
    let mut out = vec![0u32; nw * nh];
    for y in 0..nh {
        let r0 = &px[(2 * y).min(h - 1) * w..][..w];
        let r1 = &px[(2 * y + 1).min(h - 1) * w..][..w];
        let o = &mut out[y * nw..][..nw];
        for (x, d) in o.iter_mut().enumerate() {
            let (x0, x1) = (2 * x, (2 * x + 1).min(w - 1));
            *d = avg4(r0[x0], r0[x1], r1[x0], r1[x1]);
        }
    }
    Level { w: nw, h: nh, px: out }
}

/// Antialiased rounded corners (Windows 11 windows), applied to the snapshot's alpha.
pub(super) fn round_corners(px: &mut [u32], w: usize, h: usize, r: f32) {
    if r < 0.5 {
        return;
    }
    let n = (r.ceil() as usize).min(w / 2).min(h / 2);
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (r - (x as f32 + 0.5), r - (y as f32 + 0.5));
            if dx <= 0.0 || dy <= 0.0 {
                continue;
            }
            let cov = (r - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0);
            if cov >= 1.0 {
                continue;
            }
            let c = (cov * 256.0) as u32;
            for (xx, yy) in [(x, y), (w - 1 - x, y), (x, h - 1 - y), (w - 1 - x, h - 1 - y)] {
                let i = yy * w + xx;
                px[i] = fade(px[i], c);
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Tex<'a> {
    pub(super) w: usize,
    pub(super) h: usize,
    pub(super) px: &'a [u32],
}

impl Tex<'_> {
    /// The two source rows around `v` (level pixels) and the blend between them.
    #[inline(always)]
    pub(super) fn rows(&self, v: f32) -> (&[u32], &[u32], u32) {
        let v = v.clamp(0.0, (self.h - 1) as f32);
        let y0 = v as usize;
        let y1 = (y0 + 1).min(self.h - 1);
        let fy = ((v - y0 as f32) * 256.0) as u32;
        (&self.px[y0 * self.w..][..self.w], &self.px[y1 * self.w..][..self.w], fy)
    }
}

/// Bilinear sample at column `u` between rows r0/r1 (both `w` long).
#[inline(always)]
pub(super) fn sample(r0: &[u32], r1: &[u32], fy: u32, u: f32, w: usize) -> u32 {
    debug_assert!(r0.len() == w && r1.len() == w);
    let u = u.clamp(0.0, (w - 1) as f32);
    let x0 = u as usize;
    let x1 = (x0 + 1).min(w - 1);
    let fx = ((u - x0 as f32) * 256.0) as u32;
    // SAFETY: x0, x1 <= w - 1 and both rows are w long.
    unsafe {
        let top = if fx == 0 { *r0.get_unchecked(x0) } else { mix(*r0.get_unchecked(x0), *r0.get_unchecked(x1), fx) };
        if fy == 0 {
            return top;
        }
        let bot = if fx == 0 { *r1.get_unchecked(x0) } else { mix(*r1.get_unchecked(x0), *r1.get_unchecked(x1), fx) };
        mix(top, bot, fy)
    }
}

/// Matte test of a window's pixels (w x h, any size): is much of its centre part-transparent?
/// Large images are sampled on a grid ~160 wide, like the small classification matte.
pub(super) fn see_through(px: &[u32], w: usize, h: usize) -> bool {
    if px.len() < w * h {
        return false;
    }
    let step = (w / 160).max(1);
    let (mut n, mut part) = (0usize, 0usize);
    for y in (h / 8..h * 7 / 8).step_by(step) {
        for x in (w / 8..w * 7 / 8).step_by(step) {
            let a = px[y * w + x] >> 24;
            n += 1;
            if a > 24 && a < 232 {
                part += 1;
            }
        }
    }
    part * 5 > n
}

/// Difference matting: the same window composed over black (`b`) and over white (`w`).
/// alpha = 255 - (w - b); premultiplied color = the black composite.
pub(super) fn unmatte(both: &[u32], cw: usize, ch: usize) -> Vec<u32> {
    let mut out = vec![0u32; cw * ch];
    for y in 0..ch {
        let row = &both[y * 2 * cw..][..2 * cw];
        let (bl, wh) = row.split_at(cw);
        for ((o, &b), &w) in out[y * cw..][..cw].iter_mut().zip(bl).zip(wh) {
            let c = |p: u32, s: u32| ((p >> s) & 0xff) as i32;
            let d = ((c(w, 16) - c(b, 16)) + (c(w, 8) - c(b, 8)) + (c(w, 0) - c(b, 0))) / 3;
            let a = (255 - d).clamp(0, 255);
            let (r, g, bb) = (c(b, 16).min(a), c(b, 8).min(a), c(b, 0).min(a));
            *o = (a as u32) << 24 | (r as u32) << 16 | (g as u32) << 8 | bb as u32;
        }
    }
    out
}

/// Keep the `nw` x `nh` part at (l, t) of a `w`-wide image, in place: each row moves to an index
/// at or before its own, so no row is overwritten before it is read.
pub(super) fn crop(px: &mut Vec<u32>, w: usize, l: usize, t: usize, nw: usize, nh: usize) {
    for y in 0..nh {
        let s = (y + t) * w + l;
        px.copy_within(s..s + nw, y * nw);
    }
    px.truncate(nw * nh);
}

/// Shrink a snapshot to at most MAX_SNAP_PX (box halving, then bilinear for the rest).
pub(super) fn downscale(px: Vec<u32>, w: usize, h: usize, threads: usize) -> (Vec<u32>, usize, usize) {
    let (mut px, mut w, mut h) = (px, w, h);
    while w * h > 4 * MAX_SNAP_PX {
        let l = half(w, h, &px);
        (px, w, h) = (l.px, l.w, l.h);
    }
    if w * h <= MAX_SNAP_PX {
        return (px, w, h);
    }
    let k = (MAX_SNAP_PX as f64 / (w * h) as f64).sqrt();
    let (nw, nh) = (((w as f64 * k) as usize).max(1), ((h as f64 * k) as usize).max(1));
    let (sx, sy) = (w as f32 / nw as f32, h as f32 / nh as f32);
    let mut out = vec![0u32; nw * nh];
    let tex = Tex { w, h, px: &px };
    par_rows(&mut out, nw, threads, |y0, rows| {
        for (j, line) in rows.chunks_mut(nw).enumerate() {
            let y = y0 + j;
            let (r0, r1, fy) = tex.rows((y as f32 + 0.5) * sy - 0.5);
            for (x, d) in line.iter_mut().enumerate() {
                *d = sample(r0, r1, fy, (x as f32 + 0.5) * sx - 0.5, w);
            }
        }
    });
    (out, nw, nh)
}

fn unpremul(p: u32) -> [i32; 3] {
    let a = (p >> 24) as i32;
    if a == 255 {
        return [((p >> 16) & 0xff) as i32, ((p >> 8) & 0xff) as i32, (p & 0xff) as i32];
    }
    if a == 0 {
        return [0; 3];
    }
    let c = |s: u32| (((p >> s) & 0xff) as i32 * 255 / a).min(255);
    [c(16), c(8), c(0)]
}

/// Background colours of a see-through app: the dominant colour of the whole window, plus the
/// dominant colour of its top band (tab row).
fn background_colors(px: &[u32], w: usize, h: usize) -> Vec<[i32; 3]> {
    let dominant = |y0: usize, y1: usize| -> Option<[i32; 3]> {
        let key = |c: [i32; 3]| ((c[0] >> 4) << 8 | (c[1] >> 4) << 4 | (c[2] >> 4)) as usize;
        let mut hist = vec![0u32; 4096];
        let mut best = (0u32, 0usize);
        for y in (y0..y1).step_by(2) {
            for &p in px[y * w..][..w].iter().step_by(2) {
                if p >> 24 < 200 {
                    continue;
                }
                let k = key(unpremul(p));
                hist[k] += 1;
                if hist[k] > best.0 {
                    best = (hist[k], k);
                }
            }
        }
        if best.0 == 0 {
            return None;
        }
        // Mean exact colour of that bucket.
        let (mut sum, mut n) = ([0i64; 3], 0i64);
        for y in (y0..y1).step_by(2) {
            for &p in px[y * w..][..w].iter().step_by(2) {
                let c = unpremul(p);
                if p >> 24 >= 200 && key(c) == best.1 {
                    for i in 0..3 {
                        sum[i] += c[i] as i64;
                    }
                    n += 1;
                }
            }
        }
        Some([(sum[0] / n) as i32, (sum[1] / n) as i32, (sum[2] / n) as i32])
    };
    let band = (h / 14).max(8).min(h);
    [dominant(0, h), dominant(0, band)].into_iter().flatten().collect()
}

/// How much a colour is foreground (text, tabs, highlights): 0 = background, 1 = clearly not
/// (antialiased text edges blend smoothly in between).
fn foreground(c: [i32; 3], bgs: &[[i32; 3]]) -> f32 {
    let d = bgs.iter().map(|b| (c[0] - b[0]).abs().max((c[1] - b[1]).abs()).max((c[2] - b[2]).abs())).min().unwrap_or(255) as f32;
    ((d - 6.0) / 50.0).clamp(0.0, 1.0)
}

/// Run `f(first_row, rows)` over horizontal bands of a `w`-wide image on up to `threads` cores.
/// A band whose thread can't be started runs here instead (`spawn` would panic, and a panic
/// ends the shell).
fn par_rows<T: Send>(px: &mut [T], w: usize, threads: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    /// A band (first row, its rows), taken by whoever runs it.
    type Job<'a, T> = std::sync::Mutex<Option<(usize, &'a mut [T])>>;
    let h = px.len() / w.max(1);
    let band = h.div_ceil(threads.max(1)).max(1);
    let jobs: Vec<Job<T>> = px.chunks_mut(band * w.max(1)).enumerate().map(|(i, c)| std::sync::Mutex::new(Some((i * band, c)))).collect();
    let run = |j: &Job<T>| {
        if let Some((y, rows)) = j.lock().ok().and_then(|mut g| g.take()) {
            f(y, rows);
        }
    };
    std::thread::scope(|s| {
        for j in &jobs {
            let run = &run;
            if std::thread::Builder::new().spawn_scoped(s, move || run(j)).is_err() {
                run(j);
            }
        }
    });
}

/// Make the background of a see-through app transparent at opacity `o`, keep everything else
/// (text, tabs, highlights) solid.
pub(super) fn key_background(px: &mut [u32], w: usize, h: usize, o: f32, threads: usize) {
    let bgs = background_colors(px, w, h);
    if bgs.is_empty() {
        return;
    }
    par_rows(px, w, threads, |_, rows| {
        for p in rows.iter_mut() {
            let a0 = (*p >> 24) as f32 / 255.0;
            if a0 <= 0.0 {
                continue;
            }
            let c = unpremul(*p);
            let a = (o + (1.0 - o) * foreground(c, &bgs)) * a0;
            let k = |v: i32| ((v as f32 * a) + 0.5) as u32;
            *p = ((a * 255.0 + 0.5) as u32) << 24 | k(c[0]) << 16 | k(c[1]) << 8 | k(c[2]);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_in_place() {
        let (w, h) = (5usize, 4usize);
        let mut px: Vec<u32> = (0..(w * h) as u32).collect();
        let (l, t, nw, nh) = (1, 1, 2, 3);
        let want: Vec<u32> = (t..t + nh).flat_map(|y| px[y * w + l..y * w + l + nw].to_vec()).collect();
        crop(&mut px, w, l, t, nw, nh);
        assert_eq!(px, want);
    }

    #[test]
    fn keying() {
        // Background at o (premultiplied), text stays solid.
        let (w, h) = (16, 16);
        let mut px = vec![0xff10_1010u32; w * h];
        px[5 * w + 5] = 0xfff0_f0f0;
        key_background(&mut px, w, h, 0.5, 3);
        assert_eq!(px[0] >> 24, 128);
        assert_eq!(px[5 * w + 5], 0xfff0_f0f0);
    }
}
