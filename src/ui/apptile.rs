//! App icons on uniform tiles (macOS 26/27): every app icon sits on the same continuous-corner
//! squircle. A filled square icon ("full-bleed": its own background) is clipped to the shape; any
//! other icon is placed smaller, centred on a neutral tile, the way macOS shows icons that don't
//! follow its grid. A thin edge, a 1 px top highlight and a soft shadow give the Liquid Glass
//! light. Icon styles (config `icon_style`): Default, Dark, Clear (glassy tile, desaturated
//! icon), Tinted (monochrome icon in the accent colour on dark glass).
//!
//! Tiles are baked once per icon, size, style and theme (`bake`): drawing one is a single blit.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;

use crate::config::WidgetStyle;
use crate::ui::gfx::*;
use crate::ui::icons::Pixels;

/// Room around the icon cell in a baked tile for its shadow, as a share of the cell.
pub const MARGIN: f32 = 0.16;
/// The share of the cell left free on each side of the tile (the icon grid).
pub const INSET: f32 = 0.075;
/// A free-form icon on the neutral tile: its content box at this share of the tile.
const PLACED: f32 = 0.78;
/// Corner of the squircle as a share of its side (Apple's continuous-corner icon shape).
const CORNER: f32 = crate::ui::radii::ICON;

static STYLE: AtomicU8 = AtomicU8::new(0);
static UNIFORM: AtomicBool = AtomicBool::new(true);

/// Uniform icons on (config `squircle_icons`); off = Windows' icons as drawn.
pub fn set_uniform(on: bool) {
    UNIFORM.store(on, Ordering::Relaxed);
}

pub fn uniform() -> bool {
    UNIFORM.load(Ordering::Relaxed)
}

/// The icon style every tile follows (config `icon_style`).
pub fn set_style(st: WidgetStyle) {
    STYLE.store(WidgetStyle::ALL.iter().position(|x| *x == st).unwrap_or(0) as u8, Ordering::Relaxed);
}

pub fn style() -> WidgetStyle {
    WidgetStyle::ALL[(STYLE.load(Ordering::Relaxed) as usize).min(3)]
}

/// What a tile depends on besides the icon and its size.
#[derive(Clone, Copy)]
pub struct Look {
    pub dark: bool,
    pub style: WidgetStyle,
    pub accent: D2D1_COLOR_F,
    pub shadow: f32,
}

impl Look {
    pub fn new(pal: &Palette) -> Look {
        Look { dark: pal.dark, style: style(), accent: pal.accent, shadow: pal.shadow }
    }

    /// Changes whenever a baked tile would look different.
    pub fn key(&self) -> u64 {
        let st = WidgetStyle::ALL.iter().position(|x| *x == self.style).unwrap_or(0) as u64;
        let a = self.accent;
        let mut k = (self.dark as u64) | st << 1 | (self.shadow.to_bits() as u64) << 8;
        if self.style == WidgetStyle::Tinted {
            k ^= ((a.r * 255.0) as u64) << 40 | ((a.g * 255.0) as u64) << 48 | ((a.b * 255.0) as u64) << 56;
        }
        k
    }
}

/// Is this Spotlight / switcher source an app (gets a tile), not a document or folder?
pub fn is_app(src: &str) -> bool {
    let l = src.to_ascii_lowercase();
    l.starts_with("shell:appsfolder") || l.ends_with(".exe") || l.ends_with(".lnk") || l.ends_with(".appref-ms") || l.ends_with(".url")
}

/// The icon's pixels for the style: Clear = desaturated and lifted, Tinted = monochrome in the
/// accent colour. Default and Dark keep the icon's own colours (None).
pub fn restyle(px: &Pixels, look: &Look) -> Option<Pixels> {
    let tint = match look.style {
        WidgetStyle::Clear => None,
        WidgetStyle::Tinted => Some(look.accent),
        _ => return None,
    };
    let mut out = px.clone();
    for p in out.data.as_chunks_mut::<4>().0 {
        let a = p[3] as f32 / 255.0;
        if a <= 0.0 {
            continue;
        }
        // Premultiplied: luma of the straight colour.
        let (b, g, r) = (p[0] as f32 / 255.0 / a, p[1] as f32 / 255.0 / a, p[2] as f32 / 255.0 / a);
        let y = (0.2126 * r + 0.7152 * g + 0.0722 * b).clamp(0.0, 1.0);
        let (or, og, ob) = match tint {
            // Clear: a light grey glyph (dark parts stay a little darker), like glass icons.
            None => {
                let v = 0.62 + 0.38 * y;
                (v, v, v)
            }
            Some(c) => {
                // Shadows in the deep accent, highlights towards a light accent.
                let lo = (c.r * 0.55, c.g * 0.55, c.b * 0.55);
                let hi = (c.r + (1.0 - c.r) * 0.45, c.g + (1.0 - c.g) * 0.45, c.b + (1.0 - c.b) * 0.45);
                (lo.0 + (hi.0 - lo.0) * y, lo.1 + (hi.1 - lo.1) * y, lo.2 + (hi.2 - lo.2) * y)
            }
        };
        p[0] = (ob * a * 255.0).round().clamp(0.0, 255.0) as u8;
        p[1] = (og * a * 255.0).round().clamp(0.0, 255.0) as u8;
        p[2] = (or * a * 255.0).round().clamp(0.0, 255.0) as u8;
    }
    Some(out)
}

