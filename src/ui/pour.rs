//! Glass that pours out of the Dock (ADR-048): an icon's menu, its window previews and a folder's
//! stack rise out of the plate like a drop, hang on to it by a neck for a moment and part from it.
//! Closing, the neck forms again and they flow back.
//!
//! One liquid, two windows: the popup's own glass window shows what lies over the popup's place,
//! a second one (`app::pour_glue`) what lies between that and the plate. It sits right behind the
//! Dock's icons, so the neck goes behind them, never over them. Both draw the same distance field
//! (`liquid::Pour`), so there is no seam. This file is the motion alone: where everything is at a
//! given moment, and how solid the content is.
//!
//! Only Liquid Glass can melt shapes: without it, and with Reduce Motion, popups fade as before.

use std::time::Instant;

use windows::Win32::Foundation::RECT;

use crate::ui::gfx::{glass_corner, glass_exponent};
use crate::ui::liquid::Pour;
use crate::ui::motion::{ease_in_out, ease_out, since, smoothstep};

/// The opening, in ms: the body is in its place by `BODY`, its content fully there by `SOLID` (as soon
/// as a menu always was), the neck parts at about 120 and what is left of it is gone at the end.
const OPEN: f32 = 170.0;
const BODY: f32 = 84.0;
const SOLID: f32 = 90.0;
/// The way back takes less than the menus' fade out did.
const CLOSE: f32 = 150.0;
/// Closing, the content is gone this soon (ms), before the glass draws in.
const CLEAR: f32 = 60.0;
/// How far the glass between the two reaches into the plate (DIP).
const FADE: f32 = 14.0;

/// Where a popup pours from: the Dock as it is now (screen px).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Source {
    pub plate: RECT,
    pub radius: f32,
    /// Middle and width of the icon it belongs to, as drawn.
    pub x: f32,
    pub w: f32,
    /// Display scale.
    pub s: f32,
    /// The outline of glass in this look (`gfx::Palette`): rim light, its other side's share, contour.
    pub rim: (f32, f32),
    pub contour: f32,
}

/// One popup pouring out or flowing back.
#[derive(Clone, Copy, Debug)]
pub struct Run {
    src: Source,
    /// Where the popup is at rest, and its corner radius.
    to: RECT,
    radius: f32,
    t0: Instant,
    /// Moment of the opening (ms, 0..=OPEN) and solidity of the content it started from.
    from: f32,
    solid: f32,
    back: bool,
}

/// What a frame of it looks like.
#[derive(Clone, Copy, Debug)]
pub struct Step {
    pub at: f32,
    /// Opacity of the content.
    pub solid: f32,
    pub running: bool,
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    // (Exactly `b` at the end.)
    a * (1.0 - t) + b * t
}

/// `t` ms on its way from `a` to `b`, 0..1.
fn part(t: f32, a: f32, b: f32) -> f32 {
    ((t - a) / (b - a)).clamp(0.0, 1.0)
}

/// A neck fits between them: the popup hangs over its icon, neither on the plate nor far above it.
fn fits(src: &Source, to: &RECT) -> bool {
    let gap = (src.plate.top - to.bottom) as f32;
    (3.0 * src.s..=80.0 * src.s).contains(&gap) && src.x > to.left as f32 - src.w && src.x < to.right as f32 + src.w
}

/// Distance to an outline around `c` and to two of them melted within `k`, as the shader's `outline`
/// and `melt` (`ui::liquid`): `half` size, `r` and `e` = size and exponent of its corners.
fn outline((x, y): (f32, f32), c: (f32, f32), half: (f32, f32), r: f32, e: f32) -> f32 {
    let r = r.max(1e-3);
    let (dx, dy) = ((x - c.0).abs() - half.0 + r, (y - c.1).abs() - half.1 + r);
    if dx <= 0.0 || dy <= 0.0 {
        return dx.max(dy) - r;
    }
    let (u, v) = (dx / r, dy / r);
    let k = (u.powf(e) + v.powf(e)).max(1e-12);
    let g = k.powf(1.0 / e - 1.0);
    ((k.powf(1.0 / e) - 1.0) * r) / (u.powf(e - 1.0) * g).hypot(v.powf(e - 1.0) * g).max(1e-4)
}

fn melt(a: f32, b: f32, k: f32) -> f32 {
    let h = (k - (a - b).abs()).max(0.0) / k;
    a.min(b) - h * h * k * 0.25
}

