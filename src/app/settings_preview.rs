//! Hovering a Dock option in System Settings shows it on the real Dock (size, magnification,
//! glass tint, icon style): after a short rest of the pointer, until it leaves the control.
//!
//! The option lives in `self.cfg` only while it is shown, and the saved values wait here.
//! Everything that writes config.ini or builds the Settings page swaps them back first
//! (`preview_swap`), so a crash or a quit in the middle never leaves a previewed value saved.
//! One-shot timers only while the pointer is on such a control; nothing in game mode.

use std::cell::RefCell;

use super::*;
use crate::config::{Config, WidgetStyle};
use crate::ui::settings::Act;

/// The pointer rested on an option, or moved along the slider being previewed.
pub(super) const TIMER_SETTINGS_HOVER: usize = 400;
/// The rest before an option shows, and between two steps along the same slider (ms).
const REST_MS: u32 = 150;
const STEP_MS: u32 = 24;

/// The values a preview may change.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Looks {
    icon_size: f32,
    magnification: f32,
    glass_tint: f32,
    icon_style: WidgetStyle,
}

impl Looks {
    fn of(c: &Config) -> Looks {
        Looks { icon_size: c.icon_size, magnification: c.magnification, glass_tint: c.glass_tint, icon_style: c.icon_style }
    }

    fn put(self, c: &mut Config) {
        c.icon_size = self.icon_size;
        c.magnification = self.magnification;
        c.glass_tint = self.glass_tint;
        c.icon_style = self.icon_style;
    }

    /// These values with option `a` chosen (rounded as `apply_setting` saves them). `last_mag`:
    /// what the Magnification switch goes back to.
    fn with(mut self, a: Act, last_mag: f32) -> Looks {
        match a {
            Act::IconSize(v) => self.icon_size = v.round(),
            Act::Mag(v) => self.magnification = (v * 100.0).round() / 100.0,
            Act::MagOn if self.magnification <= 1.01 => self.magnification = last_mag.max(1.2),
            Act::Glass(v) => self.glass_tint = (v * 100.0).round() / 100.0,
            Act::IconStyle(k) => self.icon_style = WidgetStyle::ALL[(k as usize).min(3)],
            _ => {}
        }
        self
    }
}

/// An option being shown.
struct Shown {
    act: Act,
    /// The values not in `cfg` now: the saved ones, or (during `preview_swap`) the shown ones.
    other: Looks,
    /// The Dock was brought up for it.
    raised: bool,
}

thread_local! {
    static SHOWN: RefCell<Option<Shown>> = const { RefCell::new(None) };
}

