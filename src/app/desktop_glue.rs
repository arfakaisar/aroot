//! The desktop (`ui/desktop`): what the app hands it (monitors, the icon area, the widgets'
//! rects, the setting) and what it asks of the app (its right-click menu, "the desktop came to
//! the front"). Shell mode: always (it draws the wallpaper too). Companion mode (One Aroot,
//! ADR-023): only with "Show desktop icons", as see-through windows right above Explorer's
//! desktop, which keeps the wallpaper; off = no window at all, Explorer's desktop as it is.

use super::*;
use crate::ui::desktop::{self, Action};

/// The desktop's menu (Aroot's own: no shell context-menu extensions are loaded).
pub(super) const CMD_DT_OPEN: u32 = 260;
pub(super) const CMD_DT_TRASH: u32 = 261;
pub(super) const CMD_DT_INFO: u32 = 262;
pub(super) const CMD_DT_RENAME: u32 = 263;
pub(super) const CMD_DT_REVEAL: u32 = 264;
pub(super) const CMD_DT_NEW_FOLDER: u32 = 265;
pub(super) const CMD_DT_WALLPAPER: u32 = 266;
pub(super) const CMD_DT_CLEAN_UP: u32 = 267;
pub(super) const CMD_DT_DESKTOP_INFO: u32 = 268;

/// Is Aroot the Windows shell? Then Aroot draws the whole desktop, wallpaper included (ADR-022).
fn shell_mode() -> bool {
    crate::shell::is_shell()
}

/// Does Aroot's desktop run? Shell mode always; companion mode only with its icons.
pub(super) fn desktop_runs(shell: bool, icons: bool) -> bool {
    shell || icons
}

/// Tell the shell-mode core which window is the desktop (`SetShellWindow`).
fn announce_desktop(hwnd: Option<HWND>) {
    crate::shell::set_desktop_hwnd(hwnd.unwrap_or_default());
}

impl App {
    /// Start, update or stop the desktop (startup, display change, a setting, widgets moved).
    pub(super) fn desktop_sync(&mut self) {
        let shell = shell_mode();
        if !desktop_runs(shell, self.cfg.desktop_icons) {
            if desktop::active() {
                desktop::close();
                if shell {
                    announce_desktop(None);
                }
            }
            return;
        }
        // A game on another display (ADR-026): the bar and Dock moved, the desktop stays where it
        // is (no windows rebuilt, wallpapers decoded or icons read while the game runs, and the
        // shell window stays on the primary). The display work is done once the game is over.
        if self.staged() && desktop::active() {
            desktop::show(!self.game_mode && !self.ui_hidden);
            return;
        }
        let area = self.desk_mons_all().first().map(|m| m.area).unwrap_or(self.mon);
        let mut mons = vec![(self.mon, self.scale)];
        mons.extend(super::dock_visit::other_monitors(self.mon));
        desktop::sync(desktop::Spec {
            pal: &self.pal,
            mons,
            area,
            icons: self.cfg.desktop_icons,
            widgets: crate::ui::desk::rects(),
            visible: !self.game_mode && !self.ui_hidden,
            companion: !shell,
        });
        // Only the shell names a shell window (companion: Explorer's desktop stays it).
        if shell {
            announce_desktop(desktop::primary_hwnd());
        }
    }

    /// A message from the desktop (`desktop::WM_APP_DESKTOP`).
    pub(super) fn desktop_message(&mut self, what: usize, lp: isize) {
        match what {
            // Its own windows are not reported by the foreground hook (own process skipped).
            desktop::DT_FRONT => self.on_foreground(),
            desktop::DT_MENU => self.desktop_menu(lp != 0),
            _ => {}
        }
    }

    /// The desktop's right-click menu at the pointer: for the selected items, or for the desktop
    /// (as the Finder's).
    fn desktop_menu(&mut self, on_items: bool) {
        if self.game_mode {
            return;
        }
        let items = if on_items {
            let n = desktop::selection().len();
            vec![
                MenuItem::new("Open", CMD_DT_OPEN),
                MenuItem::sep(),
                MenuItem::new("Move to Trash", CMD_DT_TRASH),
                MenuItem::sep(),
                MenuItem::new("Get Info", CMD_DT_INFO),
                MenuItem::new("Rename", CMD_DT_RENAME).enabled(n == 1),
                MenuItem::sep(),
                MenuItem::new("Show in File Explorer", CMD_DT_REVEAL).enabled(n == 1),
            ]
        } else {
            vec![
                MenuItem::new("New Folder", CMD_DT_NEW_FOLDER),
                MenuItem::sep(),
                MenuItem::new("Get Info", CMD_DT_DESKTOP_INFO),
                MenuItem::sep(),
                MenuItem::new("Change Wallpaper…", CMD_DT_WALLPAPER),
                MenuItem::new("Edit Widgets…", super::desk_glue::CMD_DESK_EDIT),
                MenuItem::sep(),
                MenuItem::new("Clean Up", CMD_DT_CLEAN_UP).enabled(self.cfg.desktop_icons),
            ]
        };
        self.pointer_menu(items);
    }

    /// Open a menu at the pointer (the desktop's or a widget's), on that monitor at its scale.
    pub(super) fn pointer_menu(&mut self, items: Vec<MenuItem>) {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        self.close_panel(false);
        self.menu_ctx = Some(MenuCtx::DockBg);
        self.test_dry = false;
        let (mon, s) = self.space_at((p.x, p.y));
        self.menu.show(&self.gfx, &self.pal, items, (p.x, p.y), false, false, mon, s);
        self.start_anim();
    }

    /// A pick in the desktop's menu. true = it was one of ours.
    pub(super) fn desktop_command(&mut self, cmd: u32) -> bool {
        let a = match cmd {
            CMD_DT_OPEN => Action::Open,
            CMD_DT_TRASH => Action::Trash,
            CMD_DT_INFO => Action::Info,
            CMD_DT_RENAME => Action::Rename,
            CMD_DT_REVEAL => Action::Reveal,
            CMD_DT_NEW_FOLDER => Action::NewFolder,
            CMD_DT_CLEAN_UP => Action::CleanUp,
            CMD_DT_DESKTOP_INFO => Action::DesktopInfo,
            CMD_DT_WALLPAPER => {
                // The macOS look settings (Aroot's wallpaper, light and dark).
                self.open_settings(crate::ui::settings::Pane::Appearance);
                return true;
            }
            _ => return false,
        };
        // After the menu has closed (a rename field takes the focus).
        defer(move || desktop::act(a));
        true
    }

    /// Settings: "Show desktop icons".
    pub(super) fn desktop_toggle_icons(&mut self) {
        self.cfg.desktop_icons = !self.cfg.desktop_icons;
        self.save_cfg();
        self.desktop_sync();
    }
}

#[cfg(test)]
mod tests {
    use super::desktop_runs;

    #[test]
    fn desktop_runs_in_shell_mode_and_with_icons() {
        assert!(desktop_runs(true, false));
        assert!(desktop_runs(true, true));
        assert!(desktop_runs(false, true));
        // Companion mode without icons: no window, Explorer's desktop (and its right-click) as is.
        assert!(!desktop_runs(false, false));
    }
}
