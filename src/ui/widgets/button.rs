//! Push buttons. Each `draw_*` paints the face and returns the label colour (the caller lays the
//! label out with its own fonts); the button takes clicks on its whole face (`super::inside`).
//! - `draw_glass`: a capsule on glass (panels: Bluetooth sheets, the PIN field's frame);
//! - `draw_bezel` / `draw_default_bezel`: macOS rounded push buttons on a sheet (Wi‑Fi);
//! - `draw_capsule`: macOS Tahoe capsule buttons of a window or alert (dialogs).

use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{ID2D1RenderTarget, ID2D1SolidColorBrush};

use crate::ui::gfx::{col, linear, pt, rr, with_a, Palette};

/// What a button means (HIG: one prominent button per view; destructive in red, never primary).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// The default action (accent fill).
    Prominent,
    Plain,
    Destructive,
    Disabled,
}

/// A capsule on glass: accent for the prominent one, the control fill otherwise; `hover` 0..1.
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
pub unsafe fn draw_glass(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, role: Role, hover: f32, pal: &Palette) -> D2D1_COLOR_F {
    let shape = rr(r.left, r.top, r.right, r.bottom, (r.bottom - r.top) / 2.0);
    brush.SetColor(if role == Role::Prominent { &pal.accent } else { &pal.control });
    rt.FillRoundedRectangle(&shape, brush);
    if hover > 0.003 {
        brush.SetColor(&with_a(pal.hover, pal.hover.a * hover));
        rt.FillRoundedRectangle(&shape, brush);
    }
    match role {
        Role::Prominent => pal.on_accent,
        Role::Destructive => pal.red,
        Role::Disabled => pal.text3,
        Role::Plain => pal.text,
    }
}

/// The edge of a `draw_glass` capsule (or circle) in a contrast theme, whose button colour is
/// often the background's: without it a button is only a word.
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
pub unsafe fn contrast_edge(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, pal: &Palette, s: f32) {
    if pal.hc {
        let (i, w) = (s.max(1.0) / 2.0, s.max(1.0));
        brush.SetColor(&pal.text);
        rt.DrawRoundedRectangle(&rr(r.left + i, r.top + i, r.right - i, r.bottom - i, (r.bottom - r.top) / 2.0 - i), brush, w, None);
    }
}

/// A macOS push button / pop-up face on a sheet (white with a shadow in light mode).
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
pub unsafe fn draw_bezel(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, rad: f32, down: bool, pal: &Palette, s: f32) {
    if !pal.dark && !pal.hc {
        brush.SetColor(&col(0.0, 0.0, 0.0, 0.10));
        rt.FillRoundedRectangle(&rr(r.left, r.top + 0.8 * s, r.right, r.bottom + 0.8 * s, rad), brush);
    }
    brush.SetColor(&if pal.hc {
        pal.control
    } else if pal.dark {
        col(1.0, 1.0, 1.0, if down { 0.30 } else { 0.20 })
    } else {
        col(1.0, 1.0, 1.0, 1.0)
    });
    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
    if down && !pal.dark {
        brush.SetColor(&col(0.0, 0.0, 0.0, 0.08));
        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
    }
    let edge = if pal.hc { pal.text } else if pal.dark { col(1.0, 1.0, 1.0, 0.10) } else { col(0.0, 0.0, 0.0, 0.10) };
    brush.SetColor(&edge);
    let i = 0.5;
    rt.DrawRoundedRectangle(&rr(r.left + i, r.top + i, r.right - i, r.bottom - i, rad - i), brush, 1.0, None);
}

/// The sheet's default button: accent with a touch of light from above (macOS), darker while
/// pressed. Returns the label colour.
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_default_bezel(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, rad: f32, down: bool, pal: &Palette, s: f32) -> D2D1_COLOR_F {
    if pal.hc {
        brush.SetColor(&pal.accent);
        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
        return pal.on_accent;
    }
    brush.SetColor(&col(0.0, 0.0, 0.0, 0.12));
    rt.FillRoundedRectangle(&rr(r.left, r.top + 0.8 * s, r.right, r.bottom + 0.8 * s, rad), brush);
    brush.SetColor(&pal.accent);
    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
    if let Some(b) = linear(rt, pt(0.0, r.top), pt(0.0, r.bottom), &[(0.0, col(1.0, 1.0, 1.0, 0.14)), (1.0, col(1.0, 1.0, 1.0, 0.0))]) {
        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), &b);
    }
    if down {
        brush.SetColor(&col(0.0, 0.0, 0.0, 0.16));
        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
    }
    pal.on_accent
}

/// A window's capsule push button (macOS Tahoe). `prominent` = the accent default button (only
/// while its window is active). Returns the label colour.
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_capsule(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, prominent: bool, enabled: bool, pressed: bool, pal: &Palette, s: f32) -> D2D1_COLOR_F {
    let h = r.bottom - r.top;
    let (fill, text) = if prominent {
        (pal.accent, pal.on_accent)
    } else if !enabled {
        (if pal.dark { col(1.0, 1.0, 1.0, 0.08) } else { col(0.0, 0.0, 0.0, 0.05) }, pal.text3)
    } else if pal.hc {
        (pal.control, pal.text)
    } else if pal.dark {
        (col(1.0, 1.0, 1.0, 0.16), pal.text)
    } else {
        (col(1.0, 1.0, 1.0, 1.0), pal.text)
    };
    let cap = rr(r.left, r.top, r.right, r.bottom, h / 2.0);
    if !pal.dark && !pal.hc && !prominent && enabled {
        // A white button sits on a faint shadow + hairline (light mode).
        brush.SetColor(&col(0.0, 0.0, 0.0, 0.10));
        rt.FillRoundedRectangle(&rr(r.left - 0.5 * s, r.top - 0.2 * s, r.right + 0.5 * s, r.bottom + 0.9 * s, h / 2.0 + 0.5 * s), brush);
    }
    brush.SetColor(&fill);
    rt.FillRoundedRectangle(&cap, brush);
    if pressed {
        brush.SetColor(&col(0.0, 0.0, 0.0, if pal.dark { 0.20 } else { 0.12 }));
        rt.FillRoundedRectangle(&cap, brush);
    }
    if pal.hc {
        brush.SetColor(&pal.text);
        rt.DrawRoundedRectangle(&rr(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5, h / 2.0 - 0.5), brush, 1.0, None);
    }
    text
}