/// The whole pixels a filled square icon covers in a cell of `cell` px, from the cell's corner: all
/// of its shape, never a pixel less.
fn full_box(cell: f32) -> (f32, f32) {
    ((cell * INSET - 0.01).floor(), (cell * (1.0 - INSET) + 0.01).ceil())
}

/// How large the content (`w` x `h` px of a picture, its transparent border left out) is drawn in an
/// icon cell of `cell` px: whole pixels, so a picture of that very size isn't scaled again
/// (`icons::Fit`). `full`: a filled square; `tiled`: placed on the neutral tile. The longer side is
/// even or odd like the cell: a square icon then has the same room left and right.
pub fn content(cell: f32, (w, h): (f32, f32), full: bool, tiled: bool) -> (f32, f32) {
    if full {
        let (a, b) = full_box(cell);
        return (b - a, b - a);
    }
    let (side, odd) = (cell * (1.0 - 2.0 * INSET) * if tiled { PLACED } else { 1.0 }, cell.round() % 2.0);
    let side = (((side - odd) / 2.0).round() * 2.0 + odd).max(1.0);
    let k = side / w.max(h).max(1.0);
    ((w * k).round().max(1.0), (h * k).round().max(1.0))
}

/// Where `content` goes in a cell whose corner is at `at`: on whole pixels, centred.
pub fn place(at: f32, cell: f32, size: (f32, f32), full: bool, tiled: bool) -> D2D_RECT_F {
    let (w, h) = content(cell, size, full, tiled);
    let (l, t) = if full {
        (full_box(cell).0, full_box(cell).0)
    } else {
        (((cell - w) / 2.0).round(), ((cell - h) / 2.0).round())
    };
    rf(at + l, at + t, at + l + w, at + t + h)
}

/// Bake `px` as a tile for an icon cell of `cell` pixels. The bitmap is `cell + 2 * outset(cell)`
/// square (shadow room): draw it centred on the cell, scaled by `canvas / cell`.
pub fn bake(g: &Gfx, rt: &ID2D1RenderTarget, look: &Look, px: &Pixels, cell: f32) -> Option<ID2D1Bitmap> {
    let m = outset(cell);
    let canvas = cell + m * 2.0;
    unsafe {
        let brt = rt.CreateCompatibleRenderTarget(Some(&D2D_SIZE_F { width: canvas, height: canvas }), None, None, D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE).ok()?;
        let styled = restyle(px, look);
        let icon = crate::ui::icons::to_bitmap(&brt, styled.as_ref().unwrap_or(px))?;
        let (x0, y0, x1, y1) = px.bbox;
        let src = rf(x0 as f32, y0 as f32, x1 as f32, y1 as f32);
        let vis = cell * (1.0 - 2.0 * INSET);
        let c = m + cell / 2.0;
        let d = place(m, cell, (src.right - src.left, src.bottom - src.top), px.full, true);
        brt.BeginDraw();
        brt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
        draw(g, &brt, look, (&icon, src, d), px.full, rf(c - vis / 2.0, c - vis / 2.0, c + vis / 2.0, c + vis / 2.0));
        brt.EndDraw(None, None).ok()?;
        brt.GetBitmap().ok()
    }
}

/// Shadow room around a baked cell of `cell` pixels.
pub fn outset(cell: f32) -> f32 {
    (cell * MARGIN).ceil()
}

/// Where to draw a baked tile for an icon cell `r` (on screen `size` wide) baked at `cell` px.
pub fn dest(r: D2D_RECT_F, cell: f32) -> D2D_RECT_F {
    let k = outset(cell) / cell.max(1.0);
    let w = r.right - r.left;
    rf(r.left - w * k, r.top - w * k, r.right + w * k, r.bottom + w * k)
}

