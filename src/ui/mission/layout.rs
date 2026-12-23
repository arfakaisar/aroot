//! Where the windows go in Mission Control: scaled into rows that keep the order they stood in on
//! screen (top to bottom, then left to right), each window keeping its aspect ratio, one gap
//! between neighbours, never larger than the window itself.
//!
//! The row count is tried from one row up to one row per window; the layout whose windows come
//! out largest wins. Very large windows are tamed first (a maximized window next to a small
//! dialog would otherwise take nearly all the room), as macOS does.

/// A rectangle in pixels (left, top, right, bottom).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub l: f32,
    pub t: f32,
    pub r: f32,
    pub b: f32,
}

impl Rect {
    pub fn new(l: f32, t: f32, r: f32, b: f32) -> Rect {
        Rect { l, t, r, b }
    }
    pub fn w(&self) -> f32 {
        self.r - self.l
    }
    pub fn h(&self) -> f32 {
        self.b - self.t
    }
    pub fn cx(&self) -> f32 {
        (self.l + self.r) / 2.0
    }
    pub fn cy(&self) -> f32 {
        (self.t + self.b) / 2.0
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.l && x < self.r && y >= self.t && y < self.b
    }
    /// `self` at `k` of the way to `to`.
    pub fn lerp(&self, to: &Rect, k: f32) -> Rect {
        let m = |a: f32, b: f32| a + (b - a) * k;
        Rect { l: m(self.l, to.l), t: m(self.t, to.t), r: m(self.r, to.r), b: m(self.b, to.b) }
    }
    pub fn inflate(&self, d: f32) -> Rect {
        Rect { l: self.l - d, t: self.t - d, r: self.r + d, b: self.b + d }
    }
    pub fn moved(&self, dx: f32, dy: f32) -> Rect {
        Rect { l: self.l + dx, t: self.t + dy, r: self.r + dx, b: self.b + dy }
    }
}

/// The room to lay out in and the spacing (pixels).
#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub area: Rect,
    /// Between windows in a row.
    pub gap_x: f32,
    /// Between rows (room for the title under a window).
    pub gap_y: f32,
}

/// A window's size before the common scale: at most its own size; a window taller than half
/// the area (or wider) shrinks towards it by the square root, so it stays the largest without
/// crowding the rest out.
fn tamed(r: &Rect, area: &Rect) -> (f32, f32) {
    let (w, h) = (r.w().max(1.0), r.h().max(1.0));
    let k = (0.5 * area.h() / h).sqrt().min((0.5 * area.w() / w).sqrt()).min(1.0);
    (w * k, h * k)
}

/// The windows' slots, in the order of `wins` (screen rects; only their sizes and centres count).
pub fn layout(wins: &[Rect], p: &Params) -> Vec<Rect> {
    let n = wins.len();
    if n == 0 || p.area.w() <= 1.0 || p.area.h() <= 1.0 {
        return vec![Rect::default(); n];
    }
    let sizes: Vec<(f32, f32)> = wins.iter().map(|r| tamed(r, &p.area)).collect();
    // Top to bottom (ties: left to right).
    let mut by_y: Vec<usize> = (0..n).collect();
    by_y.sort_by(|&a, &b| wins[a].cy().total_cmp(&wins[b].cy()).then(wins[a].cx().total_cmp(&wins[b].cx())));

    let mut best: Option<(f32, Vec<Vec<usize>>)> = None;
    for rows_n in 1..=n {
        let rows = split_rows(&by_y, &sizes, rows_n, wins);
        let scale = fit_scale(&rows, &sizes, p);
        // More rows only when they make the windows clearly larger (1%).
        if best.as_ref().is_none_or(|(s, _)| scale > *s * 1.01) {
            best = Some((scale, rows));
        }
    }
    let Some((scale, rows)) = best else { return vec![Rect::default(); n] };

    let mut out = vec![Rect::default(); n];
    let row_h: Vec<f32> = rows.iter().map(|r| r.iter().map(|&i| sizes[i].1 * scale).fold(0.0, f32::max)).collect();
    let total_h = row_h.iter().sum::<f32>() + p.gap_y * (rows.len().saturating_sub(1)) as f32;
    let mut y = p.area.t + ((p.area.h() - total_h) / 2.0).max(0.0);
    for (row, rh) in rows.iter().zip(&row_h) {
        let width = row.iter().map(|&i| sizes[i].0 * scale).sum::<f32>() + p.gap_x * (row.len().saturating_sub(1)) as f32;
        let mut x = p.area.l + ((p.area.w() - width) / 2.0).max(0.0);
        for &i in row {
            let (w, h) = (sizes[i].0 * scale, sizes[i].1 * scale);
            let top = y + (rh - h) / 2.0;
            out[i] = Rect::new(x.round(), top.round(), (x + w).round(), (top + h).round());
            x += w + p.gap_x;
        }
        y += rh + p.gap_y;
    }
    out
}

