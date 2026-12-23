//! Popups that pour out of the Dock (ADR-048, `ui::pour`): where from, and the glass between the
//! popup and the plate. That is a click-through window of its own right behind the Dock's icons, on
//! the screen only while something pours.

use super::*;
use crate::ui::pour::{Run, Source};

#[derive(Default)]
pub(super) struct PourState {
    /// The glass between the two (made with the first pour), and whether it shows.
    neck: Option<GlassHost>,
    shown: bool,
}

impl PourState {
    pub(super) fn owns(&self, h: HWND) -> bool {
        self.neck.as_ref().is_some_and(|n| n.hwnd == h)
    }

    pub(super) fn recover(&mut self, bd: Option<&Backdrop>) {
        if let Some(n) = &mut self.neck {
            n.recover(bd);
        }
    }

    pub(super) fn set_dark(&mut self, dark: bool) {
        if let Some(n) = &mut self.neck {
            n.set_dark(dark);
        }
    }

    /// Show what lies between the popup and the plate now; `icons` = the Dock's window with them.
    fn show(&mut self, run: &Run, icons: HWND) {
        let Some(n) = &mut self.neck else { return };
        let (x, y, w, h) = run.gap_rect();
        let p = run.shape(run.step().at, 1.0);
        // Placed anew it draws once with that, else here.
        n.pour(Some(p), self.shown);
        n.place(x, y, w, h, 0.0, false);
        if self.shown {
            return;
        }
        self.shown = true;
        n.set_opacity(1.0);
        unsafe {
            let _ = SetWindowPos(n.hwnd, Some(icons), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW);
        }
        n.shown();
    }

    /// true = it was on the screen until now.
    fn hide(&mut self) -> bool {
        if !std::mem::take(&mut self.shown) {
            return false;
        }
        if let Some(n) = &self.neck {
            unsafe {
                let _ = ShowWindow(n.hwnd, SW_HIDE);
            }
            n.set_opacity(0.0);
            n.pour(None, false);
        }
        true
    }
}

impl App {
    /// The Dock as something to pour out of at `x`, from an icon drawn `w` wide. None = popups fade:
    /// the setting is off, no Liquid Glass (Reduce Transparency, contrast themes, a game), Reduce
    /// Motion, or the Dock is not in its place.
    fn pour_source(&mut self, x: i32, w: f32) -> Option<Source> {
        let still = !self.dock.wants_hidden() && self.dock.hide_value() == 0.0 && self.dock_bg_visible;
        if !self.cfg.glass_pour || self.game_mode || self.ui_hidden || !still || self.pal.hc || self.pal.opaque.is_some() {
            return None;
        }
        if !self.dock.host.is_liquid() || crate::ui::appearance::reduce_motion() || !self.make_neck() {
            return None;
        }
        let (plate, radius) = self.dock.plate();
        let contour = crate::ui::gfx::side_dark(crate::ui::gfx::Glass::Regular, self.pal.dark);
        Some(Source { plate, radius, x: x as f32, w, s: self.dock_space().1, contour })
    }

    /// `pour_source` for Dock item `i`.
    fn pour_item(&mut self, i: usize) -> Option<Source> {
        let w = self.dock.geo.base * self.dock.items.get(i)?.scale * 0.9;
        let (x, _) = self.dock.item_anchor(i);
        self.pour_source(x, w)
    }

    fn make_neck(&mut self) -> bool {
        if self.pour.neck.is_none() {
            let made = unsafe {
                create(backdrop::EX_STYLE | WS_EX_LAYERED | WS_EX_TRANSPARENT, None, ROLE_GENIE, false).inspect(|h| {
                    let _ = SetLayeredWindowAttributes(*h, COLORREF(0), 255, LWA_ALPHA);
                })
            };
            match made {
                Ok(h) => {
                    let n = GlassHost::new(self._backdrop.as_ref(), h, self.pal.dark);
                    n.set_opacity(0.0);
                    self.pour.neck = Some(n);
                }
                Err(e) => log(&format!("pour: {e}")),
            }
        }
        self.pour.neck.as_ref().is_some_and(|n| n.is_liquid())
    }