/// The neutral tile behind a free-form icon (and the glass of Clear / Tinted).
fn tile_stops(look: &Look) -> [(f32, D2D1_COLOR_F); 2] {
    let hex = |v: u32, a: f32| col(((v >> 16) & 255) as f32 / 255.0, ((v >> 8) & 255) as f32 / 255.0, (v & 255) as f32 / 255.0, a);
    match look.style {
        WidgetStyle::Dark => [(0.0, hex(0x3A3A3C, 1.0)), (1.0, hex(0x2C2C2E, 1.0))],
        WidgetStyle::Clear if look.dark => [(0.0, col(1.0, 1.0, 1.0, 0.20)), (1.0, col(1.0, 1.0, 1.0, 0.08))],
        WidgetStyle::Clear => [(0.0, col(1.0, 1.0, 1.0, 0.62)), (1.0, col(1.0, 1.0, 1.0, 0.36))],
        WidgetStyle::Tinted => [(0.0, col(0.17, 0.17, 0.19, 0.86)), (1.0, col(0.09, 0.09, 0.10, 0.90))],
        WidgetStyle::Default if look.dark => [(0.0, hex(0x3A3A3C, 1.0)), (1.0, hex(0x2C2C2E, 1.0))],
        WidgetStyle::Default => [(0.0, hex(0xFFFFFF, 1.0)), (1.0, hex(0xF2F2F7, 1.0))],
    }
}

/// Draw `src` of the icon at `d`. An icon fitted for this cell (`icons::Fit`) is copied pixel by
/// pixel; near 1:1 linear is the sharpest; a real shrink (pixels loaded for something else) uses
/// high-quality cubic so its edges don't alias. Runs once per bake, never per frame.
pub unsafe fn blit(rt: &ID2D1RenderTarget, icon: &ID2D1Bitmap, d: D2D_RECT_F, a: f32, src: D2D_RECT_F) {
    use windows::core::Interface;
    let k = (d.right - d.left) / (src.right - src.left).max(1.0);
    match rt.cast::<ID2D1DeviceContext>() {
        Ok(dc) if k < 0.75 => dc.DrawBitmap(icon, Some(&d), a, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, Some(&src), None),
        _ => rt.DrawBitmap(icon, Some(&d), a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, Some(&src)),
    }
}

