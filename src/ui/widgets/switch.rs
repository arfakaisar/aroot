//! The switch (macOS 26): an accent track with a white capsule knob (wider than tall, the
//! iOS 26 / Tahoe proportions) that travels on a spring (a small overshoot as it lands); held,
//! the knob grows past the track and turns into a clear Liquid Glass lens.

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{ID2D1RenderTarget, ID2D1SolidColorBrush};

use super::glass_rim_capsule;
use crate::ui::gfx::{col, rr, with_a, Palette};

/// How a switch looks right now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct State {
    /// Knob travel: 0 off, 1 on (a spring value: may overshoot a little).
    pub on: f32,
    /// Held: 0..1.
    pub press: f32,
    /// Asked for but not confirmed yet: the accent at half strength.
    pub pending: bool,
    /// Disabled: drawn faded, ignores clicks (HIG).
    pub enabled: bool,
}

/// Opacity of a disabled control (HIG: reduced opacity).
const DISABLED: f32 = 0.4;
/// The knob's width over its height (iOS 26: 37 × 24 in a 63 × 28 track).
const KNOB_ASPECT: f32 = 1.54;
/// The knob never takes more than this share of the inner track (so it still travels).
const KNOB_MAX: f32 = 0.64;

/// The knob's (width, height) at rest in a track `w` × `h` (px), inset `i` on every side.
pub fn knob_size(w: f32, h: f32, i: f32) -> (f32, f32) {
    let kh = (h - 2.0 * i).max(1.0);
    let kw = (kh * KNOB_ASPECT).min((w - 2.0 * i) * KNOB_MAX).max(kh);
    (kw, kh)
}

/// Draw the switch in `r` (its height is the track's; the knob is inset 2 DIP).
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
pub unsafe fn draw(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, st: State, pal: &Palette, s: f32) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let k = st.on;
    let kc = k.clamp(0.0, 1.0);
    let p = st.press.clamp(0.0, 1.0);
    let a = if st.enabled { 1.0 } else { DISABLED };
    brush.SetColor(&with_a(pal.track, pal.track.a * a));
    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, h / 2.0), brush);
    if kc > 0.001 {
        let acc = if st.pending { with_a(pal.accent, 0.5) } else { pal.accent };
        brush.SetColor(&with_a(acc, acc.a * kc * a));
        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, h / 2.0), brush);
    }
    let inset = 2.0 * s;
    let (kw, kh) = knob_size(w, h, inset);
    // The knob's centre travels between the two ends (a little past them on the spring).
    let travel = w - 2.0 * inset - kw;
    let cx = r.left + inset + kw / 2.0 + travel * k.clamp(-0.06, 1.06);
    let cy = r.top + h / 2.0;
    // Held: the knob grows (taller than the track) and clears into glass.
    let (hw, hh) = (kw / 2.0 * (1.0 + 0.45 * p), kh / 2.0 * (1.0 + 0.55 * p));
    let knob = rr(cx - hw, cy - hh, cx + hw, cy + hh, hh);
    // A soft shadow under the knob (two layers: contact and spread).
    let dy = (0.6 + 0.9 * p) * s;
    brush.SetColor(&col(0.0, 0.0, 0.0, (0.06 + 0.06 * p) * a));
    rt.FillRoundedRectangle(&rr(cx - hw - 0.6 * s, cy - hh + dy, cx + hw + 0.6 * s, cy + hh + dy + 0.8 * s, hh + 0.6 * s), brush);
    brush.SetColor(&col(0.0, 0.0, 0.0, (0.10 + 0.04 * p) * a));
    rt.FillRoundedRectangle(&rr(cx - hw, cy - hh + 0.5 * dy, cx + hw, cy + hh + 0.5 * dy, hh), brush);
    let knob_a = if !st.enabled { 0.6 } else if st.pending { 0.8 } else { 1.0 };
    if p > 0.01 {
        // The lens: the track under the knob, magnified around the knob's centre (its band
        // swells inside the glass), clipped to the knob.
        if let Ok(geom) = rt.GetFactory().and_then(|f| f.CreateRoundedRectangleGeometry(&knob)) {
            let m = 1.0 + 0.1 * p;
            let sc = |x: f32, c: f32| c + (x - c) * m;
            let big = rr(sc(r.left, cx), sc(r.top, cy), sc(r.right, cx), sc(r.bottom, cy), h / 2.0 * m);
            crate::ui::gfx::with_clip(rt, &geom, || {
                brush.SetColor(&with_a(pal.track, pal.track.a * a * p));
                rt.FillRoundedRectangle(&big, brush);
                if kc > 0.001 {
                    let acc = if st.pending { with_a(pal.accent, 0.5) } else { pal.accent };
                    brush.SetColor(&with_a(acc, acc.a * kc * a * p));
                    rt.FillRoundedRectangle(&big, brush);
                }
            });
        }
    }
    brush.SetColor(&col(1.0, 1.0, 1.0, knob_a * (1.0 - 0.9 * p)));
    rt.FillRoundedRectangle(&knob, brush);
    if p > 0.01 {
        glass_rim_capsule(rt, brush, knob, s, p);
    }
}

/// Corner radius of the switch (for its focus ring).
pub fn radius(r: &D2D_RECT_F) -> f32 {
    (r.bottom - r.top) / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::gfx::rf;

    #[test]
    fn knob_is_a_capsule_that_still_travels() {
        let (kw, kh) = knob_size(40.0, 18.0, 2.0);
        assert_eq!(kh, 14.0);
        assert!(kw > kh && kw < 36.0 * 0.65, "{kw}");
        // A short track keeps a round knob at least.
        let (kw, kh) = knob_size(20.0, 18.0, 2.0);
        assert_eq!(kw, kh);
    }

    #[test]
    fn radius_makes_a_capsule() {
        assert_eq!(radius(&rf(100.0, 10.0, 138.0, 32.0)), 11.0);
    }
}
