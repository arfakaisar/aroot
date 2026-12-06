//! Sliders. The geometry is shared (`knob_x` draws, `value_at` reads a click: the inverse of each
//! other, so a click lands the knob under the pointer); two looks:
//! - `draw_module`: the Control Center's wide capsule (fill to the knob, a symbol at the start,
//!   the knob lifting into a Liquid Glass lens while held);
//! - `draw_inline`: a thin track with a round knob, for forms (the Settings window).

use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_ELLIPSE};
use windows_numerics::Matrix3x2;

use super::{glass_rim_capsule, scaled_at};
use crate::ui::gfx::{col, pt, rf, rr, with_a, with_clip, Gfx, Palette};

/// One keyboard / wheel step (macOS volume step).
pub const STEP: f32 = 1.0 / 16.0;

/// Knob center for value `v` (0..1); the knob travels `inset` px in from each end.
pub fn knob_x(r: &D2D_RECT_F, inset: f32, v: f32) -> f32 {
    r.left + inset + (r.right - r.left - 2.0 * inset).max(1.0) * v.clamp(0.0, 1.0)
}

/// Inverse of [`knob_x`]: the value whose knob center is at `x`.
pub fn value_at(r: &D2D_RECT_F, inset: f32, x: f32) -> f32 {
    ((x - r.left - inset) / (r.right - r.left - 2.0 * inset).max(1.0)).clamp(0.0, 1.0)
}

/// `v` moved by `steps` keyboard steps, clamped (None = already at that end).
pub fn stepped(v: f32, steps: f32) -> Option<f32> {
    let n = (v + steps * STEP).clamp(0.0, 1.0);
    ((n - v).abs() >= 1e-4).then_some(n)
}

/// Knob inset of the module slider: its knob is as tall as the track.
pub fn module_inset(r: &D2D_RECT_F) -> f32 {
    (r.bottom - r.top) / 2.0
}

/// How a module slider looks right now.
pub struct Module {
    /// The shown level (None = unknown: an empty track).
    pub shown: Option<f32>,
    /// Held / dragged: 0..1 (the knob lifts into a lens).
    pub press: f32,
    /// Muted: the level is shown faded.
    pub dim: bool,
}

/// The Control Center slider in `r`. `glyph(rect, size, colour)` draws its symbol at the start;
/// `tf` is the transform the caller draws with (the lens magnifies around the knob in it).
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_module(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, g: &Gfx, r: &D2D_RECT_F, st: &Module, glyph: &dyn Fn(&D2D_RECT_F, f32, D2D1_COLOR_F), tf: &Matrix3x2, pal: &Palette, s: f32) {
    let h = r.bottom - r.top;
    let inset = module_inset(r);
    let p = st.press.clamp(0.0, 1.0);
    // The fill ends at the knob's edge; as the knob lifts into glass it ends under the knob's
    // centre instead (seen through the lens), continuously.
    let edge = h / 2.0 * (1.0 - p);
    let body = || {
        brush.SetColor(&pal.track);
        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, h / 2.0), brush);
        let mut gc = pal.text2;
        if let Some(v) = st.shown {
            // Same geometry as `value_at` (input matches the drawing).
            let fw = knob_x(r, inset, v) + edge - r.left;
            brush.SetColor(&if st.dim { with_a(pal.fill, pal.fill.a * 0.4) } else { pal.fill });
            rt.FillRoundedRectangle(&rr(r.left, r.top, r.left + fw, r.bottom, h / 2.0), brush);
            if !st.dim {
                gc = pal.on_fill;
            }
        }
        glyph(&rf(r.left, r.top, r.left + h, r.bottom), h * 0.56, gc);
    };
    body();
    let Some(v) = st.shown else { return };
    let kx = knob_x(r, inset, v);
    let cy = r.top + h / 2.0;
    // Small knob at the end of the fill (macOS style)...
    brush.SetColor(&col(0.0, 0.0, 0.0, 0.10 * (1.0 - p)));
    rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(kx, cy), radiusX: h / 2.0 - 0.5, radiusY: h / 2.0 - 0.5 }, brush, 1.0, None);
    // ...that lifts into a Liquid Glass lens while it is dragged: wider and taller than the
    // track, magnifying the fill edge under it.
    if p <= 0.01 {
        return;
    }
    let (hw, hh) = (h / 2.0 * (1.0 + 0.75 * p), h / 2.0 * (1.0 + 0.32 * p));
    let lens = rr(kx - hw, cy - hh, kx + hw, cy + hh, hh);
    brush.SetColor(&col(0.0, 0.0, 0.0, 0.16 * p));
    rt.FillRoundedRectangle(&rr(kx - hw, cy - hh + 1.5 * s, kx + hw, cy + hh + 2.0 * s, hh), brush);
    if let Some(geom) = g.rounded(lens.rect, hh) {
        with_clip(rt, &geom, || {
            rt.SetTransform(&scaled_at(tf, 1.0 + 0.22 * p, kx, cy));
            // What is behind the lens, magnified: the track, and the fill edge running through
            // its middle.
            body();
            rt.SetTransform(tf);
            brush.SetColor(&col(1.0, 1.0, 1.0, if pal.dark { 0.08 } else { 0.16 } * p));
            rt.FillRoundedRectangle(&lens, brush);
            // Refraction darkens the rim band a little (thicker glass).
            brush.SetColor(&col(0.0, 0.0, 0.0, 0.10 * p));
            let i = 1.6 * s;
            rt.DrawRoundedRectangle(&rr(lens.rect.left + i, lens.rect.top + i, lens.rect.right - i, lens.rect.bottom - i, (hh - i).max(0.0)), brush, 2.4 * s, None);
        });
    }
    glass_rim_capsule(rt, brush, lens, s, p);
}

