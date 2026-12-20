//! Tray icons in the menu bar, and the hidden ones the overflow chevron lays out in the bar.

use super::*;

impl App {
    /// Tray hosting is on while the Windows taskbar is hidden and the menu bar exists; in shell
    /// mode always with the menu bar (there is no other notification area, ADR-022).
    pub(super) fn tray_host_wanted(&self) -> bool {
        self.bar.is_some() && (crate::shell::is_shell() || (self.cfg.tray_host && self.cfg.hide_taskbar))
    }

    pub(super) fn sync_tray_host(&mut self) {
        let want = self.tray_host_wanted();
        crate::system::taskband::set_on(want && self.cfg.dock_badges, self.dock.fg);
        if want && !crate::system::tray::running() {
            crate::system::tray::start(self.dock.fg, self.tray_px());
        } else if !want && crate::system::tray::running() {
            crate::system::tray::stop();
            self.refresh_tray();
        }
        self.sync_balloons();
        self.sync_badges();
    }

    /// Is this tray icon shown in the menu bar? Pinned by the user, or shown on the Windows
    /// taskbar ("promoted") and not taken out by the user.
    pub(super) fn tray_shown(&self, ic: &crate::system::tray::TrayIcon) -> bool {
        self.cfg.tray_pins.contains(&ic.pin_key) || (ic.promoted && !self.cfg.tray_hidden.contains(&ic.pin_key))
    }

    /// (in the menu bar, in order; behind the overflow chevron).
    pub(super) fn tray_split(&self) -> (Vec<crate::system::tray::TrayIcon>, Vec<crate::system::tray::TrayIcon>) {
        let all = crate::system::tray::icons();
        let (mut shown, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|ic| self.tray_shown(ic));
        let pos = |ic: &crate::system::tray::TrayIcon| self.cfg.tray_pins.iter().position(|p| *p == ic.pin_key).unwrap_or(usize::MAX);
        shown.sort_by_key(|ic| (pos(ic), ic.id));
        (shown, rest)
    }

