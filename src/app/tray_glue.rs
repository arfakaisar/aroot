//! Tray icons in the menu bar and the overflow strip under it.

use super::*;

/// What the overflow strip draws: its place, and each icon's id, picture and pin.
pub(super) type StripSig = (i32, i32, Vec<(u64, usize, bool)>);

fn strip_sig(icons: &[crate::ui::traystrip::StripIcon], right: i32, top: i32) -> StripSig {
    (right, top, icons.iter().map(|ic| (ic.id, std::sync::Arc::as_ptr(&ic.px) as usize, ic.pinned)).collect())
}

impl App {
    /// Tray hosting is on while the Windows taskbar is hidden and the menu bar exists.
    pub(super) fn sync_tray_host(&mut self) {
        let want = self.cfg.tray_host && self.cfg.hide_taskbar && self.bar.is_some();
        if want && !crate::system::tray::running() {
            crate::system::tray::start(self.dock.fg, (16.0 * self.scale).round() as i32);
        } else if !want && crate::system::tray::running() {
            crate::system::tray::stop();
            self.refresh_tray();
        }
    }

    /// Is this tray icon shown in the menu bar? Pinned by the user, or shown on the Windows
    /// taskbar ("promoted") and not taken out by the user.
    pub(super) fn tray_shown(&self, ic: &crate::system::tray::TrayIcon) -> bool {
        self.cfg.tray_pins.contains(&ic.pin_key) || (ic.promoted && !self.cfg.tray_hidden.contains(&ic.pin_key))
    }

    /// (in the menu bar, in order; in the overflow menu).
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
        let drawn = shown.iter().filter(|ic| ic.pixels.is_some()).count();
        let same = b.tray.len() == drawn && b.tray.iter().zip(shown.iter().filter(|ic| ic.pixels.is_some())).all(|(a, ic)| a.id == ic.id && a.gen == ic.gen);
        let more = running && (!rest.is_empty() || drawn > 0);
        if same && more == b.tray_more {
            return false;
        }
        b.tray = shown
            .into_iter()
            .filter_map(|ic| ic.pixels.clone().map(|px| crate::ui::bar::BarTray { id: ic.id, gen: ic.gen, px }))
            .collect();
        b.tray_more = running && (!rest.is_empty() || !b.tray.is_empty());
        true
    }

    /// Icons for the overflow strip: everything not in the menu bar (or that didn't fit).
    pub(super) fn strip_icons(&self) -> Vec<crate::ui::traystrip::StripIcon> {
        let (shown, rest) = self.tray_split();
        let dropped: Vec<u64> = self.bar.as_ref().map(|b| b.tray_dropped.clone()).unwrap_or_default();
        shown
            .iter()
            .filter(|ic| dropped.contains(&ic.id))
            .chain(rest.iter())
            .filter_map(|ic| {
                ic.pixels.clone().map(|px| crate::ui::traystrip::StripIcon { id: ic.id, px, name: ic.name(), pinned: self.tray_shown(ic) })
            })
            .collect()
    }

    pub(super) fn strip_place(&self) -> (i32, i32) {
        match &self.bar {
            Some(b) => (b.seg_screen_right(Seg::TrayMore) + (6.0 * self.scale) as i32, b.y + b.h + (4.0 * self.scale) as i32),
            None => (self.mon.right - 8, self.mon.top + 30),
        }
    }

    /// Show the overflow strip with the icons of now (already open: in place).
    fn show_strip(&mut self) {
        let icons = self.strip_icons();
        let (right, top) = self.strip_place();
        self.strip_sig = strip_sig(&icons, right, top);
        self.strip.show(&self.gfx, &self.pal, icons, right, top, self.mon, self.scale, true);
    }

    /// The icon list changed: the open strip follows, but only when what it draws did. Showing
    /// it again starts its hover and press over, so a tooltip-only update (a meter app, once a
    /// second) would drop the click it lands in.
    pub(super) fn refresh_strip(&mut self) {
        if !self.strip.open {
            return;
        }
        let (right, top) = self.strip_place();
        if strip_sig(&self.strip_icons(), right, top) != self.strip_sig {
            self.show_strip();
        }
    }

    pub(super) fn toggle_strip(&mut self) {
        if self.strip.open {
            self.close_strip();
            return;
        }
        self.close_menu(false);
        self.close_panel(false);
        self.show_strip();
        if let Some(b) = &mut self.bar {
            b.active = Some(Seg::TrayMore);
        }
        self.render_bar();
        self.start_anim();
    }

    pub(super) fn close_strip(&mut self) {
        if !self.strip.open {
            return;
        }
        self.strip.hide();
        if let Some(b) = &mut self.bar {
            if b.active == Some(Seg::TrayMore) {
                b.active = None;
            }
        }
        self.render_bar();
    }

    pub(super) fn strip_mouse(&mut self, msg: u32, x: f32, y: f32) {
        use crate::ui::traystrip::StripEv;
        match self.strip.on_mouse(&self.gfx, &self.pal, msg, x, y) {
            StripEv::None => {}
            // A single click stays open (a double click may follow); the strip closes when the
            // app's window comes to the front.
            StripEv::Click(id, at) => crate::system::tray::click(id, false, at),
            StripEv::Double(id, at) => {
                crate::system::tray::dbl(id, at);
                self.close_strip();
            }
            StripEv::Right(id, at) => {
                self.close_strip();
                crate::system::tray::click(id, true, at);
            }
            StripEv::TogglePin(id) => {
                self.toggle_tray_pin(id);
                self.show_strip();
            }
            StripEv::More(at) => {
                self.close_strip();
                let items = self.tray_menu_items();
                self.menu_ctx = Some(MenuCtx::Bar(Seg::TrayMore));
                if let Some(b) = &mut self.bar {
                    b.active = Some(Seg::TrayMore);
                }
                self.show_menu(items, (at.x, at.y + (4.0 * self.scale) as i32), false, false);
                self.render_bar();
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

    /// The strip's "…" menu: which icons show in the menu bar (checkmarks), and Windows' page.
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
