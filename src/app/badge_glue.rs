//! Badges and progress on Dock icons (`dock_badges`, `system::taskband`, ADR-027).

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
    }

    /// Put what the apps told on their icons. true = an icon looks different.
    pub(super) fn mark_dock(&mut self) -> bool {
        taskband::prune();
        let mut changed = false;
        for it in &mut self.dock.items {
            let (badge, progress) = taskband::mark(&it.windows);
            let m = Mark { badge, progress };
            changed |= it.mark != m;
            it.mark = m;
        }
        changed
    }
}
