//! How a widget looks (vault: HIG Widgets): the plate over its glass, the colours of its content
//! and the glass under it, for each widget style (Default / Dark / Clear / Tinted, macOS 27's
//! "Icon & widget style") and for the dimmed look an app in front brings (the wallpaper's colour,
//! white content, like macOS 27). Pure colour math, no drawing.

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

use super::tint::Rgb;
use crate::config::WidgetStyle;
use crate::ui::backdrop::{self, Look as GlassLook};
use crate::ui::gfx::{col, with_a, Palette};

/// The plate under full colour (Default, Dark) lies over clear Liquid Glass (macOS 27: the
/// wallpaper shows through, the rim bends it): this little of it where the content reads anyway,
/// up to `PLATE_A` where the wallpaper fights the content (`legible`).
const PLATE_MIN: f32 = 0.0;
const PLATE_A: f32 = 0.62;
/// Primary text over the plate and glass at least this (WCAG AA, HIG: legibility).
const LEGIBLE: f32 = 4.5;
/// The wallpaper-coloured plate (Tinted; dimmed with transparency off) is a tint on the glass,
/// not a cover (the wallpaper's detail and the lensed edge show through): at least `TINT_MIN`,
/// more only where white content needs it, at most `TINT_MAX`.
const TINT_MIN: f32 = 0.42;
const TINT_MAX: f32 = 0.88;
/// The wallpaper-coloured plate is at most this light (relative luminance): white content on it
/// stays at 4.5:1 or more (WCAG AA, HIG: legibility).
const TINT_LUM_MAX: f32 = 0.14;
/// Clear: the most the see-through veil covers (a white wallpaper); a dark wallpaper needs none.
const VEIL_MAX: f32 = 0.6;
/// Dimmed: the most the veil covers (light glass over a white wallpaper).
const DIM_VEIL_MAX: f32 = 0.75;
/// Clear: what lies behind white content is at most this light (4.5:1 against white, also a
/// step back when dimmed).
const CLEAR_LUM_MAX: f32 = 0.145;
/// Dimmed: everything a step back.
const DIM_K: f32 = 0.88;
/// A dragged widget's plate (the glass goes see-through as much: `DRAG_OPACITY` in mod.rs).
pub(super) const DRAG_PLATE: f32 = 0.75;

/// The colours of a widget's content.
#[derive(Clone, Copy)]
pub(super) struct Ink {
    pub text: D2D1_COLOR_F,
    pub text2: D2D1_COLOR_F,
    pub text3: D2D1_COLOR_F,
    pub red: D2D1_COLOR_F,
    pub green: D2D1_COLOR_F,
    pub orange: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    /// Text on a coloured mark (today's number on its disc).
    pub on_mark: D2D1_COLOR_F,
    pub track: D2D1_COLOR_F,
    /// The clock's face and its hairline edge.
    pub face: D2D1_COLOR_F,
    pub face_edge: D2D1_COLOR_F,
    /// Artwork: its opacity (0 = only its shape, for the shadow) and how grey it is drawn (the
    /// one-colour looks desaturate pictures, like WidgetKit's).
    pub art: f32,
    pub art_grey: f32,
}

const CLEAR_C: D2D1_COLOR_F = D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };

fn lerp(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    let m = |x: f32, y: f32| x + (y - x) * t;
    col(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b), m(a.a, b.a))
}

/// Blend two straight-alpha colours through premultiplied space (a transparent end adds no
/// colour of its own).
fn mix(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    let alpha = a.a + (b.a - a.a) * t;
    if alpha <= 0.0001 {
        return CLEAR_C;
    }
    let m = |x: f32, y: f32| (x * a.a + (y * b.a - x * a.a) * t) / alpha;
    col(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b), alpha)
}

impl Ink {
    /// Full colour from a palette (the widget's own colours).
    fn full(p: &Palette) -> Ink {
        Ink {
            text: p.text,
            text2: p.text2,
            text3: p.text3,
            red: p.red,
            green: p.green,
            orange: p.orange,
            accent: p.accent,
            on_mark: p.on_accent,
            track: with_a(p.text, if p.dark { 0.16 } else { 0.11 }),
            // Day face white, night face black (the appearance decides).
            face: if p.dark { col(0.0, 0.0, 0.0, 0.78) } else { col(1.0, 1.0, 1.0, 1.0) },
            // White on the nearly white plate: a hairline keeps the face's edge.
            face_edge: if p.dark { CLEAR_C } else { col(0.0, 0.0, 0.0, 0.09) },
            art: 1.0,
            art_grey: 0.0,
        }
    }