impl Run {
    /// A popup at `to` comes out of `src`. None where a neck makes no sense: it lies on the plate or
    /// far from it. `last` = the same popup was just flowing back: it turns round where it is.
    pub fn open(src: Source, to: RECT, radius: f32, last: Option<Run>) -> Option<Run> {
        let (w, h) = ((to.right - to.left) as f32, (to.bottom - to.top) as f32);
        if !fits(&src, &to) || w < 40.0 * src.s || h < 16.0 * src.s {
            return None;
        }
        let new = Run { src, to, radius, t0: crate::ui::motion::now(), from: 0.0, solid: 0.0, back: false };
        Some(match last.filter(|l| l.back && l.to == to && (l.src.x - src.x).abs() < src.w) {
            Some(l) => {
                let s = l.step();
                Run { from: s.at, solid: s.solid, ..new }
            }
            None => new,
        })
    }

    /// The popup closes: back into the Dock from wherever it is (`src` = the Dock now).
    pub fn back(self, src: Source) -> Run {
        let s = self.step();
        Run { src, from: s.at, solid: s.solid, back: true, t0: crate::ui::motion::now(), ..self }
    }

    /// One that rests in its place closes.
    pub fn close(src: Source, to: RECT, radius: f32) -> Option<Run> {
        Some(Run { from: OPEN, solid: 1.0, back: true, ..Self::open(src, to, radius, None)? })
    }

    /// The popup changed its size while it came out (a stack's list filled in).
    /// false = no neck fits there any more.
    pub fn aim(&mut self, to: RECT) -> bool {
        self.to = to;
        fits(&self.src, &to)
    }

    pub fn closing(&self) -> bool {
        self.back
    }

    pub fn source(&self) -> &Source {
        &self.src
    }

    pub fn step(&self) -> Step {
        self.step_at(since(self.t0) * 1000.0)
    }

    /// `--pour-render`: `ms` after it started.
    #[cfg(aroot_dev)]
    pub fn moment(&self, ms: f32) -> Step {
        self.step_at(ms)
    }

    #[cfg(aroot_dev)]
    pub fn radius(&self) -> f32 {
        self.radius
    }

    fn step_at(&self, ms: f32) -> Step {
        if self.back {
            let at = (self.from - ms * OPEN / CLOSE).max(0.0);
            Step { at, solid: self.solid * (1.0 - smoothstep(0.0, CLEAR, ms)), running: at > 0.0 }
        } else {
            let at = (self.from + ms).min(OPEN);
            let solid = if self.from > 0.0 { smoothstep(0.0, CLEAR, ms) } else { smoothstep(SOLID * 0.6, SOLID, at) };
            Step { at, solid: mix(self.solid, 1.0, solid), running: at < OPEN }
        }
    }

    /// The glass at that moment. `light` = how much of the outline it draws itself.
    pub fn shape(&self, at: f32, light: f32) -> Pour {
        let (src, s) = (&self.src, self.src.s);
        let (l, t, r, b) = (self.to.left as f32, self.to.top as f32, self.to.right as f32, self.to.bottom as f32);
        let plate = [src.plate.left as f32, src.plate.top as f32, (src.plate.right - src.plate.left) as f32, (src.plate.bottom - src.plate.top) as f32];
        // The drop it starts as lies in the plate, under the icon (as far as the popup reaches: one at
        // the edge of the screen was moved aside).
        let w0 = src.w.min((r - l) * 0.8).min(plate[2]);
        let cx = src.x.clamp(l + w0 / 2.0, r - w0 / 2.0);
        let (t0, b0) = (plate[1] + 3.0 * s, plate[1] + (plate[3] * 0.7).min(w0));
        // It rises first, its lower end right behind, and spreads as it comes free.
        let (up, wide, off) = (ease_out(part(at, 0.0, BODY)), ease_out(part(at, 5.0, BODY)), ease_out(part(at, 3.0, BODY * 0.8)));
        let (x0, x1) = (mix(cx - w0 / 2.0, l, wide), mix(cx + w0 / 2.0, r, wide));
        let (y0, y1) = (mix(t0, t, up), mix(b0, b, off));
        let (w, h) = (x1 - x0, y1 - y0);
        // Round as a drop, then the popup's own corners.
        let half = w.min(h) / 2.0;
        let shaped = part(at, 0.0, BODY);
        let corner = (mix(half, glass_corner(self.radius, r - l, b - t).min(half), shaped), mix(2.0, glass_exponent(self.radius, r - l, b - t), shaped));
        // The neck: narrower than the icon, thinner and thinner, parted, drawn back.
        let gap = (plate[1] - b).max(1.0);
        let k = (gap * 0.95).clamp(7.0 * s, 16.0 * s);
        let wide0 = (src.w * 0.42).min((r - l) * 0.35);
        let thin = part(at, 0.0, 118.0);
        // (It starts within the drop: at first nothing shows above the plate.)
        let neck = mix(wide0, 0.0, ease_in_out(thin)) * part(at, 0.0, 10.0) - k * smoothstep(104.0, OPEN, at);
        let deep = neck.max(0.0) + k;
        // The drop swells out of the plate with a soft foot, lost as it comes free of it (else a web
        // as wide as the popup would hang between the two).
        let foot = part(at, 0.0, 10.0) * smoothstep(0.0, 14.0 * s, y1 - plate[1]);
        let nx = src.x.clamp(l + self.radius + wide0.min((r - l) / 2.0 - self.radius), r - self.radius - wide0.min((r - l) / 2.0 - self.radius));
        let px = src.x.clamp(plate[0] + src.radius, plate[0] + plate[2] - src.radius);
        Pour {
            body: [x0, y0, w, h],
            corner,
            radius: self.radius,
            plate,
            plate_r: src.radius,
            neck: [mix(cx, nx, wide), (y1 - deep).max((y0 + y1) / 2.0), px, plate[1] + deep],
            half: neck,
            k,
            join: k * mix(0.35, 1.1, foot),
            fade: FADE * s,
            light,
            rim: src.rim,
            contour: src.contour,
            s,
        }
    }

