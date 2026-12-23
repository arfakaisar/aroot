//! The small desktop at the top of the welcome window: one or two displays with a menu bar, a
//! window, the Dock and the Windows taskbar, looked at by a camera that travels from step to
//! step. Drawn in scene units (the main display is `MAIN_W` × `MAIN_H`); nothing is loaded.

use windows_numerics::Matrix3x2;

use super::*;

pub(super) const MAIN_W: f32 = 360.0;
const MAIN_H: f32 = 206.0;
/// The second display, to the right, both standing on the same line.
const SECOND: (f32, f32, f32, f32) = (388.0, 50.0, 250.0, 156.0);
const RADIUS: f32 = 7.0;
const DOCK_GAP: f32 = 4.0;
/// The Windows taskbar's height.
const TASKBAR: f32 = 12.0;

/// The Dock's apps: symbol, colours (top, bottom).
const APPS: [(char, u32, u32); 9] = [
    ('\u{E8B7}', 0x6EC3FF, 0x1C7DF2),
    ('\u{E774}', 0x5AD8E6, 0x0F8FC4),
    ('\u{E715}', 0x5EB2FF, 0x1766EA),
    ('\u{E8BD}', 0x7BE77E, 0x22B34A),
    ('\u{E787}', 0xFF8E86, 0xE8403A),
    ('\u{E8B9}', 0xFFC061, 0xF0607C),
    ('\u{E8D6}', 0xFF7A92, 0xE8274F),
    ('\u{E713}', 0xB4B9C2, 0x6B717C),
    ('\u{E74D}', 0xDDE2EA, 0xA4ACB8),
];

/// The badges of the last step, in the options' order: symbol, colours when on.
const BADGES: [(char, u32, u32); 3] = [('\u{E7E8}', 0x6FE08A, 0x1FA64B), ('\u{E765}', 0x7FA9FF, 0x3D5BF0), ('\u{EA8F}', 0xFF9C8F, 0xEE3F3B)];

/// Where the camera looks in `step` (scene point in the middle) and its zoom (DIP per unit).
pub(super) fn camera(step: usize, two: bool) -> (f32, f32, f32) {
    match step {
        1 => (MAIN_W * 0.5, MAIN_H - 58.0, 1.72),
        2 if two => ((SECOND.0 + SECOND.2) * 0.5, MAIN_H * 0.5, 0.97),
        3 => (MAIN_W * 0.5, MAIN_H * 0.5, 1.6),
        _ => (MAIN_W * 0.5, MAIN_H * 0.5, 1.10),
    }
}

/// The small Dock's icon for the real `icon_size` (DIP).
pub(super) fn icon(size: f32) -> f32 {
    9.0 + (size.clamp(32.0, 96.0) - 32.0) / 64.0 * 15.0
}

fn hex(c: u32, a: f32) -> D2D1_COLOR_F {
    col(((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0, a)
}

fn mix(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    let t = t.clamp(0.0, 1.0);
    let m = |x: f32, y: f32| x + (y - x) * t;
    col(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b), m(a.a, b.a))
}

/// `m` with its origin moved to (x, y) and scaled by `k`.
fn placed(m: &Matrix3x2, x: f32, y: f32, k: f32) -> Matrix3x2 {
    Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: x, M32: y } * *m
}

type Rt = ID2D1RenderTarget;
type Br = ID2D1SolidColorBrush;

impl Win {
    /// The scene into `r` (window px).
    pub(super) unsafe fn draw_stage(&self, rt: &Rt, b: &Br, r: &D2D_RECT_F) {
        let a = &self.a;
        let dark = a.dark.x;
        let mut base = Matrix3x2::identity();
        rt.GetTransform(&mut base);
        // Behind the displays: a quiet wash with a little of the accent.
        let top = mix(col(0.93, 0.95, 0.99, 1.0), col(0.115, 0.12, 0.165, 1.0), dark);
        let low = mix(mix(col(0.80, 0.86, 0.96, 1.0), self.pal.accent, 0.10), mix(col(0.17, 0.13, 0.25, 1.0), self.pal.accent, 0.12), dark);
        if let Some(br) = linear(rt, pt(r.left, r.top), pt(r.right, r.bottom), &[(0.0, top), (1.0, low)]) {
            rt.FillRectangle(r, &br);
        }
        let z = a.zoom.x * self.s;
        let cam = placed(&base, (r.left + r.right) / 2.0 - a.x.x * z, (r.top + r.bottom) / 2.0 - a.y.x * z, z);
        if self.c.displays > 1 {
            self.draw_display(rt, b, &placed(&cam, SECOND.0, SECOND.1, 1.0), (SECOND.2, SECOND.3), false);
        }
        self.draw_display(rt, b, &cam, (MAIN_W, MAIN_H), true);
        rt.SetTransform(&base);
        if a.perm.x > 0.004 {
            self.draw_badges(rt, b, &base, r);
        }
    }

