//! Is the pointer on its way to the open preview card? On the way there it crosses the icons
//! beside its own: the card must not turn into theirs under it (menus treat their submenus so).

use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;

/// How long another icon waits for its card while the pointer heads for the open one.
pub(super) const WAIT_MS: u32 = 120;
/// The way of the last moments is its direction; one that didn't move for this long heads nowhere.
const TRAIL: Duration = Duration::from_millis(90);
/// Less than this (px) is a trembling hand.
const MIN_WAY: f32 = 3.0;

/// The pointer's way over the Dock (screen px).
#[derive(Default)]
pub(super) struct Aim {
    trail: Vec<(Instant, (f32, f32))>,
    /// The other icon's wait runs (one-shot timer).
    pub waiting: bool,
}

impl Aim {
    pub fn note(&mut self, now: Instant, at: (f32, f32)) {
        self.trail.retain(|p| now.saturating_duration_since(p.0) <= TRAIL);
        self.trail.push((now, at));
    }

    pub fn toward(&self, now: Instant, card: &RECT) -> bool {
        let mut recent = self.trail.iter().filter(|p| now.saturating_duration_since(p.0) <= TRAIL);
        match (recent.next(), recent.next_back()) {
            (Some(a), Some(b)) => heads_for(a.1, b.1, card),
            _ => false,
        }
    }
}

/// The line from `a` through `b` goes up and meets the lower edge of `card` (which is above
/// both). Mostly sideways is sliding along the Dock.
fn heads_for(a: (f32, f32), b: (f32, f32), card: &RECT) -> bool {
    let (dx, up) = (b.0 - a.0, a.1 - b.1);
    let bottom = card.bottom as f32;
    if up < MIN_WAY || dx.abs() > up * 2.5 || b.1 < bottom {
        return false;
    }
    let x = b.0 + dx * (b.1 - bottom) / up;
    // (A hand is no ruler.)
    let slack = (card.right - card.left) as f32 * 0.08;
    x >= card.left as f32 - slack && x <= card.right as f32 + slack
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARD: RECT = RECT { left: 300, top: 600, right: 700, bottom: 800 };

    #[test]
    fn up_to_the_card_or_along_the_dock() {
        // Straight up, and diagonally over the neighbour.
        assert!(heads_for((500.0, 900.0), (500.0, 890.0), &CARD));
        assert!(heads_for((600.0, 900.0), (590.0, 893.0), &CARD));
        assert!(heads_for((720.0, 900.0), (700.0, 885.0), &CARD));
        // Along the Dock, away from the card, down, past its corner, at rest.
        assert!(!heads_for((500.0, 900.0), (520.0, 899.0), &CARD));
        assert!(!heads_for((500.0, 900.0), (520.0, 894.0), &CARD));
        assert!(!heads_for((500.0, 880.0), (500.0, 895.0), &CARD));
        assert!(!heads_for((720.0, 900.0), (740.0, 885.0), &CARD));
        assert!(!heads_for((500.0, 900.0), (500.0, 899.0), &CARD));
    }

    #[test]
    fn a_pointer_that_stopped_heads_nowhere() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut a = Aim::default();
        assert!(!a.toward(t0, &CARD));
        for k in 0..5u64 {
            a.note(at(k * 8), (500.0, 900.0 - k as f32 * 4.0));
        }
        assert!(a.toward(at(40), &CARD));
        assert!(!a.toward(at(40 + 120), &CARD));
        // Only the last moments count: along the Dock first, then up.
        let mut a = Aim::default();
        for k in 0..20u64 {
            a.note(at(k * 8), (300.0 + k as f32 * 10.0, 900.0));
        }
        assert!(!a.toward(at(160), &CARD));
        for k in 0..12u64 {
            a.note(at(260 + k * 8), (490.0, 900.0 - k as f32 * 5.0));
        }
        assert!(a.toward(at(350), &CARD));
        assert!(a.trail.len() <= 13);
    }
}
