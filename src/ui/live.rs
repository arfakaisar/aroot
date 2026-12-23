//! The live capsule of the menu bar (ADR-046): one glass capsule left of the menu bar's right
//! group that is there only while something runs. In this order: a Bluetooth headphone that just
//! connected (its battery, for a few seconds), the running timer (a ring that empties), the music
//! that plays (its artwork and title).
//!
//! Everything in it stands still between two events: no equaliser, no moving title. Only its width
//! and a change of its content move, on the bar's own springs. It never costs the app menus room:
//! with little of it the title goes first, then the capsule.

use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;

use crate::system::devices::{Art, BtKind};
use crate::ui::gfx::*;
use crate::ui::icons;
use crate::ui::motion::{self, Spring};

/// The running timer as the capsule shows it.
#[derive(Clone, PartialEq, Debug)]
pub struct TimerView {
    /// "24 min", "0:42" (`features::timer::text`).
    pub text: String,
    /// What is left of it (1 = all).
    pub part: f32,
    pub paused: bool,
}

#[derive(Clone)]
pub struct Music {
    pub title: String,
    pub playing: bool,
    pub art: Option<Art>,
}

impl PartialEq for Music {
    fn eq(&self, o: &Music) -> bool {
        self.title == o.title && self.playing == o.playing && art_key(&self.art) == art_key(&o.art)
    }
}

/// An artwork by its pixels' address (a new one is a new buffer).
fn art_key(a: &Option<Art>) -> usize {
    a.as_ref().map_or(0, art_key_of)
}

fn art_key_of(a: &Art) -> usize {
    std::sync::Arc::as_ptr(&a.px) as usize
}

/// Headphones or a speaker that just connected.
#[derive(Clone, PartialEq, Debug)]
pub struct Device {
    pub name: String,
    pub kind: BtKind,
    /// Percent.
    pub level: u8,
}

/// What runs right now (the same on every display's bar).
#[derive(Clone, PartialEq, Default)]
pub struct Live {
    pub device: Option<Device>,
    pub timer: Option<TimerView>,
    pub music: Option<Music>,
}

impl Live {
    /// What it is about: when this changes the new content fades in (a countdown just counts).
    fn topic(&self) -> String {
        match (&self.device, &self.timer, &self.music) {
            (Some(d), _, _) => format!("d{}", d.name),
            (_, Some(_), m) => format!("t{}", m.is_some()),
            (_, _, Some(m)) => format!("m{}", m.title),
            _ => String::new(),
        }
    }
}

// Sizes in DIP.
/// Air above and under the capsule.
const EDGE: f32 = 2.5;
/// Between the capsule and what is right of it.
const GAP: f32 = 5.0;
/// Artwork, ring and symbol are this large.
const ICON: f32 = 14.0;
/// From the capsule's end to a picture (concentric with its round end), and to text.
const PAD: f32 = 4.0;
const PAD_TEXT: f32 = 8.0;
const SPACE: f32 = 5.0;
/// A title takes at most this, and with less than that it goes.
const TITLE_MAX: f32 = 150.0;
const TITLE_MIN: f32 = 44.0;