    /// Take the tray icons into the bar. true = what the bar shows changed (ids, pixels via
    /// `gen`, or the overflow chevron).
    pub(super) fn refresh_tray(&mut self) -> bool {
        let (shown, rest) = self.tray_split();
        let running = crate::system::tray::running();
        let Some(b) = &mut self.bar else { return false };
        let drawn = |v: &[crate::system::tray::TrayIcon]| -> Vec<crate::ui::bar::BarTray> {
            v.iter().filter_map(|ic| ic.pixels.clone().map(|px| crate::ui::bar::BarTray { id: ic.id, gen: ic.gen, px })).collect()
        };
        let (tray, hidden) = (drawn(&shown), drawn(&rest));
        let same_as = |a: &[crate::ui::bar::BarTray], b: &[crate::ui::bar::BarTray]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.id == y.id && x.gen == y.gen);
        let more = running && (!rest.is_empty() || !tray.is_empty());
        if same_as(&b.tray, &tray) && same_as(&b.tray_hidden, &hidden) && more == b.tray_more {
            return false;
        }
        b.tray = tray;
        b.tray_hidden = hidden;
        b.tray_more = more;
        true
    }

    /// The overflow chevron: show the hidden tray icons in the bar, or fold them away again.
    /// With nothing hidden it offers the choice of icons instead (Show in Menu Bar).
    pub(super) fn toggle_tray_open(&mut self) {
        if self.menu.is_open() && matches!(self.menu_ctx, Some(MenuCtx::Bar(Seg::TrayMore))) {
            self.close_menu(true);
            return;
        }
        let Some(b) = &mut self.bar else { return };
        if !b.tray_open && !b.has_hidden_tray() {
            self.close_panel(false);
            self.open_bar_menu(Seg::TrayMore);
            return;
        }
        let open = !b.tray_open;
        b.set_tray_open(open, false);
        self.render_bar();
        self.start_anim();
    }

    /// Fold the hidden tray icons away (`instant`: no slide, e.g. the bar goes away).
    pub(super) fn fold_tray(&mut self, instant: bool) {
        let mut changed = false;
        self.each_bar(|b| {
            let c = b.set_tray_open(false, instant);
            b.stale |= c;
            changed |= c;
        });
        if changed {
            self.render_bar();
            if !instant {
                self.start_anim();
            }
        }
    }

    /// Another app came to the front (often because of a click on a hidden icon, which opens
    /// its window): the expanded overflow has done its job, as the old strip under the bar did.
    /// Not for the menu a right click on one of them just opened.
    pub(super) fn fold_tray_on_focus(&mut self) {
        let (mut open, mut keep) = (false, false);
        self.each_bar(|b| {
            open |= b.tray_open;
            keep |= b.tray_open && std::mem::take(&mut b.tray_keep);
        });
        if open && !keep {
            self.fold_tray(false);
        }
    }

    /// A click on a tray icon in the bar (shown, or hidden in the expanded overflow): the app's
    /// own single, double or right click, exactly as Windows' notification area sends them.
    /// Ctrl+click puts it in the menu bar or takes it out.
    pub(super) fn tray_click(&mut self, seg: Seg, right: bool) {
        let Some(id) = self.bar.as_ref().and_then(|b| b.tray_id(seg)) else { return };
        let hidden = matches!(seg, Seg::TrayHidden(_));
        let at = self.tray_anchor(seg);
        self.over_tray_clicked();
        if right {
            if hidden {
                if let Some(b) = &mut self.bar {
                    b.tray_keep = true;
                }
            }
            crate::system::tray::click(id, true, at);
            return;
        }
        let dbl = unsafe { GetDoubleClickTime() } as u128;
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        match self.bar_tray_click {
            _ if ctrl => {
                self.bar_tray_click = None;
                self.toggle_tray_pin(id);
            }
            Some((last, t)) if last == id && t.elapsed().as_millis() <= dbl => {
                self.bar_tray_click = None;
                crate::system::tray::dbl(id, at);
                // The app opens its window: the overflow folds away.
                if hidden {
                    self.fold_tray(false);
                }
            }
            _ => {
                self.bar_tray_click = Some((id, Instant::now()));
                crate::system::tray::click(id, false, at);
            }
        }
    }

    pub(super) fn toggle_tray_pin(&mut self, id: u64) {
        let Some(ic) = crate::system::tray::icons().into_iter().find(|ic| ic.id == id) else { return };
        let key = ic.pin_key.clone();
        if self.tray_shown(&ic) {
            self.cfg.tray_pins.retain(|p| *p != key);
            if ic.promoted && !self.cfg.tray_hidden.contains(&key) {
                self.cfg.tray_hidden.push(key);
            }
        } else {
            self.cfg.tray_hidden.retain(|p| *p != key);
            if !self.cfg.tray_pins.contains(&key) {
                self.cfg.tray_pins.push(key);
            }
        }
        self.save_cfg();
        self.refresh_tray();
        self.render_bar();
    }

    /// The chevron's menu (right click): which icons show in the menu bar (checkmarks), and
    /// Windows' page.
    pub(super) fn tray_menu_items(&self) -> Vec<MenuItem> {
        use crate::ui::menu::MenuIcon;
        let (shown, rest) = self.tray_split();
        let mut all: Vec<_> = shown.iter().chain(rest.iter()).collect();
        all.sort_by_key(|ic| ic.name().to_lowercase());
        let mut v = vec![MenuItem::header("Show in Menu Bar")];
        for ic in all {
            let mut it = MenuItem::new(ic.name(), CMD_TRAY_PIN).data(ic.id as isize).checked(self.tray_shown(ic));
            if let Some(px) = &ic.pixels {
                it = it.icon(MenuIcon::Image(px.clone()));
            }
            v.push(it);
        }
        if v.len() == 1 {
            v.push(MenuItem::new("No Icons", 0).enabled(false));
        }
        v.push(MenuItem::sep());
        v.push(MenuItem::new("Taskbar Settings…", CMD_TRAY_SETTINGS));
        v
    }

    /// Lower-left corner of a bar segment on screen: version-4 tray apps open their menu there.
    pub(super) fn tray_anchor(&self, seg: Seg) -> POINT {
        match &self.bar {
            Some(b) => POINT { x: b.seg_screen_x(seg), y: b.y + b.h },
            None => POINT::default(),
        }
    }
}
