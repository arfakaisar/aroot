//! How a capture is followed (ADR-012, amendment "always at full rate"): at the display's own rate (at
//! most `glass_fps`) for as long as glass shows on it. It is never slowed down and never held, whatever
//! moves behind the glass and whether or not anybody is there. What differs is only how often the glass
//! is read back besides, which one can't see.

use std::time::{Duration, Instant};

/// Somebody did something with the glass or a window this recently: it is looked at with every frame.
const SETTLED_AFTER: Duration = Duration::from_millis(1500);

/// When the glass of one monitor was last touched, or a window there moved or came to the front.
pub(super) struct Pace(Instant);

impl Pace {
    pub fn new(now: Instant) -> Pace {
        Pace(now)
    }

    pub fn stir(&mut self, now: Instant) {
        self.0 = now;
    }

    /// Nothing but the backdrop has moved for a while.
    pub fn settled(&self, now: Instant) -> bool {
        now.duration_since(self.0) >= SETTLED_AFTER
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_touch_counts_for_a_moment() {
        let t = Instant::now();
        let mut p = Pace::new(t);
        assert!(!p.settled(t + SETTLED_AFTER / 2) && p.settled(t + SETTLED_AFTER));
        p.stir(t + SETTLED_AFTER);
        assert!(!p.settled(t + SETTLED_AFTER) && p.settled(t + 2 * SETTLED_AFTER));
    }
}
