//! Recent documents in a Dock icon's menu (`system::jumplist`).

use super::*;
use crate::system::jumplist::{self, Doc, Pending};

/// The open Dock menu's recent documents, and the list being read for the next one.
#[derive(Default)]
pub(super) struct Jump {
    pending: Option<Pending>,
    docs: Vec<Doc>,
}

impl App {
    /// The right button went down on the dock: the app's list is read while it is held, so the
    /// menu rarely has to wait for it.
    pub(super) fn jump_prepare(&mut self, i: usize) {
        let key = &self.dock.items[i].key;
        if self.jump.pending.as_ref().is_some_and(|p| p.is_for(key)) {
            return;
        }
        let key = key.clone();
        self.jump.pending = self.jump_app(i).and_then(|app| jumplist::start(&key, app));
    }

    /// Who to ask for item `i`'s documents; None: an app without a list, a game, a listed exe.
    fn jump_app(&mut self, i: usize) -> Option<jumplist::App> {
        if self.game_mode || self.cfg.is_unreadable() || self.is_folder(i) {
            return None;
        }
        let it = &self.dock.items[i];
        if it.kind == Kind::Trash || it.windows.iter().any(|&h| sysinfo::is_game_window(h)) {
            return None;
        }
        let window = it.windows.first().copied();
        let mut app = jumplist::App::default();
        match &it.launch {
            Launch::Aumid(a) => app.aumid = Some(a.clone()),
            Launch::Path(p) if p.to_lowercase().ends_with(".lnk") => app.lnk = Some(p.clone()),
            Launch::Path(_) => {}
            Launch::None => return None,
        }
        app.exe = self.item_exe(i).filter(|e| e.to_lowercase().ends_with(".exe"));
        if app.exe.as_ref().is_some_and(|e| self.cfg.protect(&e.rsplit(['\\', '/']).next().unwrap_or_default().to_lowercase())) {
            return None;
        }
        if let Some(h) = window {
            // (Names come from the process list; nothing of a listed process is opened.)
            let name = self.procs.name(sysinfo::window_pid(h))?;
            if self.cfg.protect(&name.to_lowercase()) {
                return None;
            }
            app.window = Some(h.0 as isize);
        }
        Some(app)
    }

    /// The menu rows for item `i`'s recent documents (none: no rows).
    pub(super) fn jump_items(&mut self, i: usize) -> Vec<MenuItem> {
        self.jump_prepare(i);
        self.jump.docs = self.jump.pending.take().map(Pending::take).unwrap_or_default();
        if self.jump.docs.is_empty() {
            return Vec::new();
        }
        let rows = self.jump.docs.iter().enumerate().map(|(k, d)| MenuItem::new(crate::ui::gfx::middle_ellipsis(&d.name, 56), CMD_JUMP).data(k as isize));
        std::iter::once(MenuItem::header("Recent")).chain(rows).collect()
    }

    /// A recent document was picked in item `i`'s menu.
    pub(super) fn jump_open(&mut self, i: Option<usize>, k: usize) {
        let Some(d) = self.jump.docs.get(k).cloned() else { return };
        let exe = i.and_then(|i| self.item_exe(i)).filter(|e| e.to_lowercase().ends_with(".exe"));
        let aumid = i.and_then(|i| match &self.dock.items[i].launch {
            Launch::Aumid(a) => Some(a.clone()),
            _ => None,
        });
        jumplist::open(d, exe, aumid);
    }
}