    /// Where the liquid crosses the plate's edge (screen x): the plate's own rim light has a gap
    /// there, or a line would part the two.
    pub fn mouth(&self, at: f32) -> Option<(f32, f32)> {
        let p = self.shape(at, 0.0);
        let [x, y, w, h] = p.body;
        let top = p.plate[1];
        // What crosses the edge there (the plate's own distance is 0 along it): the shader's field.
        let glass = |px: f32| {
            let body = outline((px, top), (x + w / 2.0, y + h / 2.0), (w / 2.0, h / 2.0), p.corner.0, p.corner.1);
            let (a, b) = ((p.neck[0], p.neck[1]), (p.neck[2] - p.neck[0], p.neck[3] - p.neck[1]));
            let t = (((px - a.0) * b.0 + (top - a.1) * b.1) / (b.0 * b.0 + b.1 * b.1).max(1e-3)).clamp(0.0, 1.0);
            let neck = (px - a.0 - b.0 * t).hypot(top - a.1 - b.1 * t) - p.half;
            melt(melt(body, neck, p.k), melt(0.0, neck, p.k * 1.25), p.join) < -p.s
        };
        let (from, wide) = ([x + w / 2.0, p.neck[2]].into_iter().find(|&m| glass(m))?, w / 2.0 + p.half.max(0.0) + self.src.w + 3.0 * p.k);
        // Out to where it ends on either side.
        let end = |dir: f32| {
            let (mut a, mut b) = (0.0, wide);
            for _ in 0..12 {
                let m = (a + b) / 2.0;
                if glass(from + dir * m) {
                    a = m;
                } else {
                    b = m;
                }
            }
            from + dir * a
        };
        Some((end(-1.0), end(1.0)))
    }