/// `order` (top to bottom) into `rows_n` rows of about equal width, each row left to right.
fn split_rows(order: &[usize], sizes: &[(f32, f32)], rows_n: usize, wins: &[Rect]) -> Vec<Vec<usize>> {
    let n = order.len();
    let total: f32 = sizes.iter().map(|s| s.0).sum();
    let ideal = total / rows_n as f32;
    let mut rows: Vec<Vec<usize>> = Vec::with_capacity(rows_n);
    let mut cur: Vec<usize> = Vec::new();
    let mut cur_w = 0.0;
    for (k, &i) in order.iter().enumerate() {
        let w = sizes[i].0;
        // Rows still to come after the current one, and windows left (this one included).
        let later = rows_n - rows.len() - 1;
        let left = n - k;
        if !cur.is_empty() && later > 0 && (cur_w + w / 2.0 > ideal || left <= later) {
            rows.push(std::mem::take(&mut cur));
            cur_w = 0.0;
        }
        cur.push(i);
        cur_w += w;
    }
    if !cur.is_empty() {
        rows.push(cur);
    }
    for r in &mut rows {
        r.sort_by(|&a, &b| wins[a].cx().total_cmp(&wins[b].cx()));
    }
    rows
}

/// The largest common scale (at most 1) at which the rows fit the area with their gaps.
fn fit_scale(rows: &[Vec<usize>], sizes: &[(f32, f32)], p: &Params) -> f32 {
    let mut scale: f32 = 1.0;
    for r in rows {
        let w: f32 = r.iter().map(|&i| sizes[i].0).sum();
        let room = p.area.w() - p.gap_x * (r.len().saturating_sub(1)) as f32;
        scale = scale.min(room.max(1.0) / w.max(1.0));
    }
    let h: f32 = rows.iter().map(|r| r.iter().map(|&i| sizes[i].1).fold(0.0, f32::max)).sum();
    let room = p.area.h() - p.gap_y * (rows.len().saturating_sub(1)) as f32;
    scale.min(room.max(1.0) / h.max(1.0)).max(0.01)
}

/// The next window from `from` in a direction (the arrow keys): the nearest one that way, one
/// straight ahead before one off to the side. The rects share one coordinate space.
pub fn next<K>(from: &Rect, all: impl IntoIterator<Item = (K, Rect)>, (dx, dy): (f32, f32)) -> Option<K> {
    let mut best: Option<(f32, K)> = None;
    for (k, r) in all {
        let (ex, ey) = (r.cx() - from.cx(), r.cy() - from.cy());
        let along = ex * dx + ey * dy;
        if along <= 1.0 {
            continue;
        }
        let score = along + (ex * dy - ey * dx).abs() * 2.0;
        if best.as_ref().is_none_or(|(b, _)| score < *b) {
            best = Some((score, k));
        }
    }
    best.map(|(_, k)| k)
}

