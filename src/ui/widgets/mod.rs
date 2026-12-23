//! Shared controls: each draws itself from (render target, brush, rect, state, palette, scale)
//! and pairs with a hit-test, so input always matches the drawing. One look per control
//! (vault: HIG Panels and Controls): the Control Center's switch, focus ring and spinner are the
//! ones every surface uses.

pub mod button;
pub mod fade;
pub mod focus;
pub mod fx;
pub mod outside;
pub mod segmented;
pub mod slider;
pub mod spinner;
pub mod switch;
pub mod text_field;

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_ROUNDED_RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows_numerics::Matrix3x2;

use crate::ui::gfx::{col, linear, pt, rr};

pub use focus::focus_ring;

/// Not in the `windows` crate's WindowsAndMessaging.
pub const WM_MOUSELEAVE: u32 = 0x02A3;

/// Client x / y of a mouse message (signed: a captured pointer may be left of or above the window).
pub fn xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

/// Rows a list moves for a wheel message of `delta` when a notch (120) is `notch` rows. Touchpads
/// and fine wheels send many small ones: `rest` keeps what isn't a row yet.
pub fn wheel_rows(rest: &mut i32, delta: i32, notch: i32) -> i32 {
    if (*rest > 0) != (delta > 0) {
        *rest = 0;
    }
    *rest += delta * notch;
    let rows = *rest / 120;
    *rest %= 120;
    rows
}

/// `(x, y)` lies in `r` (edges included).
pub fn inside(r: &D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

/// Ask for one WM_MOUSELEAVE on `hwnd` (the request lapses when it arrives). true = armed.
pub fn track_leave(hwnd: HWND) -> bool {
    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
    unsafe { TrackMouseEvent(&mut t) }.is_ok()
}

/// Center of a rect.
pub fn center(r: &D2D_RECT_F) -> (f32, f32) {
    ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0)
}

/// `m` scaled by `k` around (cx, cy) in the space `m` maps from (press feedback, lenses).
pub fn scaled_at(m: &Matrix3x2, k: f32, cx: f32, cy: f32) -> Matrix3x2 {
    Matrix3x2::scale_around(k, k, pt(cx, cy)) * *m
}

/// The rim of a small Liquid Glass capsule (a held knob): bright on top, fainter below,
/// faded in with `p`.
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
pub unsafe fn glass_rim_capsule(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: D2D1_ROUNDED_RECT, s: f32, p: f32) {
    let w = (1.1 * s).max(1.0);
    let i = w / 2.0;
    let inner = rr(r.rect.left + i, r.rect.top + i, r.rect.right - i, r.rect.bottom - i, (r.radiusX - i).max(0.0));
    match linear(rt, pt(0.0, r.rect.top), pt(0.0, r.rect.bottom), &[(0.0, col(1.0, 1.0, 1.0, 0.95 * p)), (0.5, col(1.0, 1.0, 1.0, 0.35 * p)), (1.0, col(1.0, 1.0, 1.0, 0.7 * p))]) {
        Some(b) => rt.DrawRoundedRectangle(&inner, &b, w, None),
        None => {
            brush.SetColor(&col(1.0, 1.0, 1.0, 0.8 * p));
            rt.DrawRoundedRectangle(&inner, brush, w, None);
        }
    }
    // A faint dark contour outside keeps it readable on light tracks.
    brush.SetColor(&col(0.0, 0.0, 0.0, 0.10 * p));
    rt.DrawRoundedRectangle(&rr(r.rect.left - 0.5, r.rect.top - 0.5, r.rect.right + 0.5, r.rect.bottom + 0.5, r.radiusX + 0.5), brush, 1.0, None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::gfx::rf;

    #[test]
    fn xy_is_signed() {
        assert_eq!(xy(LPARAM(0x0020_0010)), (16, 32));
        assert_eq!(xy(LPARAM(0xFFFE_FFFF)), (-1, -2));
    }

    #[test]
    fn small_wheel_steps_add_up_to_rows() {
        let mut rest = 0;
        assert_eq!((wheel_rows(&mut rest, 120, 3), wheel_rows(&mut rest, -120, 3)), (3, -3));
        // A touchpad: a notch in thirty parts is as far as a notch.
        assert_eq!((0..30).map(|_| wheel_rows(&mut rest, -4, 3)).sum::<i32>(), -3);
        // The other way at once, without paying back what was left.
        assert_eq!(wheel_rows(&mut rest, -30, 3), 0);
        assert_eq!(wheel_rows(&mut rest, 40, 3), 1);
    }

    #[test]
    fn inside_includes_edges() {
        let r = rf(10.0, 10.0, 20.0, 30.0);
        assert!(inside(&r, 10.0, 30.0));
        assert!(inside(&r, 15.0, 20.0));
        assert!(!inside(&r, 9.9, 20.0));
        assert!(!inside(&r, 15.0, 30.1));
        assert_eq!(center(&r), (15.0, 20.0));
    }
}
