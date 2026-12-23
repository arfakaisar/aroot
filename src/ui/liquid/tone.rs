//! Small glass (the menu bar's, the Dock, widgets) turns light or dark with what lies behind it,
//! whatever the theme (macOS: small glass flips, big glass only adapts). This is the decision and
//! the soft change; the brightness comes from the asynchronous readback (`probe`).

use std::time::{Duration, Instant};

/// Where the glass turns, as the mean encoded luma behind it: (to dark below, to light above)
/// in Light mode, and the same in Dark mode. Between the two it keeps what it has, and the theme
/// has the benefit of the doubt: it takes a really dark backdrop to turn light glass dark.
const TURN_LIGHT: (f32, f32) = (0.34, 0.46);
const TURN_DARK: (f32, f32) = (0.54, 0.66);
/// What is behind has to stay that way this long (a video cut, a window dragged across).
const HOLD: Duration = Duration::from_millis(250);
/// The change from one look to the other.
const FADE: f32 = 0.30;

/// Should the glass be dark over a backdrop of luma `l`, being `now` (dark) at the moment?
fn decide(l: f32, theme_dark: bool, now: bool) -> bool {
    let (dark_below, light_above) = if theme_dark { TURN_DARK } else { TURN_LIGHT };
    if l < dark_below {
        true
    } else if l > light_above {
        false
    } else {
        now
    }
}

/// What a reading asks for.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Turn {
    /// Nothing to do.
    Stay,
    /// Look again in this long (`Tone::check`).
    Wait(Duration),
    /// The look changes: fade to it (`step`).
    Fade,
    /// The first reading says the other look: shown at once.
    Now,
}

pub(super) struct Tone {
    /// Follows the backdrop (the owner of the glass draws its content to match).
    adaptive: bool,
    theme: bool,
    /// The look it has or fades to.
    dark: bool,
    /// 0 = light .. 1 = dark, as shown.
    shown: f32,
    luma: Option<f32>,
    since: Option<Instant>,
}

impl Tone {
    pub fn new(dark: bool) -> Tone {
        Tone { adaptive: false, theme: dark, dark, shown: dark as u8 as f32, luma: None, since: None }
    }

    pub fn adaptive(&self) -> bool {
        self.adaptive
    }

    /// The theme (or the opt-in) changed: the look for it over the same backdrop, at once.
    pub fn set(&mut self, theme_dark: bool, adaptive: bool) {
        if (theme_dark, adaptive) == (self.theme, self.adaptive) {
            return;
        }
        (self.theme, self.adaptive) = (theme_dark, adaptive);
        self.dark = match self.luma {
            Some(l) if adaptive => decide(l, theme_dark, theme_dark),
            _ => theme_dark,
        };
        self.snap();
    }

    /// Nothing to find out soon: the theme's look, or one reading came already.
    pub fn known(&self) -> bool {
        !self.adaptive || self.luma.is_some()
    }

    /// Over something else entirely from here on (another display): the next reading decides at
    /// once, as the first one does.
    pub fn forget(&mut self) {
        (self.luma, self.since) = (None, None);
    }

    pub fn theme(&self) -> bool {
        self.theme
    }

    /// The look its content should match.
    pub fn is_dark(&self) -> bool {
        self.shown >= 0.5
    }

    /// 0 = light .. 1 = dark, eased.
    pub fn mix(&self) -> f32 {
        self.shown * self.shown * (3.0 - 2.0 * self.shown)
    }

    pub fn reading(&mut self, luma: f32, now: Instant) -> Turn {
        let first = self.luma.replace(luma).is_none();
        if first && self.adaptive && decide(luma, self.theme, self.dark) != self.dark {
            self.dark = !self.dark;
            self.snap();
            return Turn::Now;
        }
        self.check(now)
    }

    /// The last reading looked at again (nothing changed since, so no new one comes).
    pub fn check(&mut self, now: Instant) -> Turn {
        let Some(l) = self.luma.filter(|_| self.adaptive) else { return Turn::Stay };
        if decide(l, self.theme, self.dark) == self.dark {
            self.since = None;
            return Turn::Stay;
        }
        let held = now.duration_since(*self.since.get_or_insert(now));
        if held < HOLD {
            return Turn::Wait(HOLD - held);
        }
        self.since = None;
        self.dark = !self.dark;
        Turn::Fade
    }

    /// Waiting for the backdrop to settle.
    pub fn waiting(&self) -> bool {
        self.since.is_some()
    }

    pub fn fading(&self) -> bool {
        self.shown != self.dark as u8 as f32
    }

    /// The end of the fade now (the glass isn't seen).
    pub fn snap(&mut self) {
        self.shown = self.dark as u8 as f32;
        self.since = None;
    }

    /// One step of `dt` seconds. true = it just passed the middle: the content changes now.
    pub fn step(&mut self, dt: f32) -> bool {
        let was = self.is_dark();
        let d = dt / FADE;
        self.shown = if self.dark { (self.shown + d).min(1.0) } else { (self.shown - d).max(0.0) };
        self.is_dark() != was
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_with_hysteresis_and_the_theme_first() {
        // Light mode: mid greys stay light, a dark wallpaper turns it, and it takes more than
        // the same grey to turn it back.
        assert!(!decide(0.40, false, false) && decide(0.30, false, false));
        assert!(decide(0.40, false, true) && !decide(0.50, false, true));
        // Dark mode: the other way round.
        assert!(decide(0.60, true, true) && !decide(0.70, true, true));
        assert!(!decide(0.60, true, false) && decide(0.50, true, false));
    }

    #[test]
    fn waits_fades_and_tells_once() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut t = Tone::new(false);
        assert_eq!(t.reading(0.05, t0), Turn::Stay, "not adaptive: the theme's look");
        let mut t = Tone::new(false);
        t.set(false, true);
        assert_eq!(t.reading(0.9, t0), Turn::Stay);
        // A dark moment shorter than the hold changes nothing.
        assert_eq!(t.reading(0.1, at(10)), Turn::Wait(HOLD));
        assert!(t.waiting());
        assert_eq!(t.reading(0.9, at(100)), Turn::Stay);
        assert!(!t.waiting());
        // Dark for good: looked at again by the timer, then it fades.
        assert_eq!(t.reading(0.1, at(200)), Turn::Wait(HOLD));
        assert_eq!(t.check(at(450)), Turn::Fade);
        assert!(t.fading() && !t.is_dark());
        let told = (0..40).filter(|_| t.step(0.016)).count();
        assert_eq!(told, 1, "the content is told once, half way");
        assert!(t.is_dark() && !t.fading() && t.mix() == 1.0);
    }

    #[test]
    fn first_reading_and_theme_change_snap() {
        let mut t = Tone::new(false);
        t.set(false, true);
        assert_eq!(t.reading(0.1, Instant::now()), Turn::Now);
        assert!(t.is_dark() && !t.fading());
        // Dark mode over the same backdrop: dark; back to Light mode: still dark (what is behind).
        t.set(true, true);
        assert!(t.is_dark() && t.theme());
        t.set(false, true);
        assert!(t.is_dark() && !t.theme());
        // Opted out: the theme.
        t.set(false, false);
        assert!(!t.is_dark());
    }
}