#[derive(Clone, PartialEq, Debug)]
enum Part {
    Art,
    /// How full, and what it stands for.
    Ring(f32, Ring),
    Symbol(char),
    Text(String),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Ring {
    Timer,
    Paused,
    Battery,
}

/// The parts side by side: each with its left edge (px from the capsule's), and the whole width.
#[derive(Clone, PartialEq, Debug, Default)]
struct Laid {
    parts: Vec<(Part, f32)>,
    w: f32,
}

/// Lay out `live` in at most `room` px (the capsule itself, without its gap): None = nothing to
/// show, or no room even for the least of it. `measure` = a text's width, `cut` = a text cut to a
/// width.
fn lay_out(live: &Live, s: f32, room: f32, measure: &dyn Fn(&str) -> f32, cut: &dyn Fn(&str, f32) -> String) -> Option<Laid> {
    // Figures keep their place while they count.
    let width = |t: &str| measure(&t.chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect::<String>()).ceil();
    let row = |parts: Vec<Part>| -> Laid {
        let text = |p: Option<&Part>| matches!(p, Some(Part::Text(_)));
        let mut x = if text(parts.first()) { PAD_TEXT } else { PAD } * s;
        let end = if text(parts.last()) { PAD_TEXT } else { PAD } * s;
        let mut out = Vec::new();
        let n = parts.len();
        for (k, p) in parts.into_iter().enumerate() {
            let w = match &p {
                Part::Text(t) => width(t),
                _ => ICON * s,
            };
            out.push((p, x));
            x += w + if k + 1 < n { SPACE * s } else { 0.0 };
        }
        Laid { parts: out, w: (x + end).ceil() }
    };
    let title = |lead: Part, t: &str, tail: Vec<Part>| -> Option<Laid> {
        if t.trim().is_empty() {
            return None;
        }
        let mut parts = vec![lead, Part::Text(String::new())];
        parts.extend(tail);
        // What is left for the title beside everything else.
        let free = (room - row(parts.clone()).w).min(TITLE_MAX * s);
        let t = if width(t) <= free {
            t.to_string()
        } else if free >= TITLE_MIN * s {
            cut(t, free - 2.0)
        } else {
            return None;
        };
        parts[1] = Part::Text(t);
        Some(row(parts))
    };
    let mut choices: Vec<Laid> = Vec::new();
    if let Some(d) = &live.device {
        let symbol = Part::Symbol(if d.kind == BtKind::Speaker { '\u{E7F5}' } else { '\u{E7F6}' });
        let level = [Part::Ring(d.level as f32 / 100.0, Ring::Battery), Part::Text(format!("{}%", d.level))];
        choices.extend(title(symbol.clone(), &d.name, level.to_vec()));
        choices.push(row(vec![symbol.clone(), level[1].clone()]));
        // (As small as a timer's ring: a timer doesn't leave a narrow bar for these few seconds.)
        choices.push(row(vec![symbol]));
    } else if let Some(t) = &live.timer {
        let ring = Part::Ring(t.part, if t.paused { Ring::Paused } else { Ring::Timer });
        let text = Part::Text(t.text.clone());
        if live.music.is_some() {
            choices.push(row(vec![Part::Art, ring.clone(), text.clone()]));
        }
        choices.push(row(vec![ring.clone(), text]));
        choices.push(row(vec![ring]));
    } else if let Some(m) = &live.music {
        choices.extend(title(Part::Art, &m.title, Vec::new()));
        choices.push(row(vec![Part::Art]));
    }
    choices.into_iter().find(|l| l.w <= room)
}

/// The capsule of one bar.
pub struct Capsule {
    w: Spring,
    /// A new content fades in.
    fade: Spring,
    topic: String,
    /// What is drawn: while it shrinks away, the last thing it showed.
    laid: Laid,
    was: Live,
    /// The artwork as drawn, with the picture it was made from (held, so that a later one can't be
    /// taken for it) and its size.
    art: Option<(Art, u32, ID2D1Bitmap)>,
}

/// What the capsule is drawn with.
pub struct Ink<'a> {
    pub g: &'a Gfx,
    pub brush: &'a ID2D1SolidColorBrush,
    pub fmt: &'a IDWriteTextFormat,
    pub text: D2D1_COLOR_F,
    /// White text (a dark bar).
    pub light: bool,
    /// Status colours for this background.
    pub orange: D2D1_COLOR_F,
    pub green: D2D1_COLOR_F,
    pub red: D2D1_COLOR_F,
    /// A contrast theme.
    pub hc: bool,
    pub s: f32,
    /// The bar's height.
    pub h: f32,
}

impl Default for Capsule {
    fn default() -> Capsule {
        Capsule { w: Spring::at(0.0), fade: Spring::at(1.0), topic: String::new(), laid: Laid::default(), was: Live::default(), art: None }
    }
}