    unsafe fn draw_display(&self, rt: &Rt, b: &Br, m: &Matrix3x2, (w, h): (f32, f32), main: bool) {
        let a = &self.a;
        let dark = a.dark.x;
        rt.SetTransform(m);
        // The display: a soft shadow, a thin black frame, the picture.
        soft_shadow(rt, b, rf(-3.0, -3.0, w + 3.0, h + 3.0), RADIUS + 3.0, 1.0, 0.9, 4.0);
        fill(rt, b, rf(-3.5, -3.5, w + 3.5, h + 3.5), RADIUS + 3.5, col(0.03, 0.03, 0.04, 1.0));
        b.SetColor(&col(1.0, 1.0, 1.0, 0.16));
        rt.DrawRoundedRectangle(&rr(-3.2, -3.2, w + 3.2, h + 3.2, RADIUS + 3.2), b, 0.5, None);
        let Ok(shape) = self.g.d2d.CreateRoundedRectangleGeometry(&rr(0.0, 0.0, w, h, RADIUS)) else { return };
        with_clip(rt, &shape, || {
            draw_wallpaper(rt, b, w, h, dark);
            let face = |v: f32| mix(col(v, v, v, 1.0), col(0.165, 0.165, 0.175, 1.0), dark);
            if main {
                // Two windows; the front one comes over the Dock when the step shows that.
                self.draw_window(rt, b, rf(206.0, 44.0, 322.0, 122.0), face(0.95), false);
                let dy = a.cover.x * 46.0;
                self.draw_window(rt, b, rf(58.0, 32.0 + dy, 238.0, 140.0 + dy), face(1.0), true);
            } else {
                self.draw_window(rt, b, rf(52.0, 34.0, 196.0, 116.0), face(1.0), false);
            }
            // The Windows taskbar sits below everything of ours.
            let tb = a.taskbar.x.clamp(0.0, 1.0);
            if tb > 0.004 {
                draw_taskbar(rt, b, w, h + TASKBAR * (1.0 - tb), dark);
            }
            let bar = if main { 1.0 } else { a.bar2.x };
            if bar > 0.004 {
                self.draw_bar(rt, b, m, w, (bar - 1.0) * (a.bar_h.x + 1.0));
            }
            // To the other display it leaves by the bottom edge, then comes up there (as the
            // real one does).
            let here = if main { 1.0 - a.side.x } else { a.side.x };
            let gone = a.away.x.max(1.0 - (here * 2.0 - 1.0).clamp(0.0, 1.0));
            if gone < 0.995 {
                self.draw_dock(rt, b, m, (w, h - TASKBAR * tb), gone, main);
            }
        });
        rt.SetTransform(m);
    }

