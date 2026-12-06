//! The switch (macOS): an accent track with a white knob that travels on a spring (a small
//! overshoot as it lands); held, the knob stretches and lifts into a clear Liquid Glass capsule.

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

/// Draw the switch in `r` (its height is the track's; the knob is inset 2 DIP).
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
pub unsafe fn draw(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, st: State, pal: &Palette, s: f32) {
    let h = r.bottom - r.top;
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
    let kr = h / 2.0 - 2.0 * s;
    let cx = r.left + h / 2.0 + (r.right - r.left - h) * k.clamp(-0.06, 1.06);
    let cy = r.top + h / 2.0;
    let ry = kr * (1.0 + 0.22 * p);
    let stretch = kr * 0.5 * p;
    let (l, rr_) = if kc < 0.5 { (cx - ry, cx + ry + stretch) } else { (cx - ry - stretch, cx + ry) };
    let knob = rr(l, cy - ry, rr_, cy + ry, ry);
    brush.SetColor(&col(0.0, 0.0, 0.0, (0.12 + 0.08 * p) * a));
    rt.FillRoundedRectangle(&rr(l, cy - ry + (0.8 + 0.8 * p) * s, rr_, cy + ry + (0.8 + 0.8 * p) * s, ry), brush);
    let knob_a = if !st.enabled { 0.6 } else if st.pending { 0.8 } else { 1.0 };
    brush.SetColor(&col(1.0, 1.0, 1.0, knob_a * (1.0 - 0.6 * p)));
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
    fn radius_makes_a_capsule() {
        assert_eq!(radius(&rf(100.0, 10.0, 138.0, 32.0)), 11.0);
    }
}
