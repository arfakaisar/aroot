//! The overlay's own layer: the tint over the blurred wallpaper, the "Desktop" label at the top,
//! the selection rim and the title capsule under the selected window. The windows themselves are
//! DWM thumbnails composed above this layer. Off-screen renders also draw stand-ins for them.

use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;

use super::layout::Rect;
use crate::ui::gfx::*;

/// Height of the top strip with the "Desktop" label (DIP).
pub(super) const STRIP_H: f32 = 56.0;
/// Selection rim: width and its distance from the window (DIP).
const RIM_W: f32 = 3.5;
const RIM_GAP: f32 = 2.0;
/// Title capsule: height, distance below the window, side padding (DIP).
pub(super) const CAPSULE_H: f32 = 24.0;
pub(super) const CAPSULE_GAP: f32 = 10.0;
const CAPSULE_PAD: f32 = 12.0;

pub(super) struct Fonts {
    label: IDWriteTextFormat,
    title: IDWriteTextFormat,
    empty: IDWriteTextFormat,
}

impl Fonts {
    pub fn new(g: &Gfx, s: f32) -> Result<Fonts> {
        let label = g.text_format_scaled(13.0 * s, s, DWRITE_FONT_WEIGHT_MEDIUM)?;
        let title = g.text_format_scaled(13.0 * s, s, DWRITE_FONT_WEIGHT_MEDIUM)?;
        let empty = g.text_format_scaled(22.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        unsafe {
            for f in [&label, &title, &empty] {
                f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            }
        }
        Ok(Fonts { label, title, empty })
    }
}

/// The selected window: its slot, corner radius (pixels) and title.
pub(super) struct Hot<'a> {
    pub slot: Rect,
    pub radius: f32,
    pub title: &'a str,
}

/// What the layer shows (pixels; `s` = DPI scale).
pub(super) struct Scene<'a> {
    pub w: f32,
    pub h: f32,
    pub s: f32,
    /// Black over the backdrop (alpha).
    pub tint: f32,
    /// No window to show.
    pub empty: bool,
    pub hot: Option<Hot<'a>>,
    pub accent: D2D1_COLOR_F,
    /// Off-screen renders: drawn over what is already there at this opacity (live: 1, the
    /// window's own alpha fades it).
    pub opacity: f32,
    pub clear: bool,
}

unsafe fn text(rt: &ID2D1RenderTarget, fmt: &IDWriteTextFormat, s: &str, r: D2D_RECT_F, b: &ID2D1SolidColorBrush) {
    let v: Vec<u16> = s.encode_utf16().collect();
    rt.DrawText(&v, fmt, &r, b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
}

/// Text with a faint shadow, so it reads over any wallpaper.
unsafe fn text_on_backdrop(rt: &ID2D1RenderTarget, fmt: &IDWriteTextFormat, s: &str, r: D2D_RECT_F, b: &ID2D1SolidColorBrush, alpha: f32, px: f32) {
    b.SetColor(&col(0.0, 0.0, 0.0, 0.35 * alpha));
    text(rt, fmt, s, rf(r.left, r.top + px, r.right, r.bottom + px), b);
    b.SetColor(&col(1.0, 1.0, 1.0, alpha));
    text(rt, fmt, s, r, b);
}

/// Draw the layer (the target is cleared first).
pub(super) unsafe fn overlay(g: &Gfx, rt: &ID2D1RenderTarget, f: &Fonts, sc: &Scene) {
    let s = sc.s;
    let k = sc.opacity;
    let Ok(b) = rt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, sc.tint * k), None) else { return };
    if sc.clear {
        rt.Clear(Some(&col(0.0, 0.0, 0.0, sc.tint)));
    } else {
        rt.FillRectangle(&rf(0.0, 0.0, sc.w, sc.h), &b);
    }
    // One desktop: its name where macOS lists its Spaces (nothing to switch to).
    text_on_backdrop(rt, &f.label, "Desktop", rf(0.0, 0.0, sc.w, STRIP_H * s), &b, 0.86 * k, s.max(1.0));
    if sc.empty {
        let cy = sc.h * 0.45;
        text_on_backdrop(rt, &f.empty, "No Available Windows", rf(0.0, cy - 20.0 * s, sc.w, cy + 20.0 * s), &b, 0.72 * k, s.max(1.0));
    }
    let Some(hot) = &sc.hot else { return };
    // The selection: an accent rim just outside the window, following its corners.
    let d = (RIM_GAP + RIM_W / 2.0) * s;
    let r = hot.slot.inflate(d);
    b.SetColor(&sc.accent);
    rt.DrawRoundedRectangle(&rr(r.l, r.t, r.r, r.b, hot.radius + d), &b, RIM_W * s, None);
    // Its title in a dark capsule under it.
    let pad = CAPSULE_PAD * s;
    let max_w = (hot.slot.w() + 160.0 * s).min(sc.w - 32.0 * s) - 2.0 * pad;
    let title = fit_text(g, &f.title, hot.title, max_w.max(20.0 * s));
    if title.is_empty() {
        return;
    }
    let cw = (g.measure(&f.title, &title) + 2.0 * pad).ceil();
    let ch = (CAPSULE_H * s).round();
    let x = clampf(hot.slot.cx() - cw / 2.0, 16.0 * s, sc.w - 16.0 * s - cw).round();
    let y = clampf(hot.slot.b + CAPSULE_GAP * s, 0.0, sc.h - ch - 4.0 * s).round();
    b.SetColor(&col(0.08, 0.08, 0.09, 0.72));
    rt.FillRoundedRectangle(&rr(x, y, x + cw, y + ch, ch / 2.0), &b);
    b.SetColor(&col(1.0, 1.0, 1.0, 0.10));
    rt.DrawRoundedRectangle(&rr(x + 0.5, y + 0.5, x + cw - 0.5, y + ch - 0.5, ch / 2.0), &b, 1.0, None);
    b.SetColor(&col(1.0, 1.0, 1.0, 0.95));
    text(rt, &f.title, &title, rf(x, y, x + cw, y + ch), &b);
}

