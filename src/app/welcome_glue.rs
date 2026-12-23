//! The welcome window (`ui/welcome`): when it opens, what its options change, and how a skipped
//! step is put back.

use std::cell::{Cell, RefCell};

use super::*;
use crate::config::{Accent, BarDisplays, DockDisplay, Theme};
use crate::ui::settings::Act;
use crate::ui::welcome::{self, Ask, Choices};

/// The first start has settled: the welcome window may come up.
pub(super) const TIMER_WELCOME: usize = 401;
const WELCOME_MS: u32 = 1400;

thread_local! {
    /// How things were when the open step was entered (what Skip goes back to).
    static BEFORE: RefCell<Option<Choices>> = const { RefCell::new(None) };
    /// The step to open at once the game is gone (it came in before the user was through).
    static DUE: Cell<Option<usize>> = const { Cell::new(None) };
}

impl App {
    /// Start: a new user (no config file until now) is welcomed.
    pub(super) fn welcome_start(&mut self) {
        if self.cfg.is_new() {
            DUE.with(|d| d.set(Some(0)));
            self.one_shot(TIMER_WELCOME, WELCOME_MS);
        }
    }

    /// Settings > General and the logo menu: the welcome window again.
    pub(super) fn open_welcome(&mut self) {
        self.open_welcome_at(0, true);
    }

    fn open_welcome_at(&mut self, step: usize, asked: bool) {
        if self.game_mode {
            return;
        }
        DUE.with(|d| d.set(None));
        self.preview_end();
        self.close_menu(false);
        self.close_panel(false);
        let (mon, s) = self.spotlight_space();
        welcome::open(&self.pal, mon, s, self.welcome_choices(), step, ctrl_hwnd(), asked);
    }

    /// `TIMER_WELCOME`: after a first start, or after the game that kept it away.
    pub(super) fn on_welcome_timer(&mut self) {
        self.kill(TIMER_WELCOME);
        // A game beside the Dock is in front: it keeps the keys (`set_stage` asks again).
        if self.fg_protected() {
            return;
        }
        if let Some(step) = DUE.with(|d| d.get()).filter(|_| !self.game_mode) {
            self.open_welcome_at(step, false);
        }
    }

    /// Game mode began: the window goes at once and comes back at the same step afterwards.
    pub(super) fn welcome_game(&mut self, on: bool) {
        if on {
            self.kill(TIMER_WELCOME);
            if welcome::dragging() {
                // What the slider shows so far is in the config: written with the rest.
                self.save_cfg();
            }
            if let Some(step) = welcome::close_now() {
                DUE.with(|d| d.set(Some(step)));
            }
        } else if DUE.with(|d| d.get()).is_some() {
            self.one_shot(TIMER_WELCOME, WELCOME_MS);
        }
    }

    /// Something the open window shows changed.
    pub(super) fn welcome_refresh(&mut self) {
        // (While one of its sliders is dragged it is ahead of the app.)
        let Some(shown) = welcome::choices().filter(|_| !welcome::dragging()) else { return };
        // What is saved, not an option Settings only previews.
        self.preview_swap();
        let mut c = self.welcome_choices();
        self.preview_swap();
        if Self::takeover_running() {
            // Not in config.ini yet: the switch stays where the user put it until it is.
            c.takeover = shown.takeover;
        }
        welcome::set_choices(c);
    }

    fn welcome_choices(&self) -> Choices {
        let c = &self.cfg;
        let swatch = |a: Accent| Accent::SWATCHES.iter().position(|x| *x == a).unwrap_or(0) as u8;
        let others = crate::system::topology::others();
        let (notify_busy, notify_error) = super::notify_glue::takeover_news();
        Choices {
            theme: match c.theme {
                Theme::Light => 0,
                Theme::Dark => 1,
                Theme::Auto => 2,
            },
            accent: swatch(c.accent),
            glass: c.glass_tint,
            icon_size: c.icon_size,
            mag: (c.magnification > 1.01).then_some(c.magnification),
            dock_mode: match c.dock_mode {
                DockMode::Smart => 0,
                DockMode::Always => 1,
                DockMode::AutoHide => 2,
            },
            displays: others.len() + 1,
            dock_display: match &c.dock_display {
                DockDisplay::Follow => 0,
                DockDisplay::Main => 1,
                DockDisplay::Id(id) => crate::system::topology::position(id, &others).map_or(1, |k| k as u8 + 2),
            },
            bar_size: if c.menubar_height < 23.0 {
                0
            } else if c.menubar_height < 26.5 {
                1
            } else {
                2
            },
            all_bars: c.menubar_displays == BarDisplays::All,
            hide_taskbar: c.hide_taskbar,
            battery: crate::system::controls::battery().is_some(),
            battery_pct: c.battery_percent,
            autostart: shell::autostart_enabled(),
            takeover: c.takeover,
            notify: c.notify_takeover,
            notify_busy,
            notify_failed: notify_error.is_some() && !c.notify_takeover,
        }
    }

    /// `WM_APP_WELCOME`: apply what the window asked for, in order.
    pub(super) fn on_welcome(&mut self) {
        for a in welcome::take_asks() {
            if self.game_mode {
                return;
            }
            match a {
                Ask::Step(_) => BEFORE.with(|b| *b.borrow_mut() = Some(self.welcome_choices())),
                Ask::Undo(step, now) => {
                    if let Some(was) = BEFORE.with(|b| b.borrow().clone()) {
                        for a in welcome::undo(step, &was, &now) {
                            self.welcome_do(a);
                        }
                    }
                }
                Ask::Closed => BEFORE.with(|b| *b.borrow_mut() = None),
                a => self.welcome_do(a),
            }
        }
    }

    fn welcome_do(&mut self, a: Ask) {
        match a {
            // The Magnification slider at its left end: off. (The action itself is a switch, so
            // only when it is on, and never left waiting for a frame.)
            Ask::Set(Act::MagOn, _) => {
                self.pending_setting = None;
                if self.cfg.magnification > 1.01 {
                    self.apply_setting(Act::MagOn, true);
                }
            }
            // A slider being dragged: on the next frame, as from System Settings.
            Ask::Set(a, false) => {
                self.pending_setting = Some(a);
                self.start_anim();
                return;
            }
            Ask::Set(a, true) => {
                self.pending_setting = None;
                self.apply_setting(a, true);
            }
            // These two end later; the window hears of it then.
            Ask::Takeover(on) => self.set_takeover(on),
            Ask::Notify(on) => self.set_notify_takeover(on),
            _ => return,
        }
        self.refresh_settings(false);
    }
}