    /// One colour `c` (WidgetKit's vibrant / accented rendering): hierarchy from opacity, `k` =
    /// overall strength; `mark` = what today's number takes on its disc.
    fn mono(c: Rgb, k: f32, mark: D2D1_COLOR_F) -> Ink {
        let a = |x: f32| col(c[0], c[1], c[2], x * k);
        Ink {
            text: a(1.0),
            text2: a(0.72),
            text3: a(0.45),
            red: a(0.85),
            green: a(1.0),
            orange: a(1.0),
            accent: a(0.72),
            on_mark: mark,
            track: a(0.24),
            face: a(0.14),
            face_edge: CLEAR_C,
            art: 0.92 * k,
            art_grey: 1.0,
        }
    }

    /// A contrast theme: the theme's own colours, nothing dimmed, no colour of its own.
    fn contrast(p: &Palette) -> Ink {
        Ink { red: p.text2, green: p.text, orange: p.text, accent: p.text2, on_mark: p.on_fill, face: CLEAR_C, face_edge: CLEAR_C, ..Ink::full(p) }
    }

    /// Every colour black at `a`: the soft shadow under white content.
    pub(super) fn shadow(a: f32) -> Ink {
        let k = col(0.0, 0.0, 0.0, a);
        Ink { text: k, text2: k, text3: k, red: k, green: k, orange: k, accent: k, on_mark: CLEAR_C, track: with_a(k, a * 0.5), face: CLEAR_C, face_edge: CLEAR_C, art: 0.0, art_grey: 0.0 }
    }

    fn lerp(&self, o: &Ink, t: f32) -> Ink {
        Ink {
            text: lerp(self.text, o.text, t),
            text2: lerp(self.text2, o.text2, t),
            text3: lerp(self.text3, o.text3, t),
            red: lerp(self.red, o.red, t),
            green: lerp(self.green, o.green, t),
            orange: lerp(self.orange, o.orange, t),
            accent: lerp(self.accent, o.accent, t),
            on_mark: lerp(self.on_mark, o.on_mark, t),
            track: lerp(self.track, o.track, t),
            face: mix(self.face, o.face, t),
            face_edge: mix(self.face_edge, o.face_edge, t),
            art: self.art + (o.art - self.art) * t,
            art_grey: self.art_grey + (o.art_grey - self.art_grey) * t,
        }
    }
}