    /// A symbol in the middle of (cx, cy), `size` units high.
    #[allow(clippy::too_many_arguments)]
    unsafe fn sign(&self, rt: &Rt, b: &Br, m: &Matrix3x2, glyph: char, (cx, cy): (f32, f32), size: f32, c: D2D1_COLOR_F) {
        // One format for every size: the symbol is scaled, so it doesn't jump while it grows.
        let Ok(f) = self.g.icon_format_shared(32.0) else { return };
        b.SetColor(&c);
        rt.SetTransform(&placed(m, cx, cy, size / 32.0));
        let mut buf = [0u16; 2];
        rt.DrawText(glyph.encode_utf16(&mut buf), &f, &rf(-32.0, -32.0, 32.0, 32.0), b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        rt.SetTransform(m);
    }

    /// An app tile: a squircle with its colours and symbol, `a` = opacity.
    #[allow(clippy::too_many_arguments)]
    unsafe fn tile(&self, rt: &Rt, b: &Br, m: &Matrix3x2, (cx, cy): (f32, f32), d: f32, app: (char, u32, u32), a: f32) {
        let r = d / 2.0;
        let Some(shape) = self.g.squircle(cx - r, cy - r, cx + r, cy + r, d * crate::ui::radii::ICON) else { return };
        if let Some(br) = linear(rt, pt(cx, cy - r), pt(cx, cy + r), &[(0.0, hex(app.1, a)), (1.0, hex(app.2, a))]) {
            rt.FillGeometry(&shape, &br, None);
        }
        b.SetColor(&col(1.0, 1.0, 1.0, 0.28 * a));
        rt.DrawGeometry(&shape, b, d * 0.025, None);
        self.sign(rt, b, m, app.0, (cx, cy), d * 0.54, col(1.0, 1.0, 1.0, a));
    }

    unsafe fn draw_window(&self, rt: &Rt, b: &Br, r: D2D_RECT_F, face: D2D1_COLOR_F, front: bool) {
        let ink = mix(col(0.0, 0.0, 0.0, 1.0), col(1.0, 1.0, 1.0, 1.0), self.a.dark.x);
        soft_shadow(rt, b, r, 6.0, 0.8, if front { 0.8 } else { 0.5 }, 3.0);
        fill(rt, b, r, 6.0, face);
        b.SetColor(&with_a(ink, 0.12));
        rt.DrawRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, 6.0), b, 0.4, None);
        for (i, c) in [0xFF5F57, 0xFEBC2E, 0x28C840].into_iter().enumerate() {
            b.SetColor(&if front { hex(c, 1.0) } else { with_a(ink, 0.16) });
            rt.FillEllipse(&D2D1_ELLIPSE { point: pt(r.left + 7.5 + i as f32 * 5.6, r.top + 7.5), radiusX: 1.9, radiusY: 1.9 }, b);
        }
        if !front {
            for (k, len) in [0.82, 0.70, 0.76, 0.46].into_iter().enumerate() {
                let y = r.top + 18.0 + k as f32 * 9.0;
                fill(rt, b, rf(r.left + 9.0, y, r.left + (r.right - r.left) * len, y + 3.0), 1.5, with_a(ink, 0.10));
            }
            return;
        }
        let side = r.left + (r.right - r.left) * 0.30;
        b.SetColor(&with_a(ink, 0.08));
        rt.FillRectangle(&rf(side, r.top + 0.5, side + 0.5, r.bottom - 0.5), b);
        // The sidebar, its selected row in the accent colour.
        for (k, len) in [22.0, 26.0, 18.0, 24.0, 20.0].into_iter().enumerate() {
            let y = r.top + 17.0 + k as f32 * 12.0;
            let mut c = with_a(ink, 0.22);
            if k == 1 {
                fill(rt, b, rf(r.left + 5.0, y - 3.2, side - 4.0, y + 6.4), 2.6, self.pal.accent);
                c = self.pal.on_accent;
            }
            b.SetColor(&c);
            rt.FillEllipse(&D2D1_ELLIPSE { point: pt(r.left + 11.0, y + 1.6), radiusX: 1.9, radiusY: 1.9 }, b);
            fill(rt, b, rf(r.left + 16.0, y, r.left + 16.0 + len, y + 3.2), 1.6, c);
        }
        // Content: a heading, a picture, text, and a button in the accent colour.
        let x = side + 9.0;
        fill(rt, b, rf(x, r.top + 11.0, x + 46.0, r.top + 16.0), 2.5, with_a(ink, 0.55));
        let p = rf(x, r.top + 23.0, r.right - 9.0, r.top + 60.0);
        let white = col(1.0, 1.0, 1.0, 1.0);
        let wash = linear(rt, pt(p.left, p.top), pt(p.right, p.bottom), &[(0.0, mix(self.pal.accent, white, 0.55)), (1.0, self.pal.accent)]);
        if let (Ok(shape), Some(br)) = (self.g.d2d.CreateRoundedRectangleGeometry(&rr(p.left, p.top, p.right, p.bottom, 4.0)), wash) {
            with_clip(rt, &shape, || {
                rt.FillRectangle(&p, &br);
                b.SetColor(&with_a(white, 0.25));
                rt.FillEllipse(&D2D1_ELLIPSE { point: pt(p.left + 24.0, p.bottom + 6.0), radiusX: 46.0, radiusY: 24.0 }, b);
                b.SetColor(&with_a(white, 0.8));
                rt.FillEllipse(&D2D1_ELLIPSE { point: pt(p.right - 16.0, p.top + 11.0), radiusX: 5.0, radiusY: 5.0 }, b);
            });
        }
        for (k, len) in [92.0, 64.0].into_iter().enumerate() {
            let y = p.bottom + 7.0 + k as f32 * 7.0;
            fill(rt, b, rf(x, y, x + len, y + 3.0), 1.5, with_a(ink, 0.14));
        }
        fill(rt, b, rf(r.right - 37.0, r.bottom - 15.0, r.right - 9.0, r.bottom - 6.0), 4.5, self.pal.accent);
    }

    /// A menu bar at `y` over a display `w` wide.
    unsafe fn draw_bar(&self, rt: &Rt, b: &Br, m: &Matrix3x2, w: f32, y: f32) {
        let a = &self.a;
        let h = a.bar_h.x;
        let tint = 0.30 + 0.5 * a.glass.x;
        b.SetColor(&mix(col(1.0, 1.0, 1.0, tint), col(0.06, 0.06, 0.09, tint), a.dark.x));
        rt.FillRectangle(&rf(0.0, y, w, y + h), b);
        let ink = mix(col(0.02, 0.03, 0.08, 0.86), col(1.0, 1.0, 1.0, 0.92), a.dark.x);
        let cy = y + h / 2.0;
        let k = h / 8.0;
        b.SetColor(&ink);
        rt.FillEllipse(&D2D1_ELLIPSE { point: pt(8.0, cy), radiusX: 1.9 * k, radiusY: 1.9 * k }, b);
        // The app's name, then its menus.
        let mut x = 15.0;
        for (i, len) in [17.0, 9.0, 10.0, 11.0, 8.0].into_iter().enumerate() {
            let (t, o) = if i == 0 { (1.5 * k, 1.0) } else { (1.1 * k, 0.72) };
            fill(rt, b, rf(x, cy - t, x + len * k, cy + t), t, with_a(ink, ink.a * o));
            x += len * k + 5.0;
        }
        // From the right: the clock, the battery (with its percentage), Wi-Fi.
        let mut x = w - 7.0;
        fill(rt, b, rf(x - 24.0 * k, cy - 1.2 * k, x, cy + 1.2 * k), 1.2 * k, ink);
        x -= 24.0 * k + 6.0;
        if self.c.battery {
            b.SetColor(&with_a(ink, ink.a * 0.55));
            rt.DrawRoundedRectangle(&rr(x - 8.4 * k, cy - 2.0 * k, x - 0.6, cy + 2.0 * k, 1.1 * k), b, 0.5, None);
            fill(rt, b, rf(x - 7.7 * k, cy - 1.3 * k, x - 2.6 * k, cy + 1.3 * k), 0.6 * k, ink);
            x -= 8.4 * k + 2.0;
            let p = a.pct.x.clamp(0.0, 1.0);
            if p > 0.004 {
                fill(rt, b, rf(x - 9.0 * k * p, cy - 1.1 * k, x, cy + 1.1 * k), 1.1 * k, with_a(ink, ink.a * p));
                x -= (9.0 * k + 2.0) * p;
            }
            x -= 3.0;
        }
        self.sign(rt, b, m, '\u{E701}', (x - 2.6 * k, cy), 5.2 * k, ink);
    }

    /// The Dock at the bottom of a display `w` wide (`floor`: above the taskbar), `gone` of the
    /// way down.
    unsafe fn draw_dock(&self, rt: &Rt, b: &Br, m: &Matrix3x2, (w, floor): (f32, f32), gone: f32, main: bool) {
        let a = &self.a;
        let dark = a.dark.x;
        // (Smaller on the smaller display, as the real one at its scale.)
        let d = a.icon.x * if main { 1.0 } else { 0.85 };
        let (gap, pad) = (d * 0.14, d * 0.20);
        let amp = if main { a.wave.x.clamp(0.0, 1.0) } else { 0.0 };
        let n = APPS.len() as f32;
        let left = w / 2.0 - (n * d + (n - 1.0) * gap) / 2.0;
        // The wave of the real one: a raised cosine around the pointer.
        let scale = |i: usize| {
            let c = left + i as f32 * (d + gap) + d / 2.0;
            let k = ((c - a.wave_x.x).abs() / (d * 2.6)).min(1.0);
            let e = (k * std::f32::consts::FRAC_PI_2).cos();
            1.0 + (a.mag.x - 1.0) * e * e * amp
        };
        let total: f32 = (0..APPS.len()).map(|i| scale(i) * d).sum::<f32>() + (n - 1.0) * gap;
        let h = d + 2.0 * pad;
        let y = floor - DOCK_GAP - h + gone * (h + DOCK_GAP + 6.0);
        let plate = rf(w / 2.0 - total / 2.0 - pad * 1.4, y, w / 2.0 + total / 2.0 + pad * 1.4, y + h);
        let rad = h * crate::ui::radii::DOCK_PLATE;
        soft_shadow(rt, b, plate, rad, 0.7, 0.45, 2.0);
        fill(rt, b, plate, rad, mix(col(1.0, 1.0, 1.0, 0.26 + 0.52 * a.glass.x), col(0.10, 0.10, 0.13, 0.30 + 0.52 * a.glass.x), dark));
        b.SetColor(&col(1.0, 1.0, 1.0, 0.5 - 0.28 * dark));
        rt.DrawRoundedRectangle(&rr(plate.left + 0.3, plate.top + 0.3, plate.right - 0.3, plate.bottom - 0.3, rad), b, 0.5, None);
        let mut x = w / 2.0 - total / 2.0;
        for (i, app) in APPS.iter().enumerate() {
            let k = scale(i) * d;
            self.tile(rt, b, m, (x + k / 2.0, y + pad + d - k / 2.0), k, *app, 1.0);
            x += k + gap;
        }
        if amp > 0.02 {
            self.draw_pointer(rt, b, a.wave_x.x, y + pad + d * 0.45, amp);
        }
    }

    unsafe fn draw_pointer(&self, rt: &Rt, b: &Br, x: f32, y: f32, a: f32) {
        let p: Vec<(f32, f32)> = [(0.0, 0.0), (0.0, 9.2), (2.1, 7.2), (3.6, 10.6), (5.2, 9.9), (3.7, 6.6), (6.6, 6.6)].iter().map(|(px, py)| (x + px, y + py)).collect();
        if let Some(g) = path_from_points(&self.g.d2d, &[p]) {
            b.SetColor(&col(0.0, 0.0, 0.0, a));
            rt.FillGeometry(&g, b, None);
            b.SetColor(&col(1.0, 1.0, 1.0, a));
            rt.DrawGeometry(&g, b, 0.7, None);
        }
    }

    /// The last step: the desktop steps back, and what Aroot may do stands in front of it. A
    /// badge is grey until its option is on.
    unsafe fn draw_badges(&self, rt: &Rt, b: &Br, base: &Matrix3x2, r: &D2D_RECT_F) {
        let s = self.s;
        let a = &self.a;
        let p = a.perm.x.clamp(0.0, 1.0);
        b.SetColor(&mix(col(0.93, 0.95, 0.99, 0.62 * p), col(0.07, 0.07, 0.10, 0.66 * p), a.dark.x));
        rt.FillRectangle(r, b);
        let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
        for (k, (glyph, top, low)) in BADGES.into_iter().enumerate() {
            let lit = a.lit[k].x;
            let on = lit.clamp(0.0, 1.0);
            let x = cx + (k as f32 - 1.0) * 128.0 * s;
            // They rise into place; a lit one is a little larger.
            let y = cy + (1.0 - p) * 26.0 * s;
            let d = 78.0 * s * (0.92 + 0.08 * lit) * (0.9 + 0.1 * p);
            let q = rf(x - d / 2.0, y - d / 2.0, x + d / 2.0, y + d / 2.0);
            soft_shadow(rt, b, q, d * crate::ui::radii::ICON, s, (0.35 + 0.35 * on) * p, 3.0 * s);
            self.tile(rt, b, base, (x, y), d, (glyph, 0xAEB4BF, 0x7C828E), p);
            if on > 0.004 {
                self.tile(rt, b, base, (x, y), d, (glyph, top, low), p * on);
                // The check that pops up at its corner.
                let (bx, by, br) = (q.right - 5.0 * s, q.top + 5.0 * s, 11.0 * s * lit.max(0.0));
                b.SetColor(&col(1.0, 1.0, 1.0, p));
                let edge = br + 1.6 * s * on;
                rt.FillEllipse(&D2D1_ELLIPSE { point: pt(bx, by), radiusX: edge, radiusY: edge }, b);
                b.SetColor(&with_a(self.pal.accent, p));
                rt.FillEllipse(&D2D1_ELLIPSE { point: pt(bx, by), radiusX: br, radiusY: br }, b);
                b.SetColor(&with_a(self.pal.on_accent, p));
                let u = br / 11.0;
                rt.DrawLine(pt(bx - 4.4 * u, by + 0.2 * u), pt(bx - 1.3 * u, by + 3.4 * u), b, 2.0 * u, &self.g.round);
                rt.DrawLine(pt(bx - 1.3 * u, by + 3.4 * u), pt(bx + 4.6 * u, by - 3.4 * u), b, 2.0 * u, &self.g.round);
            }
        }
    }
}