impl Capsule {
    pub fn animating(&self) -> bool {
        [&self.w, &self.fade].iter().any(|p| p.x != p.target || p.v != 0.0)
    }

    /// One animation step. true = still moving.
    pub fn step(&mut self, dt: f32, s: f32) -> bool {
        // Growing a touch livelier than shrinking.
        let curve = if self.w.target > self.w.x { motion::snappy(0.38) } else { motion::smooth(0.3) };
        let moving = self.w.step(curve, dt, 0.2 * s);
        moving | self.fade.step(motion::smooth(0.26), dt, 0.004)
    }

    /// Take in what runs, for `room` px left of the right group. Returns the width to keep free
    /// there, its gap included (0 = there is no capsule).
    pub fn place(&mut self, live: &Live, g: &Gfx, fmt: &IDWriteTextFormat, s: f32, room: f32) -> f32 {
        let still = motion_off();
        let laid = lay_out(live, s, room - GAP * s, &|t| g.measure(fmt, t), &|t, w| fit_text(g, fmt, t, w));
        match laid {
            Some(l) => {
                let topic = live.topic();
                if topic != self.topic {
                    self.fade = Spring::at(if still || self.w.x < 1.0 { 1.0 } else { 0.0 });
                    self.fade.set(1.0);
                    self.topic = topic;
                }
                self.w.set(l.w);
                self.laid = l;
                self.was = live.clone();
            }
            None => {
                self.w.set(0.0);
                self.topic.clear();
            }
        }
        // Another app with more menus came forward: they get their room at once, not when the capsule
        // is done shrinking (they would drop out for a moment and come back).
        let most = (room - GAP * s).max(self.w.target);
        if still || self.w.x > most {
            let to = self.w.target;
            self.w = Spring::at(if still { to } else { most });
            self.w.set(to);
        }
        if self.w.target == 0.0 && self.w.x == 0.0 {
            self.art = None;
            self.was = Live::default();
            return 0.0;
        }
        self.w.target.max(self.w.x) + GAP * s
    }

    /// Where it can be clicked, for the right group's left edge `right`: not while it goes away.
    pub fn span(&self, right: f32, s: f32) -> Option<(f32, f32)> {
        let x1 = right - GAP * s;
        (self.w.target > 0.0).then_some((x1 - self.w.x.max(ICON * s), x1))
    }

    /// Left and right edge as drawn now.
    pub fn edges(&self, right: f32, s: f32) -> (f32, f32) {
        let x1 = right - GAP * s;
        (x1 - self.w.x.max(0.0), x1)
    }

    /// Off-screen renders: at rest, or part of the way (0..1) there.
    #[cfg(aroot_dev)]
    pub fn rest(&mut self, part: f32) {
        let to = self.w.target;
        self.w = Spring::at(to * part);
        self.w.target = to;
        self.fade = Spring::at(1.0);
    }

