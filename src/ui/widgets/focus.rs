//! The keyboard focus ring (HIG: full keyboard access, a visible focus): an accent outline that
//! follows the focused control's own corners, a little outside it. One look everywhere: the
//! Control Center's (2 px at 0.9 alpha, 2.5 px out; opaque in a contrast theme).

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{ID2D1RenderTarget, ID2D1SolidColorBrush};

use crate::ui::gfx::{rr, with_a, Palette};

/// Distance of the ring from the control (DIP).
pub const OFFSET: f32 = 2.5;
/// Stroke width (DIP).
pub const WIDTH: f32 = 2.0;
/// Accent alpha (a contrast theme draws it opaque).
pub const ALPHA: f32 = 0.9;

/// The ring around `r` whose corners have radius `rad` (px; the ring's own radius grows with it).
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
pub unsafe fn focus_ring(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, rad: f32, pal: &Palette, s: f32) {
    focus_ring_with(rt, brush, r, rad, pal, OFFSET * s, WIDTH * s, if pal.hc { 1.0 } else { ALPHA });
}

/// A ring with its own geometry (the Dock's icon ring sits further out on a bigger target).
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn focus_ring_with(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, rad: f32, pal: &Palette, offset: f32, width: f32, alpha: f32) {
    brush.SetColor(&with_a(pal.accent, alpha));
    let m = offset;
    rt.DrawRoundedRectangle(&rr(r.left - m, r.top - m, r.right + m, r.bottom + m, rad + m), brush, width, None);
}