/// Knob radius of the inline slider (DIP).
const INLINE_KNOB: f32 = 9.0;

/// The inline slider's knob (its focus ring goes around it).
pub fn inline_knob(r: &D2D_RECT_F, v: f32, s: f32) -> D2D_RECT_F {
    let (kx, cy, kr) = (knob_x(r, 0.0, v), (r.top + r.bottom) / 2.0, INLINE_KNOB * s);
    rf(kx - kr, cy - kr, kx + kr, cy + kr)
}

/// The inline slider in `r` at `v`; `track` is the form's control colour.
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_inline(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, v: f32, enabled: bool, track: D2D1_COLOR_F, pal: &Palette, s: f32) {
    let cy = (r.top + r.bottom) / 2.0;
    let th = 4.0 * s;
    brush.SetColor(&track);
    rt.FillRoundedRectangle(&rr(r.left, cy - th / 2.0, r.right, cy + th / 2.0, th / 2.0), brush);
    let kx = knob_x(r, 0.0, v);
    brush.SetColor(&if enabled { pal.accent } else { pal.text3 });
    rt.FillRoundedRectangle(&rr(r.left, cy - th / 2.0, kx.max(r.left + th), cy + th / 2.0, th / 2.0), brush);
    let kr = INLINE_KNOB * s;
    brush.SetColor(&col(0.0, 0.0, 0.0, 0.22));
    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(kx, cy + 0.8 * s), radiusX: kr, radiusY: kr }, brush);
    brush.SetColor(&if enabled { col(1.0, 1.0, 1.0, 1.0) } else { col(0.8, 0.8, 0.8, 1.0) });
    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(kx, cy), radiusX: kr, radiusY: kr }, brush);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_at_inverts_knob_x() {
        let r = rf(20.0, 0.0, 220.0, 24.0);
        for inset in [0.0, module_inset(&r)] {
            for v in [0.0, 0.25, 0.5, 0.9, 1.0] {
                assert!((value_at(&r, inset, knob_x(&r, inset, v)) - v).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn the_knob_stays_inside_its_inset() {
        let r = rf(0.0, 0.0, 100.0, 20.0);
        let i = module_inset(&r);
        assert_eq!(knob_x(&r, i, 0.0), 10.0);
        assert_eq!(knob_x(&r, i, 1.0), 90.0);
        // A click on the track's rounded end means the end value.
        assert_eq!(value_at(&r, i, 3.0), 0.0);
        assert_eq!(value_at(&r, i, 97.0), 1.0);
        assert_eq!(value_at(&r, i, 50.0), 0.5);
        // Inline (no inset): the ends are the rect's.
        assert_eq!(value_at(&r, 0.0, 25.0), 0.25);
        assert_eq!(knob_x(&r, 0.0, 2.0), 100.0);
    }

    #[test]
    fn steps_stop_at_the_ends() {
        assert_eq!(stepped(0.5, 1.0), Some(0.5625));
        assert_eq!(stepped(1.0, 1.0), None);
        assert_eq!(stepped(0.02, -1.0), Some(0.0));
        assert_eq!(stepped(0.0, -1.0), None);
    }

    #[test]
    fn inline_knob_is_centered_on_the_value() {
        let r = rf(0.0, 0.0, 200.0, 20.0);
        let k = inline_knob(&r, 0.5, 1.0);
        assert_eq!((k.left + k.right) / 2.0, 100.0);
        assert_eq!((k.top + k.bottom) / 2.0, 10.0);
    }
}