    /// Draw it left of `right`.
    pub unsafe fn draw(&mut self, rt: &ID2D1RenderTarget, right: f32, ink: &Ink) {
        let (s, h, b) = (ink.s, ink.h, ink.brush);
        let (x0, x1) = self.edges(right, s);
        let top = (EDGE * s).round();
        let (y0, y1) = (top, h - top);
        let full = y1 - y0;
        if x1 - x0 < 2.0 * s {
            return;
        }
        let rad = (full / 2.0).min((x1 - x0) / 2.0);
        // Growing out of nothing (or going): it fades with its first bit of width.
        let show = motion::smoothstep(0.0, full * 1.4, x1 - x0);
        let body = rf(x0, y0, x1, y1);
        self.face(rt, &body, rad, show, ink);

        // The contents hang on the left edge (which moves), cut at the capsule.
        let Some(shape) = ink.g.rounded(body, rad) else { return };
        let mut params = D2D1_LAYER_PARAMETERS {
            contentBounds: body,
            geometricMask: std::mem::ManuallyDrop::new(Some(shape)),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: windows_numerics::Matrix3x2::identity(),
            opacity: show * self.fade.x.clamp(0.0, 1.0),
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS_NONE,
        };
        rt.PushLayer(&params, None);
        // (The target keeps its own reference until the layer is popped.)
        std::mem::ManuallyDrop::drop(&mut params.geometricMask);
        let cy = h / 2.0;
        let i = (ICON * s).round();
        let laid = std::mem::take(&mut self.laid);
        // Paused music steps back, title and artwork.
        let quiet = self.was.device.is_none() && self.was.timer.is_none() && self.was.music.as_ref().is_some_and(|m| !m.playing);
        for (p, x) in &laid.parts {
            let at = rf((x0 + x).round(), (cy - i / 2.0).round(), (x0 + x).round() + i, (cy - i / 2.0).round() + i);
            match p {
                Part::Art => self.artwork(rt, &at, ink),
                Part::Ring(part, kind) => ring(rt, &at, *part, *kind, ink),
                Part::Symbol(c) => symbol(rt, &at, *c, ICON, ink.text, ink),
                Part::Text(t) => {
                    b.SetColor(&with_a(ink.text, ink.text.a * if quiet && !ink.hc { 0.62 } else { 1.0 }));
                    let v: Vec<u16> = t.encode_utf16().collect();
                    rt.DrawText(&v, ink.fmt, &rf(x0 + x, 0.0, x0 + x + 2000.0 * s, h), b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
            }
        }
        self.laid = laid;
        rt.PopLayer();
    }

    /// The glass: a clear pane a little lighter than the bar, with light along its upper rim.
    unsafe fn face(&self, rt: &ID2D1RenderTarget, r: &D2D_RECT_F, rad: f32, a: f32, ink: &Ink) {
        let b = ink.brush;
        let lw = ink.s.max(1.0);
        let o = lw / 2.0;
        let line = rr(r.left + o, r.top + o, r.right - o, r.bottom - o, (rad - o).max(0.0));
        if ink.hc {
            // Contrast theme: an outline, no effect.
            b.SetColor(&with_a(ink.text, ink.text.a * a));
            rt.DrawRoundedRectangle(&line, b, lw, None);
            return;
        }
        let (fill, rim) = if ink.light { ((0.20, 0.11), (0.42, 0.10)) } else { ((0.62, 0.34), (0.95, 0.45)) };
        let white = |k: f32| col(1.0, 1.0, 1.0, k * a);
        let down = |c: (f32, f32)| -> Option<ID2D1LinearGradientBrush> {
            let stops = [D2D1_GRADIENT_STOP { position: 0.0, color: white(c.0) }, D2D1_GRADIENT_STOP { position: 1.0, color: white(c.1) }];
            let stops = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP).ok()?;
            rt.CreateLinearGradientBrush(&D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: pt(0.0, r.top), endPoint: pt(0.0, r.bottom) }, None, &stops).ok()
        };
        if !ink.light {
            // On a light bar white alone hardly shows: a breath of shade under and around it.
            b.SetColor(&col(0.0, 0.0, 0.0, 0.075 * a));
            rt.FillRoundedRectangle(&rr(r.left - 0.5 * lw, r.top - 0.25 * lw, r.right + 0.5 * lw, r.bottom + lw, rad + 0.5 * lw), b);
        }
        if let Some(f) = down(fill) {
            rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), &f);
        }
        if let Some(l) = down(rim) {
            rt.DrawRoundedRectangle(&line, &l, lw, None);
        }
    }

    unsafe fn artwork(&mut self, rt: &ID2D1RenderTarget, r: &D2D_RECT_F, ink: &Ink) {
        let s = ink.s;
        let Some(m) = &self.was.music else { return };
        let strength = if m.playing { 1.0 } else { 0.55 };
        let px = (r.right - r.left) as u32;
        if self.art.as_ref().is_none_or(|(a, n, _)| *n != px || art_key(&m.art) != art_key_of(a)) {
            self.art = m.art.as_ref().and_then(|a| Some((a.clone(), px, icons::to_bitmap(rt, &shrink(a, px))?)));
        }
        let picture = self.art.as_ref().and_then(|(_, _, b)| {
            let place = D2D1_BRUSH_PROPERTIES { opacity: strength, transform: windows_numerics::Matrix3x2::translation(r.left, r.top) };
            let how = D2D1_BITMAP_BRUSH_PROPERTIES { extendModeX: D2D1_EXTEND_MODE_CLAMP, extendModeY: D2D1_EXTEND_MODE_CLAMP, interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR };
            rt.CreateBitmapBrush(b, Some(&how), Some(&place)).ok()
        });
        match picture {
            Some(p) => {
                let rad = 3.6 * s;
                rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), &p);
                // A hair of an edge: dark artwork still ends somewhere on a dark bar.
                let o = 0.25 * s;
                ink.brush.SetColor(&with_a(ink.text, 0.16));
                rt.DrawRoundedRectangle(&rr(r.left + o, r.top + o, r.right - o, r.bottom - o, rad - o), ink.brush, 0.5 * s, None);
            }
            // No artwork: a note.
            None => symbol(rt, r, '\u{EC4F}', 12.0, with_a(ink.text, ink.text.a * strength), ink),
        }
    }
}

