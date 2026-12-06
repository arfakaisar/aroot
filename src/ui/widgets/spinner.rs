//! The macOS indeterminate spinner: 12 round-capped spokes, the newest darkest, turning
//! clockwise one spoke per step. It animates only while visible and for at most `MAX_SECS`
//! (vault: HIG Panels and Controls, spinner adaptation), then stands still.

use windows::Win32::Graphics::Direct2D::{ID2D1RenderTarget, ID2D1SolidColorBrush};

use crate::ui::gfx::{pt, with_a, Gfx, Palette};

pub const SPOKES: i64 = 12;
/// One step (ms): a full turn a second.
pub const STEP_MS: u128 = 83;
/// A spinner turns at most this long (then it is drawn still).
pub const MAX_SECS: f32 = 10.0;

/// The step a spinner started `ms` ago shows.
pub fn step_at(ms: u128) -> i64 {
    (ms / STEP_MS) as i64
}

/// Draw the spinner centred on (cx, cy), `rad` px to the spokes' outer ends, at `step`.
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, g: &Gfx, cx: f32, cy: f32, rad: f32, step: i64, pal: &Palette, s: f32) {
    let step = step.rem_euclid(SPOKES);
    for i in 0..SPOKES {
        let a = i as f32 * std::f32::consts::TAU / SPOKES as f32 - std::f32::consts::FRAC_PI_2;
        let age = (step - i).rem_euclid(SPOKES) as f32;
        brush.SetColor(&with_a(pal.text, pal.text.a * (1.0 - age / SPOKES as f32 * 0.8)));
        let (ca, sa) = (a.cos(), a.sin());
        rt.DrawLine(pt(cx + ca * rad * 0.48, cy + sa * rad * 0.48), pt(cx + ca * (rad - 1.0 * s), cy + sa * (rad - 1.0 * s)), brush, 1.6 * s, &g.round);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_a_second() {
        assert_eq!(step_at(0), 0);
        assert_eq!(step_at(82), 0);
        assert_eq!(step_at(83), 1);
        assert_eq!(step_at(996) % SPOKES, 0);
    }
}