/// One centred row (App Exposé's minimized windows): each at most as large as it is and as high
/// as `area`, all smaller by the same factor when they are too wide together.
pub fn row(sizes: &[(f32, f32)], area: &Rect, gap: f32) -> Vec<Rect> {
    let n = sizes.len();
    if n == 0 {
        return Vec::new();
    }
    let fit: Vec<(f32, f32)> = sizes
        .iter()
        .map(|&(w, h)| {
            let (w, h) = (w.max(1.0), h.max(1.0));
            let k = (area.h() / h).min(1.0);
            (w * k, h * k)
        })
        .collect();
    let total: f32 = fit.iter().map(|s| s.0).sum();
    // (Very many: the gaps give way first, down to half of the room.)
    let gap = if n > 1 { gap.min(area.w() * 0.5 / (n - 1) as f32) } else { 0.0 };
    let room = (area.w() - gap * (n - 1) as f32).max(1.0);
    let k = (room / total.max(1.0)).min(1.0);
    let mut x = area.l + (area.w() - total * k - gap * (n - 1) as f32) / 2.0;
    fit.iter()
        .map(|&(w, h)| {
            let (w, h) = (w * k, h * k);
            let t = area.cy() - h / 2.0;
            let r = Rect::new(x.round(), t.round(), (x + w).round(), (t + h).round());
            x += w + gap;
            r
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrow_keys_find_the_window_ahead() {
        let r = |x: f32, y: f32| Rect::new(x, y, x + 100.0, y + 100.0);
        // Two rows of three; the last column belongs to a display further right.
        let all = [(0, r(0.0, 0.0)), (1, r(200.0, 0.0)), (2, r(2000.0, 30.0)), (3, r(0.0, 200.0)), (4, r(200.0, 200.0)), (5, r(2000.0, 260.0))];
        let go = |i: usize, d| next(&all[i].1, all.iter().filter(|a| a.0 != i).copied(), d);
        assert_eq!(go(0, (1.0, 0.0)), Some(1));
        assert_eq!(go(1, (1.0, 0.0)), Some(2));
        assert_eq!(go(4, (1.0, 0.0)), Some(5));
        assert_eq!(go(2, (-1.0, 0.0)), Some(1));
        assert_eq!(go(4, (0.0, -1.0)), Some(1));
        assert_eq!(go(0, (0.0, -1.0)), None);
        assert_eq!(go(0, (-1.0, 0.0)), None);
    }

    #[test]
    fn a_row_fits_and_keeps_its_shapes() {
        let area = Rect::new(100.0, 1000.0, 1900.0, 1180.0);
        for n in [1usize, 2, 5, 17, 48] {
            let sizes: Vec<(f32, f32)> = (0..n).map(|i| (400.0 + (i * 131 % 1500) as f32, 300.0 + (i * 77 % 900) as f32)).collect();
            let out = row(&sizes, &area, 28.0);
            assert_eq!(out.len(), n);
            for (i, (a, s)) in out.iter().zip(&sizes).enumerate() {
                assert!(a.l >= area.l - 1.0 && a.r <= area.r + 1.0 && a.t >= area.t - 1.0 && a.b <= area.b + 1.0, "{n}/{i}: {a:?}");
                assert!(a.w() <= s.0 + 1.0 && a.w() >= 1.0);
                // (Rounded to whole pixels.)
                let k = s.0 / s.1;
                assert!((a.w() - a.h() * k).abs() <= 1.0 + k, "{n}/{i}: {a:?} of {s:?}");
                assert!(i == 0 || a.l > out[i - 1].r, "{n}/{i}: they touch");
            }
            // Centred.
            assert!((out[0].l + out[n - 1].r - area.l - area.r).abs() <= 3.0, "{n}");
        }
        // A small window is not enlarged.
        let out = row(&[(120.0, 80.0)], &area, 28.0);
        assert_eq!((out[0].w(), out[0].h()), (120.0, 80.0));
        assert!(row(&[], &area, 28.0).is_empty());
    }

    fn params() -> Params {
        Params { area: Rect::new(84.0, 72.0, 2476.0, 1300.0), gap_x: 48.0, gap_y: 72.0 }
    }

    fn overlap(a: &Rect, b: &Rect) -> bool {
        a.l < b.r && b.l < a.r && a.t < b.b && b.t < a.b
    }

    fn check(wins: &[Rect]) -> Vec<Rect> {
        let p = params();
        let out = layout(wins, &p);
        assert_eq!(out.len(), wins.len());
        for (i, (a, w)) in out.iter().zip(wins).enumerate() {
            // Inside the area (a pixel of rounding allowed).
            assert!(a.l >= p.area.l - 1.0 && a.t >= p.area.t - 1.0 && a.r <= p.area.r + 1.0 && a.b <= p.area.b + 1.0, "{i}: {a:?}");
            // Never larger than the window, aspect kept (within rounding).
            assert!(a.w() <= w.w() + 1.0 && a.h() <= w.h() + 1.0, "{i} grew");
            let (ra, rw) = (a.w() / a.h(), w.w() / w.h());
            assert!((ra - rw).abs() / rw < 0.03, "{i}: aspect {ra} vs {rw}");
            // Apart by at least most of a gap (rounding allowed).
            for (j, b) in out.iter().enumerate().skip(i + 1) {
                assert!(!overlap(&a.inflate(p.gap_x.min(p.gap_y) / 2.0 - 1.0), &b.inflate(p.gap_x.min(p.gap_y) / 2.0 - 1.0)), "{i} and {j} too close");
            }
        }
        out
    }

    #[test]
    fn empty_and_single() {
        assert!(layout(&[], &params()).is_empty());
        let out = check(&[Rect::new(300.0, 200.0, 1100.0, 800.0)]);
        // A window that fits keeps its size and sits in the middle.
        assert_eq!(out[0].w(), 800.0);
        assert!((out[0].cx() - params().area.cx()).abs() <= 1.0);
    }

    #[test]
    fn four_quadrants_keep_their_places() {
        let wins = [
            Rect::new(0.0, 0.0, 1280.0, 700.0),
            Rect::new(1280.0, 0.0, 2560.0, 700.0),
            Rect::new(0.0, 700.0, 1280.0, 1400.0),
            Rect::new(1280.0, 700.0, 2560.0, 1400.0),
        ];
        let out = check(&wins);
        assert!(out[0].cx() < out[1].cx() && out[2].cx() < out[3].cx());
        assert!(out[0].cy() < out[2].cy() && out[1].cy() < out[3].cy());
    }

    #[test]
    fn maximized_windows_stacked_spread_out() {
        // Five maximized windows on top of each other: all visible, none overlapping.
        let wins: Vec<Rect> = (0..5).map(|_| Rect::new(0.0, 0.0, 2560.0, 1392.0)).collect();
        let out = check(&wins);
        assert!(out.iter().all(|r| r.w() > 300.0));
    }

    #[test]
    fn many_mixed_windows() {
        let mut wins = Vec::new();
        for i in 0..14 {
            let x = (i * 173 % 1900) as f32;
            let y = (i * 97 % 900) as f32;
            wins.push(Rect::new(x, y, x + 400.0 + (i * 61 % 900) as f32, y + 300.0 + (i * 43 % 500) as f32));
        }
        check(&wins);
    }

    #[test]
    fn gaps_are_even_in_a_row() {
        let wins = [Rect::new(0.0, 100.0, 600.0, 500.0), Rect::new(700.0, 100.0, 1300.0, 500.0), Rect::new(1400.0, 100.0, 2000.0, 500.0)];
        let out = check(&wins);
        let g1 = out[1].l - out[0].r;
        let g2 = out[2].l - out[1].r;
        assert!((g1 - g2).abs() <= 1.0 && (g1 - params().gap_x).abs() <= 1.0);
    }
}
