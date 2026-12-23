//! The switcher panel: regular glass, the row of app icons, the selected app in a rounded
//! highlight with its name under the row (or the picked window's title).

use std::collections::HashMap;

use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows_numerics::Matrix3x2;

use super::model::Geo;
use crate::ui::apptile;
use crate::ui::gfx::*;
use crate::ui::icons::{Fit, Pixels};

pub(super) struct Fonts {
    pub name: IDWriteTextFormat,
}

impl Fonts {
    pub fn new(g: &Gfx, s: f32) -> Result<Fonts> {
        // macOS: the name under the selected icon, 13 pt, a touch heavier than body text.
        let name = g.text_format_scaled(13.0 * s, s, DWRITE_FONT_WEIGHT_MEDIUM)?;
        unsafe {
            name.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
        }
        Ok(Fonts { name })
    }
}

/// An app icon on the panel's render target, for a cell of `cell` pixels. One bitmap: at 200 %
/// it is a quarter of a megabyte.
pub(super) enum Icon {
    /// Baked on its uniform tile (`apptile`).
    Tile(ID2D1Bitmap, f32),
    /// As the app drew it: the bitmap, its content box (transparent padding left out) and whether
    /// it is a filled square.
    Plain(ID2D1Bitmap, D2D_RECT_F, bool),
}

impl Icon {
    /// What to ask the icon loader for.
    pub fn fit(squircle: bool) -> Fit {
        if squircle {
            Fit::Tile
        } else {
            Fit::Grid
        }
    }

    /// `cell`: the icon cell in pixels; `squircle`: on the uniform tile.
    pub fn new(g: &Gfx, rt: &ID2D1RenderTarget, pal: &Palette, px: &Pixels, cell: f32, squircle: bool) -> Option<Icon> {
        if squircle {
            return apptile::bake(g, rt, &apptile::Look::new(pal), px, cell).map(|b| Icon::Tile(b, cell));
        }
        let (x0, y0, x1, y1) = px.bbox;
        Some(Icon::Plain(crate::ui::icons::to_bitmap(rt, px)?, rf(x0 as f32, y0 as f32, x1 as f32, y1 as f32), px.full))
    }
}

/// The share of the icon square the Dock leaves free on each side (its icon grid, like macOS).
const ICON_INSET: f32 = apptile::INSET;

/// One frame of the panel.
pub(super) struct Scene<'a> {
    pub geo: Geo,
    pub s: f32,
    /// Shadow room around the panel (pixels): the panel's top-left in the surface.
    pub margin: f32,
    pub sel: usize,
    /// Icon sources, one per app (shown ones).
    pub icons: &'a [String],
    /// The text under the selected app.
    pub label: &'a str,
    /// Hidden apps (minimized by H): drawn a little faded, like macOS.
    pub hidden: &'a [bool],
}

/// The highlight behind the selected icon.
fn highlight(pal: &Palette) -> D2D1_COLOR_F {
    if pal.hc {
        with_a(pal.accent, 0.45)
    } else if pal.dark {
        col(1.0, 1.0, 1.0, 0.17)
    } else {
        col(0.0, 0.0, 0.0, 0.10)
    }
}

