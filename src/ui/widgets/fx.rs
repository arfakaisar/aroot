//! Micro-animation state of one control: springs for the hover highlight, the press, the on/off
//! state and the shown value (slider level, segment). Each keeps its velocity when the target
//! flips mid-way (a quick double toggle never jumps).

use crate::ui::motion::{smooth, step, Curve};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fx {
    pub hover: f32,
    pub hv: f32,
    pub press: f32,
    pub pv: f32,
    pub on: f32,
    pub ov: f32,
    pub val: f32,
    pub vv: f32,
}

/// Where a control's animation heads: hover, press, on (0/1 each), value, and whether the value
/// follows the pointer right now (a drag: no lag).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Target {
    pub hover: f32,
    pub press: f32,
    pub on: f32,
    pub val: f32,
    pub dragging: bool,
}

/// The curves of one step (made once per frame, not per control).
pub struct Curves {
    hover_in: Curve,
    hover_out: Curve,
    press_in: Curve,
    press_out: Curve,
    flip: Curve,
    glide: Curve,
}

impl Curves {
    pub fn now() -> Curves {
        Curves {
            hover_in: smooth(0.12),
            hover_out: smooth(0.28),
            // Press: in fast, out with a little spring (the control pops back).
            press_in: smooth(0.1),
            press_out: Curve::new(0.42, 0.32).tamed(),
            flip: Curve::new(0.36, 0.22).tamed(),
            glide: smooth(0.26),
        }
    }
}

impl Fx {
    /// A control that just appeared: already where it should be.
    pub fn rest(t: &Target) -> Fx {
        Fx { hover: t.hover, press: t.press, on: t.on, val: t.val, ..Default::default() }
    }

    pub fn at_rest_on(&self, t: &Target) -> bool {
        self.hover == t.hover && self.press == t.press && self.on == t.on && self.val == t.val && self.hv == 0.0 && self.pv == 0.0 && self.ov == 0.0 && self.vv == 0.0
    }

    /// Advance by `dt` seconds towards `t`. true = still moving.
    pub fn step(&mut self, t: &Target, c: &Curves, dt: f32) -> bool {
        let (hc, pc) = (if t.hover > self.hover { c.hover_in } else { c.hover_out }, if t.press > self.press { c.press_in } else { c.press_out });
        let mut moving = step(&mut self.hover, &mut self.hv, t.hover, hc, dt, 0.003);
        moving |= step(&mut self.press, &mut self.pv, t.press, pc, dt, 0.003);
        moving |= step(&mut self.on, &mut self.ov, t.on, c.flip, dt, 0.002);
        if t.dragging || t.val < 0.0 || self.val < 0.0 {
            // Dragging: the knob is the pointer (no lag). No selection: nothing glides.
            self.val = t.val;
            self.vv = 0.0;
        } else {
            moving |= step(&mut self.val, &mut self.vv, t.val, c.glide, dt, 0.001);
        }
        moving
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settles_on_its_target() {
        let c = Curves::now();
        let t = Target { on: 1.0, ..Default::default() };
        let mut f = Fx::rest(&Target::default());
        assert!(!f.at_rest_on(&t));
        let mut frames = 0;
        while f.step(&t, &c, 1.0 / 60.0) {
            frames += 1;
            assert!(frames < 240, "a switch flip settles within 4 s");
        }
        assert!(f.at_rest_on(&t));
        assert!(frames > 3, "and it moves over several frames, not in one jump");
    }

    #[test]
    fn a_drag_follows_without_lag() {
        let c = Curves::now();
        let mut f = Fx::rest(&Target { val: 0.2, ..Default::default() });
        let t = Target { val: 0.8, dragging: true, ..Default::default() };
        f.step(&t, &c, 1.0 / 60.0);
        assert_eq!(f.val, 0.8);
    }
}
