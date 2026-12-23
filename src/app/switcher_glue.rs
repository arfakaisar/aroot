//! The app switcher (ui/switcher) wired to the app: its hotkey, the Dock's running apps in
//! most-recently-used order (games left out by name), and what it asks for: activate an app the
//! Dock's way, quit it with the Dock's Quit, hide it with App > Hide.

use super::*;

use crate::ui::switcher;

/// Aroot runs as the Windows shell (Explorer gone: Alt+Tab is then free to register, ADR-022).
fn shell_mode() -> bool {
    crate::shell::is_shell()
}

impl App {
    /// (Un)register the switcher's trigger with the other hotkeys (`register_hotkeys`).
    pub(super) fn switcher_register(&self, on: bool) {
        switcher::register_hotkey(self.dock.fg, on, &self.cfg.switcher_hotkey, shell_mode());
    }

    /// WM_HOTKEY for one of the switcher's ids: moves while open, opens otherwise.
    pub(super) fn switcher_hotkey(&mut self, id: i32) {
        if self.game_mode || switcher::on_hotkey(id) {
            return;
        }
        if matches!(id, switcher::HOTKEY_ID | switcher::HOTKEY_REV) {
            self.open_switcher(id == switcher::HOTKEY_REV);
        }
    }

    /// The front window changed (`on_foreground`): its app moves to the head of the MRU list.
    pub(super) fn switcher_front(&mut self, fg: HWND) {
        if fg.is_invalid() || self.is_own(fg) {
            return;
        }
        let root = unsafe { GetAncestor(fg, GA_ROOTOWNER) };
        if let Some(i) = self.dock.find_by_hwnd(fg).or_else(|| self.dock.find_by_hwnd(root)) {
            switcher::note_front(&self.dock.items[i].key);
        }
    }

    /// Open the switcher on the display in use with the Dock's running apps, most recent first.
    fn open_switcher(&mut self, reverse: bool) {
        if self.game_mode || switcher::is_open() || crate::ui::mission::is_open() {
            return;
        }
        self.close_menu(false);
        self.close_panel(false);
        self.fold_tray(true);
        self.close_preview();
        crate::ui::spotlight::hide_now();
        // The app in front is the most recent one, whatever the hooks saw last.
        let front = self.last_fg;
        self.switcher_front(front);
        let cfg = &self.cfg;
        let procs = &mut self.procs;
        procs.begin_pass();
        // One z-order pass over every listed window: rank of each app's topmost window.
        let all: Vec<HWND> = self.dock.items.iter().filter(|it| it.kind != Kind::Trash).flat_map(|it| it.windows.iter().copied()).collect();
        let z = crate::ui::dock::z_sorted(&all);
        let mut apps: Vec<switcher::AppInfo> = Vec::new();
        let mut ranks: Vec<Option<usize>> = Vec::new();
        for it in self.dock.items.iter().filter(|it| it.kind != Kind::Trash && !it.windows.is_empty()) {
            // Games never show (by exe name from the snapshot, or by their window; no process is opened).
            let wins: Vec<HWND> = z
                .iter()
                .copied()
                .filter(|h| it.windows.contains(h))
                .filter(|&h| !(cfg.is_unreadable() || sysinfo::is_game_window(h) || procs.name(sysinfo::window_pid(h)).is_some_and(|n| cfg.protect(&n.to_lowercase()))))
                .collect();
            if wins.is_empty() {
                continue;
            }
            ranks.push(z.iter().position(|h| *h == wins[0]));
            apps.push(switcher::AppInfo { key: it.key.clone(), name: it.name.clone(), icon: it.icon_src.clone(), windows: wins });
        }
        let keys: Vec<&str> = apps.iter().map(|a| a.key.as_str()).collect();
        let order = switcher::order(&keys, &ranks);
        let mut slots: Vec<Option<switcher::AppInfo>> = apps.into_iter().map(Some).collect();
        let apps: Vec<switcher::AppInfo> = order.into_iter().filter_map(|i| slots[i].take()).collect();
        let (mon, s) = self.spotlight_space();
        let squircle = self.cfg.squircle_icons;
        if !switcher::open(&self.pal, self._backdrop.as_ref(), mon, s, apps, reverse, squircle, self.dock.fg) {
            log("app switcher: nothing to switch to");
        }
    }

    /// WM_APP_SWITCHER: carry out what the switcher asked for.
    pub(super) fn switcher_commands(&mut self) {
        let cmds = switcher::take_commands();
        if self.game_mode {
            // Closed with game mode already; nothing is activated, closed or hidden over a game.
            switcher::hide_now();
            return;
        }
        for c in cmds {
            match c {
                switcher::Cmd::Activate { windows, win } => {
                    match win {
                        Some(h) => self.bring_forward(h),
                        None => self.activate_app(&windows),
                    }
                    // Only now: the panel kept the focus until the app was in front.
                    switcher::hide_now();
                }
                switcher::Cmd::Quit(wins) => {
                    // The Dock's Quit (its menu): every window of the app is asked to close.
                    for h in wins {
                        if crate::ui::dock::is_command_target(h) {
                            shell::close_window(h);
                        }
                    }
                }
                switcher::Cmd::Hide(wins) => {
                    let wins: Vec<HWND> = wins.into_iter().filter(|&h| crate::ui::dock::is_command_target(h)).collect();
                    self.hide_windows(wins);
                }
            }
        }
    }

    /// Bring an app forward the way a Dock click does when it is not the active app: all its
    /// shown windows, in their order, the last active on top; everything minimized: the most
    /// recent window comes back (genie). `wins` = front first.
    fn activate_app(&mut self, wins: &[HWND]) {
        let wins: Vec<HWND> = crate::ui::dock::z_sorted(wins).into_iter().filter(|&h| unsafe { IsWindow(Some(h)).as_bool() }).collect();
        let shown: Vec<HWND> = wins.iter().copied().filter(|&h| unsafe { !IsIconic(h).as_bool() }).collect();
        match shown.first().copied() {
            Some(target) => {
                for &h in shown.iter().skip(1).rev() {
                    self.activate(h);
                }
                self.activate(target);
            }
            None => {
                if let Some(&h) = wins.first() {
                    self.bring_forward(h);
                }
            }
        }
    }
}