/// Draw one tile with its squircle at `r` (already inside the icon grid): `src` of `icon` goes to `d`.
unsafe fn draw(g: &Gfx, rt: &ID2D1RenderTarget, look: &Look, (icon, src, d): (&ID2D1Bitmap, D2D_RECT_F, D2D_RECT_F), full: bool, r: D2D_RECT_F) {
    let vis = r.right - r.left;
    let px1 = (vis / 56.0).max(0.75);
    let radius = vis * CORNER;
    let Ok(brush) = rt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, 0.0), None) else { return };
    let glassy = matches!(look.style, WidgetStyle::Clear | WidgetStyle::Tinted);
    // Soft drop shadow (lighter under glass tiles: there is less to cast it).
    let sh = if glassy { 0.35 } else { 0.6 } * look.shadow;
    soft_shadow(rt, &brush, rf(r.left + vis * 0.03, r.top + vis * 0.05, r.right - vis * 0.03, r.bottom), radius, px1 * 0.8, sh, vis * 0.02);
    let Some(geom) = g.squircle(r.left, r.top, r.right, r.bottom, radius) else { return };
    // The tile: always for free-form icons and glass styles; under a full-bleed icon only
    // where it would show through (Clear / Tinted draw the icon translucent).
    if !full || glassy {
        if let Some(fill) = linear(rt, pt(0.0, r.top), pt(0.0, r.bottom), &tile_stops(look)) {
            rt.FillGeometry(&geom, &fill, None);
        }
    }
    with_clip(rt, &geom, || {
        if full {
            let a = match look.style {
                WidgetStyle::Clear => 0.5,
                WidgetStyle::Tinted => 0.85,
                _ => 1.0,
            };
            blit(rt, icon, d, a, src);
            if look.style == WidgetStyle::Dark {
                // Dark: the icon's own background dimmed towards the dark tile.
                brush.SetColor(&col(0.0, 0.0, 0.0, 0.28));
                rt.FillGeometry(&geom, &brush, None);
            }
        } else {
            // A faint contact shadow under the glyph, so a white icon still reads on the tile.
            brush.SetColor(&col(0.0, 0.0, 0.0, if look.dark || glassy { 0.18 } else { 0.10 }));
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            let dy = vis * 0.012;
            rt.FillOpacityMask(icon, &brush, D2D1_OPACITY_MASK_CONTENT_GRAPHICS, Some(&rf(d.left, d.top + dy, d.right, d.bottom + dy)), Some(&src));
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            blit(rt, icon, d, 1.0, src);
        }
    });
    // Thin edge: separates a white tile from a light backdrop, a dark one from a dark backdrop.
    brush.SetColor(&if look.dark || matches!(look.style, WidgetStyle::Dark | WidgetStyle::Tinted) { col(1.0, 1.0, 1.0, 0.12) } else { col(0.0, 0.0, 0.0, 0.10) });
    rt.DrawGeometry(&geom, &brush, px1 * 0.75, None);
    // Liquid Glass light: a 1 px highlight along the inside of the top edge, fading down.
    let i = px1 * 0.5;
    if let Some(inner) = g.squircle(r.left + i, r.top + i, r.right - i, r.bottom - i, radius - i) {
        let top = if glassy { 0.50 } else { 0.35 };
        if let Some(hl) = linear(
            rt,
            pt(0.0, r.top),
            pt(0.0, r.bottom),
            &[(0.0, col(1.0, 1.0, 1.0, top)), (0.22, col(1.0, 1.0, 1.0, 0.0)), (0.8, col(1.0, 1.0, 1.0, 0.0)), (1.0, col(1.0, 1.0, 1.0, top * 0.3))],
        ) {
            rt.DrawGeometry(&inner, &hl, px1, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A checkerboard fitted for the cell is on the tile pixel by pixel: nothing scaled it again.
    #[test]
    fn a_fitted_icon_is_copied_not_scaled() {
        let g = Gfx::new().unwrap();
        let s = Surface::new(&g, 8, 8).unwrap();
        let rt: ID2D1RenderTarget = (*s.rt).clone();
        let look = Look { dark: true, style: WidgetStyle::Default, accent: col(0.0, 0.5, 1.0, 1.0), shadow: 0.3 };
        for cell in [57.0f32, 96.0, 168.0] {
            let (w, h) = content(cell, (10.0, 10.0), false, true);
            let (w, h) = (w as u32, h as u32);
            let data = (0..w * h).flat_map(|i| if (i % w + i / w).is_multiple_of(2) { [255u8; 4] } else { [0, 0, 0, 255] }).collect();
            let px = Pixels { w, h, data, bbox: (0, 0, w, h), full: false };
            let tile = bake(&g, &rt, &look, &px, cell).unwrap();
            let side = cell + 2.0 * outset(cell);
            let out = Surface::new(&g, side as i32, side as i32).unwrap();
            unsafe {
                out.rt.BeginDraw();
                out.rt.DrawBitmap(&tile, None, 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
                out.rt.EndDraw(None, None).unwrap();
            }
            let (got, d) = (out.pixels(), place(outset(cell), cell, (w as f32, h as f32), false, true));
            for y in 0..h {
                for x in 0..w {
                    let p = got[((d.top as u32 + y) * side as u32 + d.left as u32 + x) as usize] & 0xff;
                    let want = if (x + y).is_multiple_of(2) { 255 } else { 0 };
                    assert!(p.abs_diff(want) <= 1, "cell {cell}: {p} at {x},{y}");
                }
            }
        }
    }

    #[test]
    fn a_square_icon_is_centred_on_whole_pixels() {
        for cell in 16..400 {
            for tiled in [false, true] {
                let cell = cell as f32;
                let d = place(0.0, cell, (256.0, 256.0), false, tiled);
                assert_eq!((d.left, d.top), (cell - d.right, cell - d.bottom), "{cell}");
                assert_eq!(d.left.fract(), 0.0);
                // And it stays that size when it is fitted already.
                assert_eq!(content(cell, (d.right - d.left, d.bottom - d.top), false, tiled), (d.right - d.left, d.bottom - d.top));
            }
        }
    }

    #[test]
    fn a_filled_square_covers_its_whole_shape() {
        for cell in 16..400 {
            let cell = cell as f32;
            let d = place(0.0, cell, (256.0, 250.0), true, true);
            assert!(d.left <= cell * INSET + 0.02 && d.right >= cell * (1.0 - INSET) - 0.02, "{cell}");
            assert!(d.right - d.left <= cell * (1.0 - 2.0 * INSET) + 2.1);
        }
    }
}
