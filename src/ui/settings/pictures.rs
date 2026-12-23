//! The small drawn pictures an option is picked from (System Settings and the welcome window).

use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;

use super::model::Pics;
use crate::ui::gfx::*;

/// One picture of a `Pictures` row, drawn (no image files): Appearance's Light / Dark /
/// Auto as a small desktop with a window in that appearance (Auto: light left, dark right),
/// the icon styles as an app icon in that style on the wallpaper. `icon` is the symbol font (15 DIP).
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, kind: Pics, k: usize, p: &D2D_RECT_F, icon: &IDWriteTextFormat, s: f32) {
    let (w, h) = (p.right - p.left, p.bottom - p.top);
    let Ok(shape) = g.d2d.CreateRoundedRectangleGeometry(&rr(p.left, p.top, p.right, p.bottom, 7.0 * s)) else { return };
    // A blue wave wallpaper, lighter or darker.
    let wall = |dark: bool| {
        let (a, b) = if dark { (col(0.14, 0.27, 0.62, 1.0), col(0.04, 0.07, 0.24, 1.0)) } else { (col(0.52, 0.72, 0.98, 1.0), col(0.17, 0.36, 0.88, 1.0)) };
        if let Some(br) = linear(rt, pt(p.left, p.top), pt(p.right, p.bottom), &[(0.0, a), (1.0, b)]) {
            rt.FillRectangle(p, &br);
        }
        brush.SetColor(&col(1.0, 1.0, 1.0, if dark { 0.10 } else { 0.22 }));
        rt.FillEllipse(&D2D1_ELLIPSE { point: pt(p.left + 0.15 * w, p.bottom + 0.05 * h), radiusX: 0.75 * w, radiusY: 0.42 * h }, brush);
    };
    with_clip(rt, &shape, || match kind {
        Pics::Appearance => {
            let scene = |dark: bool| {
                wall(dark);
                // The menu bar, then a window with its three lights.
                brush.SetColor(&if dark { col(0.0, 0.0, 0.0, 0.45) } else { col(1.0, 1.0, 1.0, 0.6) });
                rt.FillRectangle(&rf(p.left, p.top, p.right, p.top + 5.0 * s), brush);
                let win = rf(p.left + 0.30 * w, p.top + 0.36 * h, p.right - 0.08 * w, p.bottom - 0.10 * h);
                brush.SetColor(&col(0.0, 0.0, 0.0, 0.18));
                rt.FillRoundedRectangle(&rr(win.left, win.top + 1.0 * s, win.right, win.bottom + 1.0 * s, 3.5 * s), brush);
                brush.SetColor(&if dark { col(0.17, 0.17, 0.18, 1.0) } else { col(0.98, 0.98, 0.98, 1.0) });
                rt.FillRoundedRectangle(&rr(win.left, win.top, win.right, win.bottom, 3.5 * s), brush);
                brush.SetColor(&if dark { col(1.0, 1.0, 1.0, 0.10) } else { col(0.0, 0.0, 0.0, 0.06) });
                rt.FillRectangle(&rf(win.left + 3.0 * s, win.top + 9.0 * s, win.left + 0.30 * (win.right - win.left), win.bottom - 3.0 * s), brush);
                for (i, c) in [col(1.0, 0.37, 0.34, 1.0), col(1.0, 0.74, 0.18, 1.0), col(0.16, 0.79, 0.25, 1.0)].iter().enumerate() {
                    brush.SetColor(c);
                    let d = 1.5 * s;
                    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(win.left + 4.5 * s + i as f32 * 4.2 * s, win.top + 4.5 * s), radiusX: d, radiusY: d }, brush);
                }
            };
            scene(k == 1);
            if k == 2 {
                rt.PushAxisAlignedClip(&rf(p.left + w / 2.0, p.top, p.right, p.bottom), D2D1_ANTIALIAS_MODE_ALIASED);
                scene(true);
                rt.PopAxisAlignedClip();
            }
        }
        Pics::IconStyle => {
            wall(pal.dark || k == 1);
            let d = 28.0 * s;
            let (cx, cy) = ((p.left + p.right) / 2.0, (p.top + p.bottom) / 2.0);
            let Some(tile) = g.squircle(cx - d / 2.0, cy - d / 2.0, cx + d / 2.0, cy + d / 2.0, d * 0.225) else { return };
            let blue = col(0.22, 0.60, 1.0, 1.0);
            let glyph = match k {
                // Default: the app's own colours.
                0 => {
                    if let Some(br) = linear(rt, pt(cx, cy - d / 2.0), pt(cx, cy + d / 2.0), &[(0.0, col(0.40, 0.75, 1.0, 1.0)), (1.0, col(0.08, 0.42, 0.98, 1.0))]) {
                        rt.FillGeometry(&tile, &br, None);
                    }
                    col(1.0, 1.0, 1.0, 1.0)
                }
                // Dark: a dark tile, the symbol in colour.
                1 => {
                    brush.SetColor(&col(0.12, 0.12, 0.13, 1.0));
                    rt.FillGeometry(&tile, brush, None);
                    blue
                }
                // Clear: frosted glass, a white symbol.
                2 => {
                    brush.SetColor(&col(1.0, 1.0, 1.0, 0.30));
                    rt.FillGeometry(&tile, brush, None);
                    brush.SetColor(&col(1.0, 1.0, 1.0, 0.55));
                    rt.DrawGeometry(&tile, brush, 1.0 * s, None);
                    col(1.0, 1.0, 1.0, 0.95)
                }
                // Tinted: one colour from the accent, on a dark tile.
                _ => {
                    let a = pal.accent;
                    brush.SetColor(&col(a.r * 0.30, a.g * 0.30, a.b * 0.30, 1.0));
                    rt.FillGeometry(&tile, brush, None);
                    col(0.55 + a.r * 0.45, 0.55 + a.g * 0.45, 0.55 + a.b * 0.45, 1.0)
                }
            };
            brush.SetColor(&glyph);
            let mut buf = [0u16; 2];
            rt.DrawText('\u{E753}'.encode_utf16(&mut buf), icon, &rf(cx - d / 2.0, cy - d / 2.0, cx + d / 2.0, cy + d / 2.0), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
    });
}