    /// The Dock item the open (or opening) menu belongs to.
    fn menu_item_at(&self) -> Option<usize> {
        match &self.menu_ctx {
            Some(MenuCtx::Item(k)) => self.dock.items.iter().position(|it| it.key == *k),
            _ => None,
        }
    }

    /// A menu is about to open: out of the Dock where it hangs over it (`x` = the point it is centred
    /// on), any other just fades in. One thing pours at a time.
    pub(super) fn pour_menu(&mut self, x: Option<i32>) {
        let src = match (x, self.menu_item_at()) {
            (Some(_), Some(i)) => self.pour_item(i),
            (Some(x), None) => {
                let w = self.dock.geo.base * 0.7;
                self.pour_source(x, w)
            }
            (None, _) => None,
        };
        if src.is_some() {
            self.preview.pour_end();
        }
        self.menu.pour_from(src);
    }

    /// The menu is about to close: one that hangs over the Dock flows back into it.
    pub(super) fn pour_menu_back(&mut self) {
        let src = match (&self.menu_ctx, self.menu_item_at()) {
            (Some(MenuCtx::Item(_)), Some(i)) => self.pour_item(i),
            (Some(MenuCtx::DockBg), _) => {
                let mid = window_mid(self.menu.root.bg);
                let w = self.dock.geo.base * 0.7;
                self.pour_source(mid, w)
            }
            _ => None,
        };
        if src.is_some() {
            self.preview.pour_end();
        }
        self.menu.pour_from(src);
    }

    /// The card of item `i` is about to open.
    pub(super) fn pour_card(&mut self, i: usize) {
        let src = if self.preview.open { None } else { self.pour_item(i) };
        if src.is_some() {
            self.menu.root.pour_end();
        }
        self.preview.pour_from(src);
    }

    /// The card closes. (Under a menu that just opened from the same icon it is gone at once.)
    pub(super) fn pour_card_back(&mut self) {
        let i = self.dock.items.iter().position(|it| it.key == self.preview.key);
        let src = if self.menu.root.pouring().is_some() { None } else { i.and_then(|i| self.pour_item(i)) };
        self.preview.pour_from(src);
        self.preview.close();
        self.start_anim();
    }

    /// What pours now, if anything.
    pub(super) fn poured(&self) -> Option<Run> {
        self.menu.root.pouring().or(self.preview.pouring()).copied()
    }

    /// Before a frame: the Dock left its place (it slides away, moves to another display) or its glass
    /// is not liquid any more: what pours is where it belongs at once.
    pub(super) fn pour_check(&mut self) {
        let Some(run) = self.poured() else { return };
        let (plate, src) = (self.dock.plate().0, run.source());
        let there = !self.dock.wants_hidden() && plate.top == src.plate.top && (plate.left as f32..plate.right as f32).contains(&src.x);
        if !there || !self.dock.host.is_liquid() {
            self.pour_end();
        }
    }

    /// The glass between the popup and the plate, in the same frame as the popup's own.
    pub(super) fn pour_frame(&mut self) {
        match self.poured() {
            Some(run) => {
                self.pour.show(&run, self.dock.fg);
                self.dock_mouth(run.mouth(run.step().at));
            }
            None => {
                let ended = self.pour.hide();
                self.dock_mouth(None);
                // It stayed for the liquid (`should_hide_dock`).
                if ended && !self.game_mode {
                    self.update_dock_visibility();
                }
            }
        }
    }

    /// The plate's rim light opens where glass comes out of it (a few px of the Dock drawn again).
    fn dock_mouth(&mut self, m: Option<(f32, f32)>) {
        if self.dock.mouth != m {
            self.dock.mouth = m;
            self.render_dock();
        }
    }

    /// Everything that pours is in its place, or gone.
    pub(super) fn pour_end(&mut self) {
        self.menu.root.pour_end();
        self.preview.pour_end();
        self.pour_frame();
    }
}

/// The middle of window `h` (screen x).
fn window_mid(h: HWND) -> i32 {
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(h, &mut r) };
    (r.left + r.right) / 2
}
