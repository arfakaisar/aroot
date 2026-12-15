//! Segmented controls: equal-width segments (HIG), one hit-test for every look:
//! - `draw_capsule`: the Control Center's capsule with a raised selection that slides;
//! - `draw_inset`: a form's rounded control with a raised selection and hairline dividers.

use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{ID2D1RenderTarget, ID2D1SolidColorBrush};

use crate::ui::gfx::{col, rf, rr, Palette};

/// The segment (0..n) under `x`; outside the control the nearest end.
pub fn segment_at(r: &D2D_RECT_F, n: usize, x: f32) -> usize {
    let n = n.max(1);
    (((x - r.left) / (r.right - r.left).max(1.0)) * n as f32).floor().clamp(0.0, n as f32 - 1.0) as usize
}

/// Rect of segment `k` (a fraction `k` slides between segments).
pub fn segment_rect(r: &D2D_RECT_F, n: usize, k: f32) -> D2D_RECT_F {
    let sw = (r.right - r.left) / n.max(1) as f32;
    let l = r.left + sw * k;
    rf(l, r.top, l + sw, r.bottom)
}

/// Center x of segment `k` (keyboard steps press there).
pub fn segment_center(r: &D2D_RECT_F, n: usize, k: usize) -> f32 {
    let sr = segment_rect(r, n, k as f32);
    (sr.left + sr.right) / 2.0
}

/// The neighbour of `sel` one step left (`-1`) or right (`+1`), None at an end.
pub fn step(sel: usize, n: usize, dir: i32) -> Option<usize> {
    let k = if dir < 0 { sel.checked_sub(1)? } else { sel + 1 };
    (k < n).then_some(k)
}

/// The Control Center's segmented control: `at` = where the selection is now (slides on a
/// spring; None = no selection). `label(text, rect)` draws a segment's label.
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_capsule(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, labels: &[&str], at: Option<f32>, label: &dyn Fn(&str, &D2D_RECT_F), pal: &Palette, s: f32) {
    let h = r.bottom - r.top;
    brush.SetColor(&pal.track);
    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, h / 2.0), brush);
    let n = labels.len();
    if let Some(at) = at {
        let seg = segment_rect(r, n, at);
        let l = seg.left + 2.0 * s;
        let sr = rr(l, r.top + 2.0 * s, seg.right - 2.0 * s, r.bottom - 2.0 * s, (h - 4.0 * s) / 2.0);
        brush.SetColor(&col(0.0, 0.0, 0.0, 0.10));
        rt.FillRoundedRectangle(&rr(sr.rect.left, sr.rect.top + 1.0 * s, sr.rect.right, sr.rect.bottom + 1.0 * s, sr.radiusX), brush);
        brush.SetColor(&if pal.dark { col(1.0, 1.0, 1.0, 0.26) } else { col(1.0, 1.0, 1.0, 1.0) });
        rt.FillRoundedRectangle(&sr, brush);
    }
    for (k, t) in labels.iter().enumerate() {
        label(t, &segment_rect(r, n, k as f32));
    }
}

/// The smallest corner radius of the inset control (DIP).
pub const INSET_RADIUS: f32 = crate::ui::radii::SEGMENT;

/// Corner radius of the inset control in `r` (px): macOS 26 draws it as a capsule.
pub fn inset_radius(r: &D2D_RECT_F) -> f32 {
    (r.bottom - r.top) / 2.0
}

/// A form's segmented control (macOS 26: a capsule track, the selection a raised white capsule
/// with a soft shadow; `control` = the form's control colour, `raised` = the selection's,
/// `line` = divider colour).
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_inset(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, labels: &[&str], sel: usize, colors: (D2D1_COLOR_F, D2D1_COLOR_F, D2D1_COLOR_F), label: &dyn Fn(&str, &D2D_RECT_F), s: f32) {
    let (control, raised, line) = colors;
    let h = r.bottom - r.top;
    let rad = inset_radius(r).max(INSET_RADIUS * s);
    brush.SetColor(&control);
    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
    let n = labels.len();
    let i = 2.0 * s;
    for (k, l) in labels.iter().enumerate() {
        let seg = segment_rect(r, n, k as f32);
        let (x0, x1) = (seg.left, seg.right);
        if k == sel {
            let kr = (rad - i).max(1.0);
            brush.SetColor(&col(0.0, 0.0, 0.0, 0.06));
            rt.FillRoundedRectangle(&rr(x0 + i - 0.5 * s, r.top + i, x1 - i + 0.5 * s, r.bottom - i + 1.2 * s, kr + 0.5 * s), brush);
            brush.SetColor(&col(0.0, 0.0, 0.0, 0.08));
            rt.FillRoundedRectangle(&rr(x0 + i, r.top + i + 0.5 * s, x1 - i, r.bottom - i + 0.6 * s, kr), brush);
            brush.SetColor(&raised);
            rt.FillRoundedRectangle(&rr(x0 + i, r.top + i, x1 - i, r.bottom - i, kr), brush);
        } else if k > 0 && k != sel + 1 {
            brush.SetColor(&line);
            rt.FillRectangle(&rf(x0, r.top + h * 0.28, x0 + s.max(1.0), r.bottom - h * 0.28), brush);
        }
        label(l, &seg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_split_evenly() {
        let r = rf(0.0, 0.0, 300.0, 24.0);
        assert_eq!(segment_at(&r, 3, 0.0), 0);
        assert_eq!(segment_at(&r, 3, 99.9), 0);
        assert_eq!(segment_at(&r, 3, 100.0), 1);
        assert_eq!(segment_at(&r, 3, 299.0), 2);
        assert_eq!(segment_at(&r, 3, 400.0), 2);
        assert_eq!(segment_at(&r, 3, -5.0), 0);
        assert_eq!(segment_center(&r, 3, 1), 150.0);
        // The click at a segment's center selects that segment.
        for k in 0..3 {
            assert_eq!(segment_at(&r, 3, segment_center(&r, 3, k)), k);
        }
    }

    #[test]
    fn steps_stop_at_the_ends() {
        assert_eq!(step(0, 3, -1), None);
        assert_eq!(step(0, 3, 1), Some(1));
        assert_eq!(step(2, 3, 1), None);
        assert_eq!(step(2, 3, -1), Some(1));
    }
}