    /// The window of the glass between the popup and the plate (screen px): x, y, w, h.
    pub fn gap_rect(&self) -> (i32, i32, i32, i32) {
        let (to, plate, s) = (&self.to, &self.src.plate, self.src.s);
        // (Wide enough for the neck's feet on the plate.)
        let feet = self.src.w / 2.0 + 40.0 * s;
        let l = to.left.min((self.src.x - feet) as i32) - (4.0 * s) as i32;
        let r = to.right.max((self.src.x + feet) as i32) + (4.0 * s) as i32;
        (l, to.bottom, r - l, plate.top + (FADE * s) as i32 - to.bottom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(x: f32) -> Source {
        Source { plate: RECT { left: 600, top: 1000, right: 1400, bottom: 1056 }, radius: 18.0, x, w: 44.0, s: 1.0, rim: (0.34, 0.8), contour: 0.1 }
    }

    const MENU: RECT = RECT { left: 875, top: 760, right: 1125, bottom: 990 };

    fn at(r: &Run, ms: f32) -> Pour {
        r.shape(r.step_at(ms).at, 1.0)
    }

    #[test]
    fn it_ends_exactly_in_its_place() {
        for x in [1000.0, 880.0, 840.0] {
            let r = Run::open(src(x), MENU, 12.0, None).unwrap();
            let end = at(&r, 1000.0);
            assert_eq!(end.body, [875.0, 760.0, 250.0, 230.0]);
            assert_eq!(end.corner, (glass_corner(12.0, 250.0, 230.0), glass_exponent(12.0, 250.0, 230.0)));
            // Nothing is left of the neck (it adds nothing once it is thinner than -k).
            assert!(end.half <= -end.k);
            let s = r.step_at(1000.0);
            assert!(s.solid == 1.0 && !s.running);
        }
    }

    #[test]
    fn it_is_never_slower_than_the_fade_it_replaces() {
        let r = Run::open(src(1000.0), MENU, 12.0, None).unwrap();
        // The menu can be read after 90 ms as before, and the glass is there by then.
        assert_eq!(r.step_at(90.0).solid, 1.0);
        let b = at(&r, 90.0).body;
        assert!((b[0] - 875.0).abs() < 1.0 && (b[1] - 760.0).abs() < 1.0 && (b[2] - 250.0).abs() < 1.0);
        assert!(!r.step_at(181.0).running);
        // Back: under the 160 ms of the fade out.
        let c = Run::close(src(1000.0), MENU, 12.0).unwrap();
        assert_eq!(c.step_at(0.0).at, OPEN);
        assert!(c.step_at(61.0).solid == 0.0 && !c.step_at(151.0).running);
    }

    #[test]
    fn it_starts_inside_the_plate() {
        let r = Run::open(src(1000.0), MENU, 12.0, None).unwrap();
        let p = at(&r, 0.0);
        assert!(p.body[1] >= 1000.0 && p.body[1] + p.body[3] <= 1056.0);
        assert!(r.step_at(0.0).solid == 0.0);
    }

    #[test]
    fn the_body_only_grows_and_the_neck_only_thins() {
        let r = Run::open(src(900.0), MENU, 12.0, None).unwrap();
        let mut last = at(&r, 0.0);
        for ms in 1..=175 {
            let p = at(&r, ms as f32);
            assert!(p.body[1] <= last.body[1] && p.body[2] >= last.body[2] - 1e-3 && (ms <= 10 || p.half <= last.half + 1e-3), "{ms}");
            // It never leaves the area its two windows show.
            let (gx, _, gw, _) = r.gap_rect();
            assert!(p.body[0] >= gx as f32 && p.body[0] + p.body[2] <= (gx + gw) as f32);
            assert!(p.body[1] + p.body[3] >= MENU.bottom as f32 - 1e-3 || p.body[0] >= 875.0);
            last = p;
        }
    }

    #[test]
    fn turning_round_does_not_jump() {
        let r = Run::open(src(1000.0), MENU, 12.0, None).unwrap();
        for ms in [10.0, 45.0, 80.0, 130.0, 300.0] {
            let was = r.step_at(ms);
            let c = Run { from: was.at, solid: was.solid, back: true, ..r };
            let now = c.step_at(0.0);
            assert!((now.at - was.at).abs() < 1e-3 && (now.solid - was.solid).abs() < 1e-3);
            // And forward again.
            let was = c.step_at(20.0);
            let o = Run { from: was.at, solid: was.solid, back: false, ..c };
            let now = o.step_at(0.0);
            assert!((now.at - was.at).abs() < 1e-3);
            if was.at > 0.0 {
                assert!((now.solid - was.solid).abs() < 1e-3);
            }
            assert_eq!(o.step_at(500.0).solid, 1.0);
        }
    }

    #[test]
    fn no_neck_where_none_fits() {
        let at = |bottom: i32| Run::open(src(1000.0), RECT { bottom, ..MENU }, 12.0, None).is_some();
        // On the plate (a menu as tall as the display) or far above it: the plain fade.
        assert!(at(990) && at(965) && !at(1000) && !at(1020) && !at(900));
        // Nor one that hangs somewhere else.
        assert!(Run::open(src(700.0), MENU, 12.0, None).is_none());
        // A list that grew down onto the Dock.
        let mut r = Run::open(src(1000.0), MENU, 12.0, None).unwrap();
        assert!(r.aim(MENU) && !r.aim(RECT { bottom: 1020, ..MENU }));
    }

    #[test]
    fn a_popup_moved_aside_keeps_its_neck_on_the_icon() {
        // The icon at the edge of the screen: the menu lies to its right.
        let to = RECT { left: 660, top: 760, right: 910, bottom: 990 };
        let r = Run::open(Source { x: 640.0, ..src(0.0) }, to, 12.0, None).unwrap();
        for ms in [0.0, 30.0, 60.0, 90.0, 120.0] {
            let p = at(&r, ms);
            assert!(p.neck[0] >= p.body[0] && p.neck[0] <= p.body[0] + p.body[2], "in the body at {ms}");
            assert!((p.neck[2] - 640.0).abs() < 1.0, "under the icon at {ms}");
        }
    }

    /// The plate's rim light is out only where liquid crosses the plate's edge.
    #[test]
    fn the_plate_opens_for_the_liquid() {
        let r = Run::open(src(1000.0), MENU, 12.0, None).unwrap();
        assert_eq!(r.mouth(0.0), None);
        for ms in [20.0, 60.0, 100.0] {
            let (a, b) = r.mouth(ms).unwrap();
            assert!(a < 1000.0 && b > 1000.0 && b - a < 150.0, "{ms}: {a} {b}");
        }
        assert_eq!(r.mouth(OPEN), None);
    }
}