impl App {
    /// The pointer did something in the Settings window: start, move or end the preview.
    pub(super) fn settings_hover(&mut self) {
        let want = if self.game_mode { None } else { self.settings.as_ref().and_then(|s| s.hover_act()) };
        let shown = SHOWN.with(|s| s.borrow().as_ref().map(|s| s.act));
        match (want, shown) {
            (None, None) => self.kill(TIMER_SETTINGS_HOVER),
            (None, Some(_)) => self.preview_end(),
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) if a.same(b) => self.one_shot(TIMER_SETTINGS_HOVER, STEP_MS),
            (Some(_), Some(_)) => {
                self.preview_end();
                self.one_shot(TIMER_SETTINGS_HOVER, REST_MS);
            }
            // (Moving on inside the control waits again: only a rest shows it.)
            (Some(_), None) => self.one_shot(TIMER_SETTINGS_HOVER, REST_MS),
        }
    }

    /// `TIMER_SETTINGS_HOVER`: show the option under the pointer.
    pub(super) fn on_settings_hover(&mut self) {
        self.kill(TIMER_SETTINGS_HOVER);
        if self.game_mode || self.ui_hidden {
            return;
        }
        let Some(a) = self.settings.as_ref().and_then(|s| s.hover_act()) else { return self.preview_end() };
        let was = Looks::of(&self.cfg);
        let saved = SHOWN.with(|s| s.borrow().as_ref().map(|s| s.other)).unwrap_or(was);
        let new = saved.with(a, self.last_mag);
        if new == saved {
            // What is there already: nothing to show (and what was shown goes).
            return self.preview_end();
        }
        let raised = SHOWN.with(|s| s.borrow().as_ref().is_some_and(|s| s.raised)) || self.preview_raise(a);
        SHOWN.with(|s| *s.borrow_mut() = Some(Shown { act: a, other: saved, raised }));
        new.put(&mut self.cfg);
        if new != was {
            self.preview_apply(was);
        }
        if matches!(a, Act::Mag(_) | Act::MagOn) {
            // As if the pointer were over the Dock's middle (above the icons: no name label).
            let x = self.dock.geo.ov_w as f32 / 2.0;
            self.dock.on_move(x, -1.0);
            self.start_anim();
        }
        if let Some(st) = &mut self.settings {
            st.set_shown(Some(a));
        }
    }

    /// The keyboard changed the page under a resting pointer: an option that isn't there any more
    /// is not shown either.
    pub(super) fn preview_check(&mut self) {
        if SHOWN.with(|s| s.borrow().is_some()) && self.settings.as_ref().is_none_or(|s| s.hover_act().is_none()) {
            self.preview_end();
        }
    }

    /// An option seen only on the Dock is shown or being dragged: a Dock brought up for it stays.
    pub(super) fn settings_holds_dock(&self) -> bool {
        let on_dock = |a: Act| !matches!(a, Act::Glass(_));
        SHOWN.with(|s| s.borrow().as_ref().is_some_and(|s| on_dock(s.act)))
            || self.settings.as_ref().and_then(|s| s.dragging_act()).is_some_and(|a| matches!(a, Act::IconSize(_) | Act::Mag(_)))
    }

    /// Back to the saved values (the pointer left, the window closes, a game starts).
    pub(super) fn preview_end(&mut self) {
        self.kill(TIMER_SETTINGS_HOVER);
        let Some(p) = SHOWN.with(|s| s.borrow_mut().take()) else { return };
        let was = Looks::of(&self.cfg);
        p.other.put(&mut self.cfg);
        self.preview_clean(&p);
        if was != p.other {
            self.preview_apply(was);
        }
    }

    /// `a` is about to be applied for real. A preview of the same control ends without going
    /// back on screen first: what was shown becomes what is saved.
    pub(super) fn preview_drop(&mut self, a: Act) {
        if !SHOWN.with(|s| s.borrow().as_ref().is_some_and(|s| s.act.same(a))) {
            return self.preview_end();
        }
        self.kill(TIMER_SETTINGS_HOVER);
        if let Some(p) = SHOWN.with(|s| s.borrow_mut().take()) {
            p.other.put(&mut self.cfg);
            self.preview_clean(&p);
        }
    }

    /// Exchange the shown values in `cfg` for the saved ones; the same call puts them back.
    pub(super) fn preview_swap(&mut self) {
        SHOWN.with(|s| {
            if let Some(p) = &mut *s.borrow_mut() {
                let here = Looks::of(&self.cfg);
                p.other.put(&mut self.cfg);
                p.other = here;
            }
        });
    }

    /// What a preview did besides the values: the pretended pointer, the raised Dock, the mark.
    fn preview_clean(&mut self, p: &Shown) {
        if matches!(p.act, Act::Mag(_) | Act::MagOn) {
            self.dock.on_leave();
            self.start_anim();
        }
        if p.raised {
            self.arm_conceal(300);
        }
        if let Some(st) = &mut self.settings {
            st.set_shown(None);
        }
    }

    /// The Dock is hidden and `a` can only be seen on it: bring it up. true = it was.
    fn preview_raise(&mut self, a: Act) -> bool {
        if matches!(a, Act::Glass(_)) || self.revealed || !self.dock.wants_hidden() || self.dock_away.is_some() || self.dock_over_app() || self.dock_screen_off() {
            return false;
        }
        self.revealed = true;
        self.update_dock_visibility();
        true
    }

    /// Draw what differs from `was`, as a frame of the slider would (nothing is saved, windows
    /// don't make room).
    fn preview_apply(&mut self, was: Looks) {
        let now = Looks::of(&self.cfg);
        if (now.icon_size, now.magnification) != (was.icon_size, was.magnification) {
            self.relayout_dock();
            self.render_dock();
            self.start_anim();
        }
        if (now.glass_tint, now.icon_style) != (was.glass_tint, was.icon_style) {
            self.palette_drag = true;
            self.apply_palette();
            self.palette_drag = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shown_values_match_the_saved_ones() {
        let c = Config::default();
        let l = Looks::of(&c);
        assert_eq!(l.with(Act::IconSize(55.4), 1.5).icon_size, 55.0);
        assert_eq!(l.with(Act::Glass(0.333), 1.5).glass_tint, 0.33);
        let off = Looks { magnification: 1.0, ..l };
        assert_eq!(off.with(Act::MagOn, 1.6).magnification, 1.6);
        // The same values again are nothing to show.
        assert_eq!(l.with(Act::IconSize(c.icon_size), 1.5), l);
        // Putting the saved values back leaves the config as it was.
        let mut d = c.clone();
        l.with(Act::IconStyle(2), 1.5).with(Act::Mag(2.0), 1.5).put(&mut d);
        assert_ne!(Looks::of(&d), l);
        l.put(&mut d);
        assert_eq!(format!("{d:?}"), format!("{c:?}"));
    }
}
