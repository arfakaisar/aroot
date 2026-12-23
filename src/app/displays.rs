//! The displays changed (plugged in, gone, another resolution or scale, back from sleep): when a
//! new layout is due, when the glass alone is enough, and displays kept by identity (ADR-038).

use super::*;
use crate::config::WidgetsDisplay;
use crate::system::{appbar, topology};

/// A burst of messages ends in one layout, this long after the last one.
const SETTLE_MS: u32 = 400;

/// The displays of the last layout.
#[derive(Default)]
pub(super) struct Seen {
    /// None = not known for sure: the next change is a full one.
    was: Option<topology::Fingerprint>,
    /// A change was reported and TIMER_RELAYOUT has not looked at it yet.
    stirred: bool,
    /// Whatever the displays look like, everything must be built again (DWM restarted).
    full: bool,
}

impl Seen {
    /// Before the first layout.
    pub(super) fn now() -> Seen {
        Seen { was: Some(topology::fingerprint()), ..Default::default() }
    }

    /// A layout runs. For another reason than the displays (a setting, a game over) it is still
    /// the one for `was`; in the middle of a change it may be for displays that are gone again
    /// a moment later.
    fn laid_out(&mut self) {
        if self.stirred {
            self.was = None;
        }
    }

    /// The displays have settled as `now`: the last layout still fits.
    fn settled(&mut self, now: &topology::Fingerprint) -> bool {
        self.stirred = false;
        !std::mem::take(&mut self.full) && self.was.as_ref() == Some(now)
    }
}

impl App {
    /// WM_DISPLAYCHANGE: displays came, went or changed.
    pub(super) fn display_changed(&mut self) {
        topology::changed();
        appbar::forget();
        self.seen.stirred = true;
        // Exclusive-fullscreen games switch the resolution: lay out once they are gone.
        if self.game_mode {
            self.pend.display = true;
        } else {
            self.one_shot(TIMER_RELAYOUT, SETTLE_MS);
        }
        // Monitor rects changed: whether a window fills its monitor may have too (own
        // fullscreen detection; also how a game that switched the resolution is seen).
        self.one_shot(TIMER_GAME1, 500);
    }

    /// WM_DPICHANGED. A window of ours that moved to a monitor of another scale (Settings, a
    /// genie overlay over another monitor's window, the Dock called there) changes nothing else:
    /// only a new scale of a display with a menu bar or the Dock does.
    pub(super) fn scale_changed(&mut self) {
        if (home_monitor().1 - self.scale).abs() >= 0.01 || self.bars_outdated() || self.dock_outdated() {
            self.display_changed();
        }
    }

    /// DWM restarted: every composition object is gone.
    pub(super) fn composition_lost(&mut self) {
        self.relayout_full();
        if self.game_mode {
            self.pend.display = true;
        } else {
            self.one_shot(TIMER_RELAYOUT, SETTLE_MS);
        }
    }

    /// The next TIMER_RELAYOUT does everything, also with the same displays as before.
    pub(super) fn relayout_full(&mut self) {
        self.seen.full = true;
    }

    /// `layout` runs.
    pub(super) fn layout_begins(&mut self) {
        self.seen.laid_out();
        self.keep_displays_by_id();
    }

    /// TIMER_RELAYOUT: the displays have settled.
    pub(super) fn displays_settled(&mut self) {
        if self.game_mode {
            self.pend.display = true;
            return;
        }
        // (Read again: Windows may have reported the change before the driver was through.)
        topology::changed();
        let now = topology::fingerprint();
        let same = self.seen.settled(&now) && home_monitor() == (self.mon, self.scale) && !self.bars_outdated() && !self.dock_outdated();
        if same {
            self.displays_same();
        } else {
            self.on_display_change();
        }
        // (A layout that has to wait for its turn starts over.)
        self.seen.was = (!self.seen.full).then_some(now);
        crate::system::health::check("display change");
    }

    /// Windows spoke of a display change (back from sleep, HDR on or off, a second message for
    /// the same change) but every display is where it was: menus stay open, nothing moves and the
    /// genie keeps its pictures. Only the glass starts over, since composition visuals can come
    /// back empty.
    fn displays_same(&mut self) {
        if crate::util::debug() {
            log("display change: the same displays, glass only");
        }
        if self.cfg.hide_taskbar && shell::taskbar_needs_hiding() {
            shell::hide_taskbar();
        }
        self.one_shot(TIMER_RESCAN_LATE, 1500);
        // (A display that was off for a moment: Explorer may have given its space away.)
        self.set_appbar_positions();
        self.genie.reset_gpu_failures();
        self.renew_glass();
        self.lens_check(true);
        self.render_all();
        self.start_anim();
    }

    /// Settings from before ADR-038 name a display `DISPLAY1`: its own id from now on, as long as
    /// that name still belongs to a display.
    fn keep_displays_by_id(&mut self) {
        let mut changed = false;
        if let DockDisplay::Id(id) = &mut self.cfg.dock_display {
            changed |= renew(id);
        }
        if let WidgetsDisplay::Id(id) = &mut self.cfg.widgets_display {
            changed |= renew(id);
        }
        if let Some(id) = &mut self.cfg.game_display {
            changed |= renew(id);
        }
        if let Some(id) = &mut self.dock_spot {
            renew(id);
        }
        if let Some(id) = &mut self.cfg.dock_last {
            changed |= renew(id);
        }
        if changed {
            self.save_cfg();
        }
    }
}

fn renew(id: &mut String) -> bool {
    match topology::migrated(id) {
        Some(new) => {
            log(&format!("display setting: {id} is {new}"));
            *id = new;
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layout_is_kept_only_for_the_displays_it_was_made_for() {
        let now = topology::fingerprint();
        let mut s = Seen::now();
        // Laid out again for a setting: still the same displays.
        s.laid_out();
        assert!(s.settled(&now));
        // In the middle of a change: nobody knows for which ones.
        s.stirred = true;
        s.laid_out();
        assert!(!s.settled(&now));
        // DWM restarted: everything, once.
        s = Seen::now();
        s.full = true;
        assert!(!s.settled(&now) && s.settled(&now));
        assert!(!Seen::default().settled(&now));
    }
}
