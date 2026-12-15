//! Window style (ADR-021): when other apps' windows are styled. Only on events that already
//! arrive (the dock's window-list rescan, the light/dark broadcast, a Settings change, leaving
//! game mode); never in game mode.

use super::*;
use crate::system::winstyle;

impl App {
    /// Style the dock's app windows that aren't styled for the current choices yet. Windows of
    /// listed games (every process while the game list is unknown) are left out by name, from
    /// the Toolhelp snapshot: no process is opened for this.
    pub(super) fn style_windows(&mut self) {
        if self.game_mode || self.cleaned_up {
            return;
        }
        let Some(style) = winstyle::Style::from_config(&self.cfg) else { return };
        let dark = winstyle::apps_dark();
        self.procs.begin_pass();
        let mut wins = Vec::new();
        for h in sysinfo::enum_app_windows() {
            let pid = sysinfo::window_pid(h);
            let Some(name) = self.procs.name(pid) else { continue };
            let name = name.to_lowercase();
            // (Nor a running game's window found by its window alone: ADR-026.)
            if !self.cfg.protect(&name) && !sysinfo::is_game_pid(pid) {
                wins.push((h, pid, name));
            }
        }
        winstyle::apply_all(&style, dark, &wins);
    }

    /// The setting changed (Settings, Reload): off puts every window back, on styles them.
    pub(super) fn window_style_changed(&mut self) {
        if self.cfg.window_style {
            self.style_windows();
        } else {
            winstyle::revert_all();
        }
    }

    /// The game list changed: windows of a newly listed game are forgotten, never put back.
    pub(super) fn window_style_games_changed(&mut self) {
        let cfg = &self.cfg;
        winstyle::forget(&|n| cfg.protect(n));
    }

    /// Game mode begins: the process in front is never styled again this session (an unlisted
    /// game: its window may have been styled before it went full screen; it is not touched,
    /// not even to put things back).
    pub(super) fn window_style_game_entered(&mut self) {
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_invalid() || self.is_own(fg) || sysinfo::is_shell_window(fg) {
            return;
        }
        let pid = sysinfo::window_pid(fg);
        let name = self.procs.name(pid).map(|n| n.to_lowercase()).unwrap_or_default();
        winstyle::never_touch(pid, &name);
    }
}