/// Everything a widget's picture needs besides its data.
#[derive(Clone, Copy)]
pub(super) struct Look {
    /// Over the glass (straight alpha); fully transparent = glass only.
    pub plate: D2D1_COLOR_F,
    pub ink: Ink,
    /// Strength (0..1) of the soft shadow under the content (white content over see-through glass).
    pub shadow: f32,
    /// The glass under it: clear (as the Dock) or regular, and dark or light.
    pub glass: Glass,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Glass {
    pub clear: bool,
    pub dark: bool,
}

impl Glass {
    pub(super) fn look(self) -> GlassLook {
        if self.clear {
            GlassLook::Widget
        } else {
            GlassLook::Regular
        }
    }
}

/// The glass for a style. The same in full colour, dimmed, dragged and every frame of the fade
/// between them (macOS 27: an unfocused widget is still glass, only its tint and content
/// change), so the window never switches glass while a fade runs.
pub(super) fn glass(pal: &Palette, style: WidgetStyle) -> Glass {
    if pal.hc || pal.opaque.is_some() {
        return Glass { clear: false, dark: pal.dark };
    }
    // Every style is clear Liquid Glass (macOS 27): the plate over it makes the difference.
    match style {
        WidgetStyle::Clear | WidgetStyle::Tinted | WidgetStyle::Dark => Glass { clear: true, dark: true },
        WidgetStyle::Default => Glass { clear: true, dark: pal.dark },
    }
}

// ---------------------------------------------------------------- colour math

fn rgb(c: D2D1_COLOR_F) -> Rgb {
    [c.r, c.g, c.b]
}

fn color(c: Rgb, a: f32) -> D2D1_COLOR_F {
    col(c[0].clamp(0.0, 1.0), c[1].clamp(0.0, 1.0), c[2].clamp(0.0, 1.0), a)
}

pub(super) fn lum(c: Rgb) -> f32 {
    crate::ui::appearance::luminance(c[0].clamp(0.0, 1.0), c[1].clamp(0.0, 1.0), c[2].clamp(0.0, 1.0))
}

/// WCAG contrast ratio of two luminances.
pub(super) fn contrast(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `top` at alpha `a` over `under` (as Direct2D blends, gamma-encoded).
pub(super) fn over(top: Rgb, a: f32, under: Rgb) -> Rgb {
    [0, 1, 2].map(|i| top[i] * a + under[i] * (1.0 - a))
}

fn to_hsl(c: Rgb) -> (f32, f32, f32) {
    let (mx, mn) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
    let l = (mx + mn) / 2.0;
    let d = mx - mn;
    if d < 1e-5 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-5);
    let h = if mx == c[0] {
        ((c[1] - c[2]) / d).rem_euclid(6.0)
    } else if mx == c[1] {
        (c[2] - c[0]) / d + 2.0
    } else {
        (c[0] - c[1]) / d + 4.0
    };
    (h * 60.0, s.min(1.0), l)
}

fn from_hsl(h: f32, s: f32, l: f32) -> Rgb {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    [r + m, g + m, b + m]
}

/// The lightness at which (h, s) has relative luminance `target` (luminance grows with it).
fn lightness_for(h: f32, s: f32, target: f32) -> f32 {
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if lum(from_hsl(h, s, mid)) < target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    (lo + hi) / 2.0
}

/// What the clear dark glass shows over `wall` (the colour matrix and fill Liquid Glass and
/// DWM's glass apply, as the off-screen simulation draws it).
fn clear_glass(wall: Rgb) -> Rgb {
    glass_over(Glass { clear: true, dark: true }, wall)
}

/// The wallpaper-tinted plate over glass `g` in front of `wall`: the least alpha in
/// `TINT_MIN..=TINT_MAX` whose plate (solved so the average lands on `target`) keeps `text`
/// at `LEGIBLE`. A dark wallpaper keeps the most of its detail; a bright one gets more tint.
fn tint_plate(target: Rgb, text: D2D1_COLOR_F, g: Glass, wall: Rgb) -> D2D1_COLOR_F {
    let under = glass_over(g, wall);
    let at = |a: f32| plate_for(target, under, a);
    // A plate that would need a colour past black or white can't reach the target (its hue
    // would shift): more tint instead.
    let reach = |a: f32| (0..3).all(|i| (-0.002..=1.002).contains(&((target[i] - under[i] * (1.0 - a)) / a)));
    let reads = |a: f32| {
        if !reach(a) {
            return false;
        }
        let p = at(a);
        let bg = over(rgb(p), p.a, under);
        contrast(lum(over(rgb(text), text.a, bg)), lum(bg)) >= LEGIBLE
    };
    if reads(TINT_MIN) {
        return at(TINT_MIN);
    }
    if !reads(TINT_MAX) {
        return at(TINT_MAX);
    }
    let (mut lo, mut hi) = (TINT_MIN, TINT_MAX);
    for _ in 0..16 {
        let mid = (lo + hi) / 2.0;
        if reads(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    at(hi)
}

/// What glass `g` shows over `wall`: Liquid Glass's face, or DWM's where that isn't running.
fn glass_over(g: Glass, wall: Rgb) -> Rgb {
    if backdrop::shader_rim() || cfg!(test) {
        let bg = color(wall, 1.0);
        return rgb(backdrop::liquid_px(&backdrop::liquid_face(g.look(), g.dark, 160.0), bg, bg));
    }
    let fx = backdrop::face(g.look(), g.dark);
    let face = backdrop::apply_matrix(&fx.face, color(wall, 1.0));
    over(rgb(fx.fill), fx.fill.a, rgb(face))
}

/// The least plate `plate` (at `PLATE_MIN`..`PLATE_A`) over glass `g` in front of `wall` on
/// which `text` reads at `LEGIBLE`: the glass stays as clear as the wallpaper allows.
fn legible(plate: Rgb, text: D2D1_COLOR_F, g: Glass, wall: Rgb) -> D2D1_COLOR_F {
    let under = glass_over(g, wall);
    let reads = |a: f32| {
        let bg = over(plate, a, under);
        contrast(lum(over(rgb(text), text.a, bg)), lum(bg)) >= LEGIBLE
    };
    let a = if reads(PLATE_MIN) {
        PLATE_MIN
    } else if !reads(PLATE_A) {
        PLATE_A
    } else {
        let (mut lo, mut hi) = (PLATE_MIN, PLATE_A);
        for _ in 0..16 {
            let mid = (lo + hi) / 2.0;
            if reads(mid) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        hi
    };
    color(plate, a)
}

/// The wallpaper's hue and how colourful it is (chroma, not HSL saturation: a nearly white
/// wallpaper has a high saturation but next to no colour).
fn hue(wall: Rgb) -> (f32, f32) {
    let (h, _, _) = to_hsl(wall);
    let chroma = wall[0].max(wall[1]).max(wall[2]) - wall[0].min(wall[1]).min(wall[2]);
    (h, chroma)
}

/// The colour a wallpaper-tinted plate should end up as: the wallpaper's hue, more saturated
/// (macOS 27's tinted widgets are strongly coloured), and no lighter than white content allows.
pub(super) fn tint_target(wall: Rgb) -> Rgb {
    let (h, chroma) = hue(wall);
    let s = (chroma * 2.2).min(0.85);
    let target = (lum(wall) * 0.55).clamp(0.035, TINT_LUM_MAX);
    from_hsl(h, s, lightness_for(h, s, target))
}

/// The plate (straight alpha) that, over the glass in front of `wall`, gives `target`.
fn plate_for(target: Rgb, under: Rgb, a: f32) -> D2D1_COLOR_F {
    color([0, 1, 2].map(|i| (target[i] - under[i] * (1.0 - a)) / a), a)
}

/// Clear: the veil that keeps white content legible over `wall` (a deep shade of the
/// wallpaper's own hue, so the glass keeps its colour), and how much of it (none over a dark one).
pub(super) fn veil(wall: Rgb) -> D2D1_COLOR_F {
    veil_over(wall, clear_glass(wall), VEIL_MAX)
}

/// `veil` over what glass `g` shows in front of `wall` (the dimmed look of every style: the
/// style's own glass stays, only as much shade as white content needs lies on it; light glass
/// over a white wallpaper needs more than Clear's dark glass: up to `DIM_VEIL_MAX`).
fn veil_on(wall: Rgb, g: Glass) -> D2D1_COLOR_F {
    veil_over(wall, glass_over(g, wall), DIM_VEIL_MAX)
}

fn veil_over(wall: Rgb, g: Rgb, max: f32) -> D2D1_COLOR_F {
    let (h, chroma) = hue(wall);
    let shade = from_hsl(h, (chroma * 2.0).min(0.7), 0.08);
    let at = |a: f32| lum(over(shade, a, g));
    let a = if at(0.0) <= CLEAR_LUM_MAX {
        0.0
    } else if at(max) > CLEAR_LUM_MAX {
        max
    } else {
        let (mut lo, mut hi) = (0.0f32, max);
        for _ in 0..20 {
            let mid = (lo + hi) / 2.0;
            if at(mid) > CLEAR_LUM_MAX {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        hi
    };
    color(shade, a)
}

/// Tinted content: a light tint of the plate's hue, as light as needed for 4.5:1 on it.
fn tinted_ink_colour(plate: Rgb) -> Rgb {
    let (h, s, _) = to_hsl(plate);
    let c = from_hsl(h, (s * 0.5).min(0.45), 0.94);
    let need = 4.5 * (lum(plate) + 0.05) - 0.05;
    let mut t = 0.0;
    while lum(over([1.0; 3], t, c)) < need && t < 1.0 {
        t += 0.1;
    }
    over([1.0; 3], t.min(1.0), c)
}

/// What lies behind the content, as seen: the plate over its glass (the gallery's previews and
/// the legibility checks).
pub(super) fn behind(lk: &Look, wall: Rgb, pal: &Palette) -> Rgb {
    let g = match pal.opaque {
        Some(o) => rgb(o),
        None => glass_over(lk.glass, wall),
    };
    over(rgb(lk.plate), lk.plate.a, g)
}

// ---------------------------------------------------------------- the look

/// The look of a widget over `wall` (the wallpaper's colour under it) at `tone` (0 = full
/// colour, 1 = dimmed), on the glass `glass` (what its window shows now: `glass()`); `drag` =
/// it is being dragged (the plate goes see-through). `dark` = the dark palette (Dark style).
pub(super) fn look(pal: &Palette, dark: &Palette, style: WidgetStyle, tone: f32, wall: Rgb, glass_now: Glass, drag: bool) -> Look {
    let tone = tone.clamp(0.0, 1.0);
    if pal.hc {
        return Look { plate: CLEAR_C, ink: Ink::contrast(pal), shadow: 0.0, glass: glass_now };
    }
    let opaque = pal.opaque.map(rgb);
    // The wallpaper-coloured plate, solved against the glass it lies on (the same glass full
    // colour and dimmed) for white content a step back, the strictest content it carries.
    let target = tint_target(wall);
    let full_glass = glass(pal, style);
    let tint_plate = match opaque {
        Some(_) => color(target, 1.0),
        None => tint_plate(target, col(1.0, 1.0, 1.0, DIM_K), full_glass, wall),
    };
    let white = [1.0; 3];
    let mark = color(target, 1.0);
    // Full colour over clear glass: a light (dark) veil, as much as the content needs.
    let (full_plate, full_ink, full_shadow) = match style {
        WidgetStyle::Default if pal.opaque.is_some() => (CLEAR_C, Ink::full(pal), 0.0),
        WidgetStyle::Default => (legible(if pal.dark { [0.11, 0.11, 0.12] } else { [1.0; 3] }, pal.text, full_glass, wall), Ink::full(pal), 0.0),
        WidgetStyle::Dark if opaque.is_some() => (col(0.11, 0.11, 0.12, 1.0), Ink::full(dark), 0.0),
        WidgetStyle::Dark => (legible([0.11, 0.11, 0.12], dark.text, full_glass, wall), Ink::full(dark), 0.0),
        // Transparency off: nothing to see through, the Default look.
        WidgetStyle::Clear if opaque.is_some() => (CLEAR_C, Ink::full(pal), 0.0),
        WidgetStyle::Clear => (veil(wall), Ink::mono(white, 1.0, col(0.0, 0.0, 0.0, 0.78)), 1.0),
        WidgetStyle::Tinted => (tint_plate, Ink::mono(tinted_ink_colour(target), 1.0, mark), 0.5),
    };
    // Dimmed (an app in front): still the style's clear Liquid Glass, as see-through as Clear.
    // Only a veil in a deep shade of the wallpaper's hue, as much as white content needs (none
    // over a dark wallpaper), and white content a step back with its soft shadow. A plate as
    // strong as Tinted's (0.42..0.88) covered the lens and the rim: a flat card, not glass
    // (Arfa, 2026-12-14). Transparency off: the wallpaper-coloured plate, solid.
    let (dim_plate, dim_ink, dim_shadow) = match style {
        WidgetStyle::Clear if opaque.is_none() => (full_plate, Ink::mono(white, DIM_K, col(0.0, 0.0, 0.0, 0.78)), 1.0),
        _ if opaque.is_none() => (veil_on(wall, full_glass), Ink::mono(white, DIM_K, mark), 1.0),
        _ => (tint_plate, Ink::mono(white, DIM_K, mark), 0.5),
    };
    let mut plate = mix(full_plate, dim_plate, tone);
    if drag && opaque.is_none() {
        plate.a *= DRAG_PLATE;
    }
    Look { plate, ink: full_ink.lerp(&dim_ink, tone), shadow: full_shadow + (dim_shadow - full_shadow) * tone, glass: glass_now }
}

/// A fingerprint of a look's inputs (a widget is drawn again only when it changes).
pub(super) fn key(style: WidgetStyle, wall: Rgb, glass: Glass, drag: bool) -> u64 {
    let q = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u64;
    (style as u64) | q(wall[0]) << 8 | q(wall[1]) << 16 | q(wall[2]) << 24 | (glass.clear as u64) << 40 | (glass.dark as u64) << 41 | (drag as u64) << 42
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Accent;

    const WALLS: [Rgb; 8] = [
        [1.0, 1.0, 1.0],
        [0.0, 0.0, 0.0],
        [0.62, 0.78, 0.95], // light blue
        [0.96, 0.80, 0.70], // peach
        [0.85, 0.62, 0.35], // the macOS 27 amber
        [0.10, 0.16, 0.30], // night blue
        [0.20, 0.55, 0.25], // green
        [0.95, 0.90, 0.20], // yellow
    ];

    fn primary(lk: &Look, wall: Rgb, pal: &Palette) -> f32 {
        let bg = behind(lk, wall, pal);
        let t = over(rgb(lk.ink.text), lk.ink.text.a, bg);
        contrast(lum(t), lum(bg))
    }

    #[test]
    fn hsl_round_trips() {
        for c in WALLS {
            let (h, s, l) = to_hsl(c);
            let b = from_hsl(h, s, l);
            for i in 0..3 {
                assert!((b[i] - c[i]).abs() < 1e-3, "{c:?} -> {b:?}");
            }
        }
    }

    #[test]
    fn white_content_reads_on_every_wallpaper() {
        for dark in [false, true] {
            let pal = Palette::new(dark, 0.25, Accent::Auto);
            let dp = Palette::new(true, 0.25, Accent::Auto);
            if pal.hc || pal.opaque.is_some() {
                return; // this machine's settings: the plain looks are tested elsewhere
            }
            for wall in WALLS {
                for style in WidgetStyle::ALL {
                    let lk = look(&pal, &dp, style, 0.0, wall, glass(&pal, style), false);
                    let c = primary(&lk, wall, &pal);
                    assert!(c >= 4.5, "{style:?} over {wall:?} (dark {dark}): {c:.2}");
                }
                for style in WidgetStyle::ALL {
                    // Dimmed: a step back, still 4.5:1.
                    let lk = look(&pal, &dp, style, 1.0, wall, glass(&pal, style), false);
                    let c = primary(&lk, wall, &pal);
                    assert!(c >= 4.5, "dimmed {style:?} over {wall:?}: {c:.2}");
                }
            }
        }
    }

    /// A live wallpaper lies in front of the one Windows knows: the plate was made for another colour
    /// than what the glass has behind it, and white content still reads.
    #[test]
    fn white_content_reads_over_a_wallpaper_the_plate_does_not_know() {
        let g = Glass { clear: true, dark: true };
        for known in [[0.05, 0.05, 0.08], [0.3, 0.4, 0.6]] {
            for real in [[1.0, 0.93, 0.5], [1.0, 1.0, 1.0], [0.95, 0.6, 0.4]] {
                let v = veil_on(known, g);
                let bg = lum(over(rgb(v), v.a, glass_over(g, real)));
                assert!(contrast(1.0, bg) >= 4.5, "{known:?} {real:?}: {bg}");
            }
        }
    }

    #[test]
    fn the_tint_keeps_the_wallpapers_hue() {
        let amber = tint_target([0.85, 0.62, 0.35]);
        assert!(amber[0] > amber[1] && amber[1] > amber[2]);
        let blue = tint_target([0.62, 0.78, 0.95]);
        assert!(blue[2] > blue[0]);
        // Grey stays grey.
        let g = tint_target([0.5, 0.5, 0.5]);
        assert!((g[0] - g[2]).abs() < 0.01);
        // A dark wallpaper needs no veil. Over a bright one the glass darkens by itself, and with the
        // little the veil adds white content reads.
        assert_eq!(veil([0.05, 0.05, 0.08]).a, 0.0);
        for wall in [[1.0, 1.0, 1.0], [1.0, 0.93, 0.5], [0.95, 0.6, 0.4]] {
            let v = veil(wall);
            assert!(lum(over(rgb(v), v.a, clear_glass(wall))) <= CLEAR_LUM_MAX + 0.002, "{wall:?}");
        }
        // A nearly white wallpaper tints next to nothing.
        let w = tint_target([0.925, 0.93, 0.95]);
        assert!(w[2] - w[0] < 0.08, "{w:?}");
    }
}