/// Draw the panel into `rt` (cleared first). `bitmaps` holds the icons by (source, px).
pub(super) unsafe fn panel(g: &Gfx, rt: &ID2D1RenderTarget, fonts: &Fonts, pal: &Palette, sc: &Scene, bitmaps: &HashMap<(String, i32), Option<Icon>>) {
    let geo = &sc.geo;
    let s = sc.s;
    rt.SetTransform(&Matrix3x2::translation(sc.margin, sc.margin));
    let body = rf(0.0, 0.0, geo.w, geo.h);
    draw_glass(g, rt, body, geo.radius, s, pal, pal.text_glass(true), true);
    let Ok(brush) = rt.CreateSolidColorBrush(&pal.text, None) else {
        rt.SetTransform(&Matrix3x2::identity());
        return;
    };
    // The selection.
    if sc.sel < geo.n {
        let (l, t, r, b) = geo.cell_rect(sc.sel);
        brush.SetColor(&highlight(pal));
        rt.FillRoundedRectangle(&rr(l, t, r, b, geo.hl_r), &brush);
        if pal.hc {
            brush.SetColor(&pal.text);
            rt.DrawRoundedRectangle(&rr(l + 0.5, t + 0.5, r - 0.5, b - 0.5, geo.hl_r), &brush, 1.0, None);
        }
    }
    // The icons.
    let px = geo.icon as i32;
    for i in 0..geo.n {
        let (l, t, _, _) = geo.cell_rect(i);
        let ir = rf(l + geo.pad, t + geo.pad, l + geo.pad + geo.icon, t + geo.pad + geo.icon);
        let faded = sc.hidden.get(i).copied().unwrap_or(false);
        let src = sc.icons.get(i).cloned().unwrap_or_default();
        match bitmaps.get(&(src, px)) {
            Some(Some(icon)) => draw_icon(g, rt, &brush, pal, icon, ir, if faded { 0.5 } else { 1.0 }),
            _ => placeholder(rt, &brush, pal, ir, s),
        }
    }
    // The name under the selected icon, centred on it, kept inside the panel.
    if !sc.label.is_empty() && sc.sel < geo.n {
        let (l, _, r, _) = geo.cell_rect(sc.sel);
        let side = geo.side;
        let max_w = (geo.w - 2.0 * side).max(10.0 * s);
        let text = fit_text(g, &fonts.name, sc.label, max_w);
        let tw = g.measure(&fonts.name, &text).ceil() + 2.0 * s;
        let cx = (l + r) / 2.0;
        let left = (cx - tw / 2.0).clamp(side, (geo.w - side - tw).max(side));
        let top = geo.label_top(s);
        brush.SetColor(&pal.text);
        let v: Vec<u16> = text.encode_utf16().collect();
        rt.DrawText(&v, &fonts.name, &rf(left, top, left + tw, top + super::model::LABEL_H * s), &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
    }
    rt.SetTransform(&Matrix3x2::identity());
}

/// An icon the Dock's way, drawn straight into the panel: inside the icon grid, its content
/// box fitted (so a padded icon is as big as a full-bleed one), a filled square in the
/// squircle with a soft shadow, a free-form icon with a faint shadow under its silhouette.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_icon(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, icon: &Icon, r: D2D_RECT_F, opacity: f32) {
    let (bmp, src, full) = match icon {
        // Uniform icons: the baked tile (the Dock's look), one blit.
        Icon::Tile(tile, cell) => {
            rt.DrawBitmap(tile, Some(&apptile::dest(r, *cell)), opacity, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            return;
        }
        Icon::Plain(bmp, src, full) => (bmp, src, *full),
    };
    let tile = r.right - r.left;
    let vis = tile * (1.0 - 2.0 * ICON_INSET);
    let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
    // (On whole pixels: the loader fitted the picture for it.)
    let at = apptile::place(0.0, tile, (src.right - src.left, src.bottom - src.top), full, false);
    let dest = rf(r.left + at.left, r.top + at.top, r.left + at.right, r.top + at.bottom);
    let shadow = 0.55 * pal.shadow * opacity;
    if full {
        let (l, t, rr_, b) = (cx - vis / 2.0, cy - vis / 2.0, cx + vis / 2.0, cy + vis / 2.0);
        let radius = crate::ui::radii::icon(vis);
        let px1 = (tile / 64.0).max(0.75);
        soft_shadow(rt, brush, rf(l + vis * 0.03, t + vis * 0.05, rr_ - vis * 0.03, b), radius, px1 * 0.8, shadow, vis * 0.02);
        if let Some(geom) = g.squircle(l, t, rr_, b, vis * 0.04) {
            with_clip(rt, &geom, || {
                rt.DrawBitmap(bmp, Some(&dest), opacity, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, Some(src));
            });
        }
    } else {
        // A faint shadow under the silhouette (two soft offsets; the Dock bakes thirteen).
        brush.SetColor(&col(0.0, 0.0, 0.0, 0.10 * shadow));
        let dy = tile * 0.022;
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        for (ox, oy) in [(0.0, dy), (0.0, dy * 1.8)] {
            rt.FillOpacityMask(bmp, brush, D2D1_OPACITY_MASK_CONTENT_GRAPHICS, Some(&rf(dest.left + ox, dest.top + oy, dest.right + ox, dest.bottom + oy)), Some(src));
        }
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        rt.DrawBitmap(bmp, Some(&dest), opacity, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, Some(src));
    }
}

/// An app without an icon (yet): a rounded tile with a window glyph.
unsafe fn placeholder(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, r: D2D_RECT_F, s: f32) {
    let w = r.right - r.left;
    let i = w * 0.08;
    brush.SetColor(&if pal.dark { col(1.0, 1.0, 1.0, 0.16) } else { col(0.0, 0.0, 0.0, 0.10) });
    rt.FillRoundedRectangle(&rr(r.left + i, r.top + i, r.right - i, r.bottom - i, w * 0.22), brush);
    brush.SetColor(&pal.text2);
    let k = w * 0.24;
    let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
    rt.DrawRoundedRectangle(&rr(cx - k, cy - k * 0.8, cx + k, cy + k * 0.8, w * 0.05), brush, (w * 0.04).max(s), None);
}