unsafe fn fill(rt: &Rt, b: &Br, r: D2D_RECT_F, radius: f32, c: D2D1_COLOR_F) {
    b.SetColor(&c);
    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, radius), b);
}

unsafe fn draw_wallpaper(rt: &Rt, b: &Br, w: f32, h: f32, dark: f32) {
    let c = |l: u32, d: u32| mix(hex(l, 1.0), hex(d, 1.0), dark);
    if let Some(br) = linear(rt, pt(0.0, 0.0), pt(w * 0.7, h), &[(0.0, c(0x9CC9FF, 0x1B2B63)), (0.55, c(0x5B8DF5, 0x2B2466)), (1.0, c(0xB98CF2, 0x47205E))]) {
        rt.FillRectangle(&rf(0.0, 0.0, w, h), &br);
    }
    // Three slow waves, lighter towards the front.
    for (x, y, rx, ry, l, d) in [(0.86, 1.02, 0.58, 0.62, 0xF6B6E4, 0x7E2F7E), (0.10, 1.10, 0.62, 0.53, 0x78D5FF, 0x23509E), (0.62, 1.30, 0.68, 0.50, 0xFFE1C9, 0x8E3F63)] {
        b.SetColor(&with_a(c(l, d), 0.40));
        rt.FillEllipse(&D2D1_ELLIPSE { point: pt(x * w, y * h), radiusX: rx * w, radiusY: ry * h }, b);
    }
}

