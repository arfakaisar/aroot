//! Badges and progress on Dock icons (`dock_badges`, `system::taskband`, ADR-027), and the
//! buttons apps put under their taskbar thumbnail, in the window previews (ADR-047).

use super::*;
use crate::system::{taskband, tray};
use crate::ui::dockmark::Mark;

impl App {
    /// Follows the setting; without the tray host it belongs to there are none (the host sets
    /// them up when it starts).
    pub(super) fn sync_badges(&mut self) {
        taskband::set_on(self.tray_host_wanted() && self.cfg.dock_badges, self.dock.fg);
        tray::sync_taskband();
        if self.mark_dock() {
            self.render_dock();
        }
    }

    /// An app changed its badge or progress.
    pub(super) fn on_taskband(&mut self) {
        taskband::ack();
        if self.mark_dock() {
            self.render_dock();
        }
        // The card on screen shows the app's buttons as they are now (play turned into pause).
        if !self.preview.open {
            return;
        }
        let buttons = self.thumb_buttons();
        if !self.preview.update_buttons(&self.gfx, &self.pal, &buttons) {
            if let Some(i) = self.dock.items.iter().position(|it| it.key == self.preview.key) {
                self.show_preview(i);
            }
        }
    }

    /// The thumbnail buttons a window's preview may show: none for a game or a listed program
    /// (nothing is ever posted to those), nor while a game runs anywhere.
    pub(super) fn thumb_buttons(&mut self) -> impl Fn(HWND) -> Vec<taskband::thumbbar::Button> {
        let on = self.cfg.dock_badges && !self.game_mode && !self.staged();
        // (Looked up only for the apps that have some.)
        let mut wins: Vec<HWND> = self.dock.items.iter().flat_map(|it| it.windows.iter().copied()).filter(|&h| on && !taskband::buttons(h).is_empty()).collect();
        wins.retain(|&h| self.takes_clicks(h));
        move |h| if wins.contains(&h) { taskband::buttons(h) } else { Vec::new() }
    }

    fn takes_clicks(&mut self, h: HWND) -> bool {
        let pid = sysinfo::window_pid(h);
        !sysinfo::is_game_window(h) && !sysinfo::is_game_pid(pid) && self.procs.name(pid).is_some_and(|n| !self.cfg.protect(&n.to_lowercase()))
    }

    /// A click on an app's thumbnail button in a preview: told to its window as the taskbar does.
    pub(super) fn press_thumb_button(&mut self, h: HWND, id: u16) {
        // (Looked at again: the button may be greyed out, or a game may have started.)
        let Some(b) = self.preview.button(h, id).filter(|b| b.enabled()) else { return };
        let done = b.dismisses();
        if self.game_mode || self.staged() || !self.takes_clicks(h) {
            return;
        }
        if !taskband::click(h, id) {
            log("thumbnail button: the app didn't take the click");
        }
        if done {
            self.close_preview();
        }
    }

    /// Put what the apps told on their icons. true = an icon looks different.
    pub(super) fn mark_dock(&mut self) -> bool {
        taskband::prune();
        let mut changed = false;
        for i in 0..self.dock.items.len() {
            let (badge, progress) = taskband::mark(&self.dock.items[i].windows);
            changed |= self.dock.set_mark(i, Mark { badge, progress });
        }
        changed
    }
}
