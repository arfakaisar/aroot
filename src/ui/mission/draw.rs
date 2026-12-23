//! The overlay's own layer: the tint over the blurred wallpaper, the desktop strip at the top,
//! the selection rim and the title capsule under the selected window. The windows themselves are
//! DWM thumbnails composed above this layer. Off-screen renders also draw stand-ins for them.

use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;

use super::expose;
use super::layout::Rect;
use super::strip::{Tile, View, LABEL_H};
use crate::ui::gfx::*;

/// Desktop tiles: corner radius, and the outline of the one in use (DIP).
const TILE_RADIUS: f32 = 6.0;
const OUTLINE: f32 = 2.0;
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
    /// App Exposé: the app's name.
    app: IDWriteTextFormat,
}

impl Fonts {
    /// For DPI scale `s` and text size `z`.
    pub fn new(g: &Gfx, s: f32, z: f32) -> Result<Fonts> {
        let label = g.text_format_scaled(13.0 * s * z, s, DWRITE_FONT_WEIGHT_MEDIUM)?;
        let title = g.text_format_scaled(13.0 * s * z, s, DWRITE_FONT_WEIGHT_MEDIUM)?;
        let empty = g.text_format_scaled(22.0 * s * z, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        let app = g.text_format_scaled(17.0 * s * z, s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        unsafe {
            for f in [&label, &title, &empty] {
                f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            }
        }
        Ok(Fonts { label, title, empty, app })
    }
}

/// The layer's colours. A contrast theme gets its own: an opaque background, full-strength text,
/// borders instead of shadows.
pub(super) struct Look {
    /// Over the backdrop.
    veil: D2D1_COLOR_F,
    text: D2D1_COLOR_F,
    accent: D2D1_COLOR_F,
    on_accent: D2D1_COLOR_F,
    /// The title capsule and messages.
    capsule: D2D1_COLOR_F,
    capsule_line: D2D1_COLOR_F,
    /// A desktop without a picture; a window on a tile and its edge; the + and ×.
    plate: D2D1_COLOR_F,
    win: D2D1_COLOR_F,
    win_line: D2D1_COLOR_F,
    button: D2D1_COLOR_F,
    close: D2D1_COLOR_F,
    on_close: D2D1_COLOR_F,
    hc: bool,
}

impl Look {
    /// `tint` = black over the backdrop (alpha).
    pub fn new(p: &Palette, tint: f32) -> Look {
        if p.hc {
            return Look {
                veil: with_a(p.glass, 1.0),
                text: p.text,
                accent: p.accent,
                on_accent: p.on_accent,
                capsule: with_a(p.glass, 1.0),
                capsule_line: p.text,
                plate: p.card,
                win: with_a(p.glass, 1.0),
                win_line: p.text,
                button: p.card,
                close: with_a(p.glass, 1.0),
                on_close: p.text,
                hc: true,
            };
        }
        let white = |a: f32| col(1.0, 1.0, 1.0, a);
        Look {
            veil: col(0.0, 0.0, 0.0, tint),
            text: white(1.0),
            accent: p.accent,
            on_accent: p.on_accent,
            capsule: col(0.08, 0.08, 0.09, 0.72),
            capsule_line: white(0.10),
            plate: if p.dark { col(0.24, 0.25, 0.29, 1.0) } else { col(0.78, 0.81, 0.87, 1.0) },
            win: if p.dark { col(0.17, 0.17, 0.19, 1.0) } else { col(0.97, 0.97, 0.98, 1.0) },
            win_line: if p.dark { white(0.38) } else { col(0.0, 0.0, 0.0, 0.32) },
            button: white(if p.dark { 0.16 } else { 0.28 }),
            close: if p.dark { col(0.34, 0.34, 0.36, 1.0) } else { col(0.95, 0.95, 0.96, 1.0) },
            on_close: if p.dark { white(0.95) } else { col(0.0, 0.0, 0.0, 0.75) },
            hc: false,
        }
    }
}

/// The selected window: its slot, corner radius (pixels) and title.
pub(super) struct Hot<'a> {
    pub slot: Rect,
    pub radius: f32,
    pub title: &'a str,
}

/// The top of the layer.
pub(super) enum Head<'a> {
    None,
    /// Mission Control: the desktops.
    Strip(View<'a>),
    /// App Exposé: the app, and a message.
    App { name: &'a str, icon: Option<&'a expose::Icon>, note: Option<&'a str> },
}

/// What the layer shows (pixels; `s` = DPI scale x text size).
pub(super) struct Scene<'a> {
    pub w: f32,
    pub h: f32,
    pub s: f32,
    pub look: Look,
    pub head: Head<'a>,
    /// While Mission Control and App Exposé change places.
    pub head_opacity: f32,
    /// The hairline above the minimized windows (left, right, y) and its opacity.
    pub line: Option<((f32, f32, f32), f32)>,
    /// No window to show.
    pub empty: bool,
    pub hot: Option<Hot<'a>>,
    /// Off-screen renders: drawn over what is already there at this opacity (live: 1, the
    /// window's own alpha fades it).
    pub opacity: f32,
    pub clear: bool,
}

unsafe fn text(rt: &ID2D1RenderTarget, fmt: &IDWriteTextFormat, s: &str, r: D2D_RECT_F, b: &ID2D1SolidColorBrush) {
    let v: Vec<u16> = s.encode_utf16().collect();
    rt.DrawText(&v, fmt, &r, b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
}

/// Text with a faint shadow, so it reads over any wallpaper (a contrast theme: plain and solid).
unsafe fn text_on_backdrop(rt: &ID2D1RenderTarget, look: &Look, fmt: &IDWriteTextFormat, s: &str, r: D2D_RECT_F, b: &ID2D1SolidColorBrush, (alpha, px): (f32, f32)) {
    if !look.hc {
        b.SetColor(&col(0.0, 0.0, 0.0, 0.35 * alpha));
        text(rt, fmt, s, rf(r.left, r.top + px, r.right, r.bottom + px), b);
    }
    b.SetColor(&with_a(look.text, if look.hc { 1.0 } else { alpha }));
    text(rt, fmt, s, r, b);
}

/// A line of text in a dark capsule, centred at `cx`, its top at `y`, at most `max_w` wide.
unsafe fn capsule(g: &Gfx, rt: &ID2D1RenderTarget, f: &Fonts, sc: &Scene, b: &ID2D1SolidColorBrush, s: &str, (cx, y, max_w): (f32, f32, f32)) {
    let (u, look) = (sc.s, &sc.look);
    let pad = CAPSULE_PAD * u;
    let line = fit_text(g, &f.title, s, (max_w.min(sc.w - 32.0 * u) - 2.0 * pad).max(20.0 * u));
    if line.is_empty() {
        return;
    }
    let cw = (g.measure(&f.title, &line) + 2.0 * pad).ceil();
    let ch = (CAPSULE_H * u).round();
    let x = clampf(cx - cw / 2.0, 16.0 * u, sc.w - 16.0 * u - cw).round();
    let y = clampf(y, 0.0, sc.h - ch - 4.0 * u).round();
    b.SetColor(&look.capsule);
    rt.FillRoundedRectangle(&rr(x, y, x + cw, y + ch, ch / 2.0), b);
    b.SetColor(&look.capsule_line);
    rt.DrawRoundedRectangle(&rr(x + 0.5, y + 0.5, x + cw - 0.5, y + ch - 0.5, ch / 2.0), b, 1.0, None);
    b.SetColor(&with_a(look.text, if look.hc { 1.0 } else { 0.95 }));
    text(rt, &f.title, &line, rf(x, y, x + cw, y + ch), b);
}

/// Two strokes across `r`: a + or, turned, a ×.
unsafe fn cross(rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush, r: &Rect, arm: f32, w: f32, turned: bool) {
    let (x, y) = (r.cx(), r.cy());
    let d = if turned { arm * std::f32::consts::FRAC_1_SQRT_2 } else { 0.0 };
    let lines = if turned { [(-d, -d, d, d), (-d, d, d, -d)] } else { [(-arm, 0.0, arm, 0.0), (0.0, -arm, 0.0, arm)] };
    for (x0, y0, x1, y1) in lines {
        rt.DrawLine(pt(x + x0, y + y0), pt(x + x1, y + y1), b, w, None);
    }
}

/// One desktop: its wallpaper (or a plain plate) with its windows, its name under it.
unsafe fn tile(g: &Gfx, rt: &ID2D1RenderTarget, f: &Fonts, sc: &Scene, b: &ID2D1SolidColorBrush, t: &Tile) {
    let (s, look) = (sc.s, &sc.look);
    let r = &t.rect;
    // (Many desktops: small tiles, small corners.)
    let rad = (TILE_RADIUS * s).min(r.h() * 0.12);
    let shape = rr(r.l, r.t, r.r, r.b, rad);
    if !look.hc {
        soft_shadow(rt, b, rf(r.l, r.t, r.r, r.b), rad, s, 0.5, 1.5 * s);
    }
    b.SetColor(&look.plate);
    rt.FillRoundedRectangle(&shape, b);
    if let Some(clip) = g.rounded(rf(r.l, r.t, r.r, r.b), rad) {
        with_clip(rt, &clip, || {
            if let Some(p) = t.pic.filter(|_| !look.hc) {
                rt.DrawBitmap(p, Some(&rf(r.l, r.t, r.r, r.b)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            }
            for w in &t.wins {
                let k = rr(w.l.round() + 0.5, w.t.round() + 0.5, (w.r.round() - 0.5).max(w.l + 2.0), (w.b.round() - 0.5).max(w.t + 2.0), 2.0 * s);
                b.SetColor(&look.win);
                rt.FillRoundedRectangle(&k, b);
                b.SetColor(&look.win_line);
                rt.DrawRoundedRectangle(&k, b, 1.0, None);
            }
        });
    }
    // In use: a light outline on its edge. Chosen: the accent rim the windows get, outside it.
    if t.current {
        let w = OUTLINE * s;
        b.SetColor(&with_a(look.text, if look.hc { 1.0 } else { 0.95 }));
        rt.DrawRoundedRectangle(&rr(r.l - w / 2.0, r.t - w / 2.0, r.r + w / 2.0, r.b + w / 2.0, rad + w / 2.0), b, w, None);
    } else if look.hc {
        b.SetColor(&look.text);
        rt.DrawRoundedRectangle(&shape, b, 1.0, None);
    }
    if t.chosen {
        let w = RIM_W * s;
        let d = if t.current { OUTLINE * s + w / 2.0 } else { w / 2.0 };
        b.SetColor(&look.accent);
        rt.DrawRoundedRectangle(&rr(r.l - d, r.t - d, r.r + d, r.b + d, rad + d), b, w, None);
    }
    let name = fit_text(g, &f.label, &t.label, r.w().max(24.0 * s));
    let lr = rf(r.l - 20.0 * s, r.b + 4.0 * s, r.r + 20.0 * s, r.b + (4.0 + LABEL_H) * s);
    text_on_backdrop(rt, look, &f.label, &name, lr, b, (if t.current || t.chosen { 1.0 } else { 0.78 }, s.max(1.0)));
    if let Some((c, hot)) = &t.close {
        let rc = c.w() / 2.0;
        let e = D2D1_ELLIPSE { point: pt(c.cx(), c.cy()), radiusX: rc, radiusY: rc };
        if !look.hc {
            b.SetColor(&col(0.0, 0.0, 0.0, 0.30));
            rt.FillEllipse(&D2D1_ELLIPSE { point: pt(c.cx(), c.cy() + s), radiusX: rc + 0.5 * s, radiusY: rc + 0.5 * s }, b);
        }
        b.SetColor(if *hot { &look.accent } else { &look.close });
        rt.FillEllipse(&e, b);
        let ink = if *hot { look.on_accent } else { look.on_close };
        b.SetColor(&ink);
        if look.hc {
            rt.DrawEllipse(&e, b, 1.0, None);
        }
        cross(rt, b, c, rc * 0.5, (1.5 * s).min(rc * 0.25), true);
    }
}

/// The app's icon and name, centred together.
unsafe fn app_head(g: &Gfx, rt: &ID2D1RenderTarget, f: &Fonts, sc: &Scene, b: &ID2D1SolidColorBrush, name: &str, icon: Option<&expose::Icon>) {
    let (s, look) = (sc.s, &sc.look);
    let (cell, gap) = ((expose::ICON * s).round(), 10.0 * s);
    let line = fit_text(g, &f.app, name, (sc.w - 160.0 * s - cell - gap).max(40.0 * s));
    let tw = g.measure(&f.app, &line).ceil();
    // The name keeps its place while the icon is on its way.
    let x = ((sc.w - cell - gap - tw) / 2.0).round();
    let cy = (expose::HEAD_H * s * 0.54).round();
    if let Some(i) = icon {
        let r = rf(x, (cy - cell / 2.0).round(), x + cell, (cy - cell / 2.0).round() + cell);
        match &i.src {
            None => rt.DrawBitmap(&i.bmp, Some(&crate::ui::apptile::dest(r, i.cell)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None),
            // (As drawn by the app: fitted into the cell with its own shape.)
            Some(p) => {
                let k = (cell * 0.92 / (p.right - p.left).max(p.bottom - p.top).max(1.0)).min(4.0);
                let (w, h) = ((p.right - p.left) * k / 2.0, (p.bottom - p.top) * k / 2.0);
                let c = r.left + cell / 2.0;
                rt.DrawBitmap(&i.bmp, Some(&rf(c - w, cy - h, c + w, cy + h)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, Some(p));
            }
        }
    }
    let l = x + cell + gap;
    text_on_backdrop(rt, look, &f.app, &line, rf(l, cy - 20.0 * s, l + tw + 4.0 * s, cy + 20.0 * s), b, (0.96, s.max(1.0)));
}

/// What `f` draws in `r` at one common opacity.
unsafe fn faded(rt: &ID2D1RenderTarget, r: D2D_RECT_F, opacity: f32, f: impl FnOnce()) {
    if opacity >= 0.999 {
        return f();
    }
    let params = D2D1_LAYER_PARAMETERS {
        contentBounds: r,
        geometricMask: std::mem::ManuallyDrop::new(None),
        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: windows_numerics::Matrix3x2::identity(),
        opacity: opacity.max(0.0),
        opacityBrush: std::mem::ManuallyDrop::new(None),
        layerOptions: D2D1_LAYER_OPTIONS_NONE,
    };
    rt.PushLayer(&params, None);
    f();
    rt.PopLayer();
}

unsafe fn strip(g: &Gfx, rt: &ID2D1RenderTarget, f: &Fonts, sc: &Scene, b: &ID2D1SolidColorBrush, v: &View) {
    let (s, look) = (sc.s, &sc.look);
    for t in &v.tiles {
        tile(g, rt, f, sc, b, t);
    }
    // One desktop: only its name. A message takes the name's place, or the line under the tiles.
    if let Some(t) = v.title.as_ref().filter(|_| v.note.is_none()) {
        text_on_backdrop(rt, look, &f.label, t, rf(0.0, 0.0, sc.w, v.h), b, (0.86 * sc.opacity, s.max(1.0)));
    }
    if let Some((r, hot)) = &v.add {
        let shape = rr(r.l, r.t, r.r, r.b, 9.0 * s);
        b.SetColor(if *hot { &look.accent } else { &look.button });
        rt.FillRoundedRectangle(&shape, b);
        let ink = if *hot { look.on_accent } else { look.text };
        b.SetColor(&ink);
        if look.hc {
            rt.DrawRoundedRectangle(&shape, b, 1.0, None);
        }
        cross(rt, b, r, 8.0 * s, 2.0 * s, false);
    }
    if let Some(n) = v.note {
        let y = if v.tiles.is_empty() { (v.h - CAPSULE_H * s) / 2.0 } else { v.h };
        capsule(g, rt, f, sc, b, n, (sc.w / 2.0, y, sc.w));
    }
}

/// The part of a layer (`w` x `h` pixels) where the rim and the title of a window at `slot` go.
pub(super) fn hot_area(slot: &Rect, s: f32, (w, h): (i32, i32)) -> windows::Win32::Foundation::RECT {
    let ring = slot.inflate((RIM_GAP + RIM_W) * s + 2.0);
    // The capsule, wherever `capsule` puts it: as wide as it may get, kept off the edges.
    let half = (slot.w() + 160.0 * s) / 2.0;
    let edge = 16.0 * s;
    let l = (slot.cx() - half).min(w as f32 - edge - 2.0 * half);
    let r = (slot.cx() + half).max(edge + 2.0 * half);
    let b = slot.b + (CAPSULE_GAP + CAPSULE_H) * s;
    let t = h as f32 - (CAPSULE_H + 4.0) * s;
    let c = |v: f32, max: i32| (v as i32).clamp(0, max);
    windows::Win32::Foundation::RECT { left: c(ring.l.min(l) - 2.0, w), top: c(ring.t.min(t.min(slot.b)) - 2.0, h), right: c(ring.r.max(r) + 3.0, w), bottom: c(ring.b.max(b) + 3.0, h) }
}

/// Draw the layer (the target is cleared first).
pub(super) unsafe fn overlay(g: &Gfx, rt: &ID2D1RenderTarget, f: &Fonts, sc: &Scene) {
    let s = sc.s;
    let k = sc.opacity;
    let look = &sc.look;
    let Ok(b) = rt.CreateSolidColorBrush(&with_a(look.veil, look.veil.a * k), None) else { return };
    if sc.clear {
        // (Premultiplied.)
        let v = &look.veil;
        rt.Clear(Some(&col(v.r * v.a, v.g * v.a, v.b * v.a, v.a)));
    } else {
        rt.FillRectangle(&rf(0.0, 0.0, sc.w, sc.h), &b);
    }
    let top = rf(0.0, 0.0, sc.w, sc.h * 0.5);
    match &sc.head {
        Head::Strip(v) => faded(rt, top, sc.head_opacity, || strip(g, rt, f, sc, &b, v)),
        Head::App { name, icon, note } => faded(rt, top, sc.head_opacity, || {
            // A message takes the name's place: below it the windows would cover it.
            match note {
                Some(n) => capsule(g, rt, f, sc, &b, n, (sc.w / 2.0, (expose::HEAD_H * 0.54 - CAPSULE_H / 2.0) * s, sc.w)),
                None => app_head(g, rt, f, sc, &b, name, *icon),
            }
        }),
        Head::None => {}
    }
    if let Some(((l, r, y), a)) = sc.line {
        // Fading out at both ends.
        let c = with_a(look.text, if look.hc { a } else { 0.26 * a * k });
        let w = if look.hc { 1.0 } else { s.max(1.0).round() };
        let ends = if look.hc { 1.0 } else { 0.0 };
        if let Some(br) = linear(rt, pt(l, y), pt(r, y), &[(0.0, with_a(c, c.a * ends)), (0.12, c), (0.88, c), (1.0, with_a(c, c.a * ends))]) {
            rt.FillRectangle(&rf(l, y, r, y + w), &br);
        }
    }
    if sc.empty {
        let cy = sc.h * 0.45;
        text_on_backdrop(rt, look, &f.empty, "No Available Windows", rf(0.0, cy - 20.0 * s, sc.w, cy + 20.0 * s), &b, (0.72 * k, s.max(1.0)));
    }
    let Some(hot) = &sc.hot else { return };
    // The selection: an accent rim just outside the window, following its corners.
    let d = (RIM_GAP + RIM_W / 2.0) * s;
    let r = hot.slot.inflate(d);
    b.SetColor(&look.accent);
    rt.DrawRoundedRectangle(&rr(r.l, r.t, r.r, r.b, hot.radius + d), &b, RIM_W * s, None);
    // Its title in a dark capsule under it.
    capsule(g, rt, f, sc, &b, hot.title, (hot.slot.cx(), hot.slot.b + CAPSULE_GAP * s, hot.slot.w() + 160.0 * s));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::spaces::{Desktop, Snapshot};
    use crate::ui::mission::strip::{Hit, State, Strip};

    const W: i32 = 1200;
    const H: i32 = 700;

    /// The layer with the window at `hot` chosen, as pixels; `part` = drawn over what is there.
    fn draw(g: &Gfx, surf: &mut Surface, hot: Option<Rect>, hover: Option<Hit>, part: Option<windows::Win32::Foundation::RECT>) -> Vec<u32> {
        let us = 1.25;
        let f = Fonts::new(g, us, 1.0).unwrap();
        let pal = Palette::new(true, 0.25, crate::config::Accent::Auto);
        let snap = Snapshot { list: (0..3).map(|i| Desktop { id: [i + 1; 16], name: String::new(), wallpaper: None }).collect(), current: Some(1) };
        let st = Strip::new(3, W as f32, W as f32 / H as f32, us);
        let view = State { strip: &st, snap: &snap, can: true, hover, aim: None, zone: false, note: None }.view(|_| None, |_| Vec::new());
        let sc = Scene {
            w: W as f32,
            h: H as f32,
            s: us,
            look: Look::new(&pal, 0.3),
            head: Head::Strip(view),
            head_opacity: 1.0,
            line: None,
            empty: false,
            hot: hot.map(|slot| Hot { slot, radius: 6.0, title: "A window with a title that is a good deal longer than the window is wide" }),
            opacity: 1.0,
            clear: true,
        };
        surf.bind(part);
        unsafe {
            surf.rt.BeginDraw();
            overlay(g, &surf.rt, &f, &sc);
            surf.rt.EndDraw(None, None).unwrap();
        }
        read_dib(W, H, |dc| { surf.blit(dc); true }, |px| px.to_vec()).unwrap()
    }

    /// Only the parts around the old and the new choice are drawn when it changes: what comes out
    /// must be the same as drawing everything.
    #[test]
    fn drawing_a_part_is_enough() {
        let g = Gfx::new().unwrap();
        let mut a = Surface::new(&g, W, H).unwrap();
        let mut b = Surface::new(&g, W, H).unwrap();
        let slots = [Rect::new(110.0, 240.0, 330.0, 380.0), Rect::new(480.0, 250.0, 980.0, 560.0), Rect::new(1010.0, 520.0, 1190.0, 640.0), Rect::new(4.0, 600.0, 90.0, 690.0)];
        let plain = draw(&g, &mut b, None, None, None);
        for s in slots {
            let area = hot_area(&s, 1.25, (W, H));
            draw(&g, &mut a, None, None, None);
            let part = draw(&g, &mut a, Some(s), None, Some(area));
            assert!(part == draw(&g, &mut b, Some(s), None, None), "{s:?} appears");
            assert!(part != plain);
            assert!(draw(&g, &mut a, None, None, Some(area)) == plain, "{s:?} goes");
        }
    }
}