/// The Windows taskbar with its lower edge at `bottom`.
unsafe fn draw_taskbar(rt: &Rt, b: &Br, w: f32, bottom: f32, dark: f32) {
    let top = bottom - TASKBAR;
    b.SetColor(&mix(col(0.93, 0.945, 0.97, 0.95), col(0.12, 0.125, 0.14, 0.95), dark));
    rt.FillRectangle(&rf(0.0, top, w, bottom), b);
    let ink = mix(col(0.0, 0.0, 0.0, 1.0), col(1.0, 1.0, 1.0, 1.0), dark);
    let y = top + TASKBAR / 2.0;
    // Start (four panes) and a few apps in the middle, the clock at the right.
    b.SetColor(&hex(0x2A8CF0, 1.0));
    for (dx, dy) in [(0.0, 0.0), (3.1, 0.0), (0.0, 3.1), (3.1, 3.1)] {
        rt.FillRectangle(&rf(w / 2.0 - 24.0 + dx, y - 3.0 + dy, w / 2.0 - 21.2 + dx, y - 0.2 + dy), b);
    }
    for k in 0..4 {
        let x = w / 2.0 - 13.0 + k as f32 * 9.0;
        fill(rt, b, rf(x, y - 3.0, x + 6.0, y + 3.0), 1.4, with_a(ink, 0.26));
    }
    fill(rt, b, rf(w - 22.0, y - 2.6, w - 6.0, y - 0.8), 0.9, with_a(ink, 0.35));
    fill(rt, b, rf(w - 18.0, y + 1.0, w - 6.0, y + 2.8), 0.9, with_a(ink, 0.35));
}
