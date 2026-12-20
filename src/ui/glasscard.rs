//! The live preview card above the Liquid Glass slider (Settings > Appearance, macOS 27): a
//! picture with glass buttons over it (clear glass like the Dock, and a regular glass Search
//! field like menus and panels), drawn with the glass recipe DWM uses for the real
//! surfaces (`backdrop::face`: the colour matrix over the blurred backdrop, the edge band, the
//! fill), so moving the slider shows exactly what the Dock, menus and panels will do.
//!
//! The Settings window is opaque software Direct2D, so the backdrop is composited here on the
//! CPU from our own picture (Aroot's wallpaper art); Direct2D then adds the rim and the glyphs.
//! The plain picture is kept by size and theme (until Settings closes): a tint step recomposes
//! only the button areas; Settings keeps the result as a bitmap until the tint changes.

use std::cell::RefCell;

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

use crate::system::look::raster::{round_box, P};
use crate::ui::backdrop::{self, Look, BAND};

/// The glass controls on the picture (macOS 27's card: share, more, copy, and a Search field),
/// as (rect, corner radius) in pixels relative to the picture's top left.
pub fn buttons(w: f32, s: f32) -> [(D2D_RECT_F, f32); 4] {
    let d = 30.0 * s;
    let m = 10.0 * s;
    let gap = 8.0 * s;
    let r = |l: f32, t: f32, w: f32, h: f32| D2D_RECT_F { left: l, top: t, right: l + w, bottom: t + h };
    let search_w = (104.0 * s).min(w - 3.0 * (d + gap) - 2.0 * m).max(d);
    [
        (r(m, m, d, d), d / 2.0),
        (r(m + d + gap, m, d, d), d / 2.0),
        (r(m + 2.0 * (d + gap), m, d, d), d / 2.0),
        (r(w - m - search_w, m, search_w, d), d / 2.0),
    ]
}

/// The picture at one size, theme and scale: the plain picture with its rounded corners
/// (premultiplied BGRA, what lies outside the buttons), the colours and their blur.
struct Photo {
    key: (usize, usize, bool, u32, u32),
    base: Vec<[f32; 3]>,
    blurred: Vec<[f32; 3]>,
    plain: Vec<u8>,
}

/// What a composed card depends on: size, scale, theme, corner radius and the tint's fill.
pub type CardKey = (usize, usize, u32, bool, u32, u32);

thread_local! {
    static PHOTO: RefCell<Option<Photo>> = const { RefCell::new(None) };
}

/// The picture: the lower part of Aroot's wallpaper (where the waves are), and its blur (what
/// DWM's host backdrop hands the glass: the content behind, already blurred).
fn photo(w: usize, h: usize, dark: bool, s: f32, radius: f32) -> Photo {
    let full_h = h * 3 / 2;
    let art = crate::system::look::wallpaper::render(w, full_h, dark);
    let off = full_h - h;
    let base: Vec<[f32; 3]> = art[off * w..].iter().map(|p| [(p >> 16 & 0xFF) as f32 / 255.0, (p >> 8 & 0xFF) as f32 / 255.0, (p & 0xFF) as f32 / 255.0]).collect();
    let sigma = 6.0 * s;
    let ch = |k: usize| crate::system::look::raster::blur(&base.iter().map(|c| c[k]).collect::<Vec<_>>(), w, h, sigma);
    // Edges of the picture blur towards black in `blur`: renormalise by the blurred coverage.
    let ones = crate::system::look::raster::blur(&vec![1.0; w * h], w, h, sigma);
    let (r, g, b) = (ch(0), ch(1), ch(2));
    let blurred = (0..w * h).map(|i| [r[i] / ones[i].max(1e-3), g[i] / ones[i].max(1e-3), b[i] / ones[i].max(1e-3)]).collect();
    let mut plain = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            put(&mut plain, i, base[i], corner(x, y, w, h, radius));
        }
    }
    Photo { key: (w, h, dark, s.to_bits(), radius.to_bits()), base, blurred, plain }
}

fn col(c: [f32; 3]) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a: 1.0 }
}

/// The picture's own rounded corners: the coverage of pixel (x, y).
fn corner(x: usize, y: usize, w: usize, h: usize, radius: f32) -> f32 {
    let (cw, ch) = (w as f32 / 2.0, h as f32 / 2.0);
    (0.5 - round_box(P(x as f32 + 0.5, y as f32 + 0.5), P(cw, ch), P(cw, ch), radius)).clamp(0.0, 1.0)
}

/// Pixel `i` of `out`: colour `c` at coverage `a`, premultiplied BGRA.
fn put(out: &mut [u8], i: usize, c: [f32; 3], a: f32) {
    let o = i * 4;
    out[o] = (c[2] * a * 255.0).round() as u8;
    out[o + 1] = (c[1] * a * 255.0).round() as u8;
    out[o + 2] = (c[0] * a * 255.0).round() as u8;
    out[o + 3] = (a * 255.0).round() as u8;
}