fn motion_off() -> bool {
    crate::ui::appearance::reduce_motion()
}

/// A symbol of the icon font, `size` DIP large, in the middle of `r`.
unsafe fn symbol(rt: &ID2D1RenderTarget, r: &D2D_RECT_F, c: char, size: f32, colour: D2D1_COLOR_F, ink: &Ink) {
    let Ok(f) = ink.g.icon_format_shared(size * ink.s) else { return };
    ink.brush.SetColor(&colour);
    let mut buf = [0u16; 2];
    let air = 4.0 * ink.s;
    rt.DrawText(c.encode_utf16(&mut buf), &f, &rf(r.left - air, 0.0, r.right + air, ink.h), ink.brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
}

/// A ring in `r`: `part` of it (from the top, clockwise) in its colour, the rest as a track.
unsafe fn ring(rt: &ID2D1RenderTarget, r: &D2D_RECT_F, part: f32, kind: Ring, ink: &Ink) {
    let (s, b) = (ink.s, ink.brush);
    let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
    let sw = 2.3 * s;
    let rad = (r.right - r.left) / 2.0 - sw / 2.0 - 0.4 * s;
    let circle = D2D1_ELLIPSE { point: pt(cx, cy), radiusX: rad, radiusY: rad };
    b.SetColor(&with_a(ink.text, ink.text.a * 0.24));
    rt.DrawEllipse(&circle, b, sw, None);
    let colour = match kind {
        _ if ink.hc => ink.text,
        Ring::Timer => ink.orange,
        Ring::Paused => with_a(ink.text, ink.text.a * 0.62),
        Ring::Battery if part <= 0.2 => ink.red,
        Ring::Battery => ink.green,
    };
    b.SetColor(&colour);
    let part = part.clamp(0.0, 1.0);
    if part >= 0.995 {
        rt.DrawEllipse(&circle, b, sw, None);
    } else if part > 0.004 {
        let a = part * std::f32::consts::TAU;
        let arc = || -> Option<ID2D1PathGeometry> {
            let path = ink.g.d2d.CreatePathGeometry().ok()?;
            let sink = path.Open().ok()?;
            sink.BeginFigure(pt(cx, cy - rad), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: pt(cx + rad * a.sin(), cy - rad * a.cos()),
                size: D2D_SIZE_F { width: rad, height: rad },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if part > 0.5 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.Close().ok()?;
            Some(path)
        };
        if let Some(p) = arc() {
            rt.DrawGeometry(&p, b, sw, &ink.g.round);
        }
    }
    if kind == Ring::Paused {
        // Two bars: told apart by shape, not only by colour.
        b.SetColor(&ink.text);
        for dx in [-1.35f32, 1.35] {
            rt.DrawLine(pt(cx + dx * s, cy - 1.7 * s), pt(cx + dx * s, cy + 1.7 * s), b, 1.25 * s, &ink.g.round);
        }
    }
}

/// The artwork at `n` px: each pixel the mean of those it stands for (one linear sample of a much
/// larger picture would pick out single details).
fn shrink(a: &Art, n: u32) -> icons::Pixels {
    let (from, to) = (a.size as usize, n.max(1) as usize);
    let mut data = Vec::with_capacity(to * to * 4);
    let span = |k: usize| {
        let lo = k * from / to;
        lo..((k + 1) * from).div_ceil(to).max(lo + 1).min(from)
    };
    for y in 0..to {
        for x in 0..to {
            let (mut sum, mut cnt) = ([0u32; 4], 0u32);
            for sy in span(y) {
                for sx in span(x) {
                    let at = (sy * from + sx) * 4;
                    let Some(p) = a.px.get(at..at + 4) else { continue };
                    for (c, v) in sum.iter_mut().zip(p) {
                        *c += *v as u32;
                    }
                    cnt += 1;
                }
            }
            data.extend(sum.map(|c| (c / cnt.max(1)) as u8));
        }
    }
    icons::Pixels { w: n, h: n, data, bbox: (0, 0, n, n), full: true }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every character 7 px wide.
    fn lay(live: &Live, room: f32) -> Option<Laid> {
        lay_out(live, 1.0, room, &|t| t.chars().count() as f32 * 7.0, &|t, w| {
            let n = (w / 7.0) as usize;
            t.chars().take(n.saturating_sub(1)).chain(['\u{2026}']).collect()
        })
    }

    fn texts(l: &Laid) -> Vec<&str> {
        l.parts.iter().filter_map(|(p, _)| if let Part::Text(t) = p { Some(t.as_str()) } else { None }).collect()
    }

    fn timer(text: &str) -> Option<TimerView> {
        Some(TimerView { text: text.into(), part: 0.5, paused: false })
    }

    fn song(title: &str) -> Option<Music> {
        Some(Music { title: title.into(), playing: true, art: None })
    }

    #[test]
    fn the_title_goes_first_then_the_capsule() {
        let live = Live { music: song("Blinding Lights"), ..Default::default() };
        let full = lay(&live, 1000.0).unwrap();
        assert_eq!(texts(&full), ["Blinding Lights"]);
        assert_eq!(full.w, 4.0 + 14.0 + 5.0 + 15.0 * 7.0 + 8.0);
        // Less room: cut, then only the artwork, then nothing.
        let cut = lay(&live, 90.0).unwrap();
        assert!(cut.w <= 90.0 && texts(&cut)[0].ends_with('\u{2026}'));
        let small = lay(&live, 60.0).unwrap();
        assert!(texts(&small).is_empty() && small.w == 22.0);
        assert_eq!(lay(&live, 20.0), None);
        // A very long one never takes more than its share.
        let long = lay(&Live { music: song(&"x".repeat(90)), ..Default::default() }, 1000.0).unwrap();
        assert!(long.w <= TITLE_MAX + 40.0);
        // A player that names no title: the artwork alone.
        assert!(texts(&lay(&Live { music: song(" "), ..Default::default() }, 1000.0).unwrap()).is_empty());
        for room in 0..400 {
            if let Some(l) = lay(&live, room as f32) {
                assert!(l.w <= room as f32);
            }
        }
    }

    #[test]
    fn what_shows_when_several_run() {
        let device = Some(Device { name: "AirPods Pro".into(), kind: BtKind::Headphones, level: 80 });
        let mut live = Live { device, timer: timer("9 min"), music: song("Song") };
        assert_eq!(texts(&lay(&live, 1000.0).unwrap()), ["AirPods Pro", "80%"]);
        assert_eq!(texts(&lay(&live, 80.0).unwrap()), ["80%"]);
        assert_eq!(lay(&live, 30.0).unwrap().parts, [(Part::Symbol('\u{E7F6}'), PAD)]);
        live.device = None;
        // The timer, with the music's artwork while there is room for it.
        let l = lay(&live, 1000.0).unwrap();
        assert!(texts(&l) == ["9 min"] && l.parts[0].0 == Part::Art);
        let l = lay(&live, l.w - 1.0).unwrap();
        assert!(texts(&l) == ["9 min"] && l.parts.len() == 2);
        assert_eq!(lay(&live, 30.0).unwrap().parts.len(), 1);
        live.timer = None;
        assert_eq!(texts(&lay(&live, 1000.0).unwrap()), ["Song"]);
        assert_eq!(lay(&Live::default(), 1000.0), None);
    }

    #[test]
    fn it_keeps_its_width_while_it_counts() {
        // (Figures of a proportional face: a 1 is narrower.)
        let w = |t: &str| {
            let live = Live { timer: timer(t), ..Default::default() };
            lay_out(&live, 1.0, 500.0, &|t| t.chars().map(|c| if c == '1' { 4.0 } else { 7.0 }).sum(), &|t, _| t.into()).unwrap().w
        };
        assert_eq!(w("0:11"), w("0:59"));
    }

    #[test]
    fn it_grows_shrinks_and_keeps_room_free() {
        let g = Gfx::new().unwrap();
        let fmt = g.text_format(13.0, DWRITE_FONT_WEIGHT_MEDIUM).unwrap();
        let mut c = Capsule::default();
        assert_eq!(c.place(&Live::default(), &g, &fmt, 1.0, 500.0), 0.0);
        let live = Live { timer: timer("9 min"), ..Default::default() };
        let keep = c.place(&live, &g, &fmt, 1.0, 500.0);
        assert!(keep > 40.0 && c.span(300.0, 1.0).is_some());
        if !motion_off() {
            assert!(c.animating());
        }
        let mut n = 0;
        while c.step(1.0 / 60.0, 1.0) {
            n += 1;
            assert!(n < 120, "it comes to rest");
        }
        assert!(!c.animating());
        let (a, b) = c.edges(300.0, 1.0);
        assert!((b - a - (keep - GAP)).abs() < 1.0 && b == 300.0 - GAP);
        // Over: the room stays free until it is gone, but it takes no click any more.
        let left = c.place(&Live::default(), &g, &fmt, 1.0, 500.0);
        assert!(c.span(300.0, 1.0).is_none() && (motion_off() || left > 40.0));
        while c.step(1.0 / 60.0, 1.0) {}
        assert_eq!(c.place(&Live::default(), &g, &fmt, 1.0, 500.0), 0.0);
        // An app with more menus: never wider than the room there is, not even on its way.
        c.place(&live, &g, &fmt, 1.0, 500.0);
        while c.step(1.0 / 60.0, 1.0) {}
        assert!(c.place(&live, &g, &fmt, 1.0, 40.0) <= 40.0);
        assert_eq!(c.place(&live, &g, &fmt, 1.0, 5.0), 0.0);
    }

    #[test]
    fn the_artwork_is_averaged() {
        // Left half white, right half black.
        let px: Vec<u8> = (0..8 * 8).flat_map(|i| if i % 8 < 4 { [255u8; 4] } else { [0, 0, 0, 255] }).collect();
        let a = Art { size: 8, px: std::sync::Arc::new(px) };
        let p = shrink(&a, 2);
        assert_eq!(p.data, [255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255]);
        assert_eq!(shrink(&a, 3).data.len(), 36);
        assert_eq!(shrink(&a, 20).data.len(), 1600);
        // (Fewer pixels than it says: no panic.)
        assert_eq!(shrink(&Art { size: 8, px: std::sync::Arc::new(vec![1; 10]) }, 4).data.len(), 64);
    }
}