/// A stand-in for a window (off-screen renders: DWM thumbnails can't be drawn there): a light
/// window with a title bar, its title and its app's name; `k` varies the colour.
#[cfg(aroot_dev)]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn stand_in(g: &Gfx, rt: &ID2D1RenderTarget, r: Rect, radius: f32, title: &str, app: &str, s: f32, k: usize, alpha: f32) {
    let Ok(b) = rt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, 1.0), None) else { return };
    if alpha > 0.99 {
        soft_shadow(rt, &b, rf(r.l, r.t, r.r, r.b), radius, s, 0.8, 2.0 * s);
    }
    const TINTS: [(f32, f32, f32); 6] = [(0.96, 0.96, 0.97), (0.16, 0.17, 0.20), (0.93, 0.95, 0.99), (0.12, 0.13, 0.15), (0.98, 0.96, 0.92), (0.95, 0.97, 0.95)];
    let (cr, cg, cb) = TINTS[k % TINTS.len()];
    let dark = cr < 0.5;
    b.SetColor(&col(cr, cg, cb, alpha));
    rt.FillRoundedRectangle(&rr(r.l, r.t, r.r, r.b, radius), &b);
    let bar = (r.h() * 0.075).clamp(6.0, 34.0 * s);
    let shade = if dark { 0.06 } else { -0.05 };
    b.SetColor(&col(cr + shade, cg + shade, cb + shade, alpha));
    rt.FillRoundedRectangle(&rr(r.l, r.t, r.r, r.t + bar, radius), &b);
    rt.FillRectangle(&rf(r.l, r.t + bar * 0.5, r.r, r.t + bar), &b);
    let fg = if dark { col(1.0, 1.0, 1.0, 0.85 * alpha) } else { col(0.0, 0.0, 0.0, 0.75 * alpha) };
    // Title in the bar, the app's name large in the middle.
    let px = (bar * 0.45).clamp(5.0, 13.0 * s);
    if let Ok(fmt) = g.text_format(px, DWRITE_FONT_WEIGHT_NORMAL) {
        let t = fit_text(g, &fmt, title, r.w() - bar * 2.0);
        b.SetColor(&fg);
        text(rt, &fmt, &t, rf(r.l + bar * 0.6, r.t, r.r - bar * 0.6, r.t + bar), &b);
    }
    let big = (r.h() * 0.11).clamp(7.0, 40.0 * s);
    if let Ok(fmt) = g.text_format(big, DWRITE_FONT_WEIGHT_SEMI_BOLD) {
        let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let t = fit_text(g, &fmt, app, r.w() - 16.0 * s);
        b.SetColor(&with_a(fg, fg.a * 0.6));
        text(rt, &fmt, &t, rf(r.l, r.cy() - big, r.r, r.cy() + big), &b);
    }
}