/// What `compose` would draw now (the tint read from the glass recipe): equal keys, equal cards.
pub fn key(w: usize, h: usize, s: f32, dark: bool, radius: f32) -> CardKey {
    (w, h, s.to_bits(), dark, radius.to_bits(), backdrop::text_fill(false).to_bits())
}

/// The picture with the glass buttons composited at the current `glass_tint`, `w` x `h`
/// pixels, corners rounded by `radius`: premultiplied BGRA bytes for `ID2D1Bitmap`.
pub fn compose(w: usize, h: usize, s: f32, dark: bool, radius: f32) -> Vec<u8> {
    PHOTO.with(|p| {
        let mut p = p.borrow_mut();
        if p.as_ref().is_none_or(|ph| ph.key != (w, h, dark, s.to_bits(), radius.to_bits())) {
            *p = Some(photo(w, h, dark, s, radius));
        }
        let ph = p.as_ref().expect("photo just made");
        draw(ph, w, h, s, dark, radius)
    })
}

/// The picture and its blur are let go (System Settings closed).
pub fn release() {
    PHOTO.with(|p| p.borrow_mut().take());
}

fn draw(ph: &Photo, w: usize, h: usize, s: f32, dark: bool, radius: f32) -> Vec<u8> {
    // The round buttons are clear glass (as the Dock: the slider moves them all the way), the
    // Search field holds text, so it is regular glass (between the readable floor and Tinted).
    let looks = [backdrop::face(Look::Dock, dark), backdrop::face(Look::Regular, dark)];
    let shapes = buttons(w as f32, s);
    // Outside the buttons the picture is the same at every tint: only their areas are composed.
    let mut out = ph.plain.clone();
    for (r, _) in &shapes {
        let x0 = (r.left.floor() as isize - 1).clamp(0, w as isize) as usize;
        let x1 = (r.right.ceil() as isize + 1).clamp(0, w as isize) as usize;
        let y0 = (r.top.floor() as isize - 1).clamp(0, h as isize) as usize;
        let y1 = (r.bottom.ceil() as isize + 1).clamp(0, h as isize) as usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let i = y * w + x;
                let p = P(x as f32 + 0.5, y as f32 + 0.5);
                let mut c = ph.base[i];
                for (k, (r, rad)) in shapes.iter().enumerate() {
                    let fx = &looks[(k == 3) as usize];
                    let half = P((r.right - r.left) / 2.0, (r.bottom - r.top) / 2.0);
                    let d = round_box(p, P((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0), half, *rad);
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    if cov <= 0.0 {
                        continue;
                    }
                    // DWM's face: the matrix over the blurred backdrop, the edge band, the fill.
                    let b = ph.blurred[i];
                    let face = backdrop::apply_matrix(&fx.face, col(b));
                    let edge = backdrop::apply_matrix(&fx.edge, col(b));
                    let mut g = [face.r, face.g, face.b];
                    let inside = -d;
                    for (bw, a) in BAND {
                        if inside < bw * s {
                            g = [g[0] + (edge.r - g[0]) * a, g[1] + (edge.g - g[1]) * a, g[2] + (edge.b - g[2]) * a];
                        }
                    }
                    let fa = fx.fill.a;
                    g = [g[0] + (fx.fill.r - g[0]) * fa, g[1] + (fx.fill.g - g[1]) * fa, g[2] + (fx.fill.b - g[2]) * fa];
                    c = [c[0] + (g[0] - c[0]) * cov, c[1] + (g[1] - c[1]) * cov, c[2] + (g[2] - c[2]) * cov];
                }
                put(&mut out, i, c, corner(x, y, w, h, radius));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tinted glass is more opaque: the buttons' pixels move towards the fill colour.
    #[test]
    fn tint_changes_the_buttons() {
        let (w, h) = (240usize, 120usize);
        let at = |t: f32| {
            backdrop::set_tint(t);
            compose(w, h, 1.0, false, 8.0)
        };
        let clear = at(0.0);
        let tinted = at(1.0);
        backdrop::set_tint(0.25);
        let r = buttons(w as f32, 1.0)[0].0;
        let (cx, cy) = (((r.left + r.right) / 2.0) as usize, ((r.top + r.bottom) / 2.0) as usize);
        let o = (cy * w + cx) * 4;
        let lum = |p: &[u8]| p[o] as u32 + p[o + 1] as u32 + p[o + 2] as u32;
        assert!(lum(&tinted) > lum(&clear), "light glass gets whiter when tinted");
        // Outside the buttons nothing changes.
        let o2 = ((h - 20) * w + w / 2) * 4;
        assert_eq!(&clear[o2..o2 + 4], &tinted[o2..o2 + 4]);
    }
}
