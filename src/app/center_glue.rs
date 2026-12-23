//! Control Center in the app: its modules from and to config.ini, and what the apps in its Sound
//! view are called.

use super::*;
use crate::system::controls::Res;
use crate::system::mixer::{AppVol, News, Rules};

impl App {
    /// Before the Control Center opens: its modules, and the programs it leaves alone.
    pub(super) fn center_opens(&mut self) {
        self.panel.set_modules(&self.cfg.control_center);
        self.panel.set_mix_rules(Rules { games: self.cfg.games.clone(), all: self.cfg.is_unreadable() });
    }

    /// Edit Controls changed the modules: save them.
    pub(super) fn center_save(&mut self) {
        if let Some(v) = self.panel.take_modules() {
            self.cfg.control_center = v;
            self.save_cfg();
        }
    }

    /// The apps with a sound session, by the names and icons the Dock knows them under. Only
    /// process names are used: none is opened.
    pub(super) fn center_names(&self, results: &mut [Res]) {
        for r in results {
            if let Res::Mix(News::Apps(apps, games)) = r {
                for a in apps {
                    self.name_app(a);
                }
                for g in games {
                    *g = super::game_mode::pretty_game_name(g);
                }
            }
        }
    }

    fn name_app(&self, a: &mut AppVol) {
        if a.key.is_empty() {
            a.name = "System Sounds".into();
            return;
        }
        let items = &self.dock.items;
        let stem = sysinfo::file_stem(&a.key).to_lowercase();
        // The one with its window, else a pinned one that starts it (never a web app's: that has
        // an item of its own and its browser's process).
        let own = items.iter().find(|it| it.windows.iter().any(|&h| sysinfo::window_pid(h) == a.pid) && !it.key.contains("._crx_"));
        let of_exe = || {
            items.iter().find(|it| match &it.launch {
                Launch::Path(p) => [p.as_str(), it.key.as_str()].iter().any(|p| sysinfo::file_stem(p).to_lowercase() == stem),
                Launch::Aumid(_) | Launch::None => false,
            })
        };
        match own.or_else(of_exe) {
            Some(it) => {
                a.name = it.name.clone();
                a.icon = it.icon_src.clone();
            }
            // (The name an app gives its session comes next.)
            None if a.name.trim().is_empty() => a.name = capital(&sysinfo::file_stem(&a.exe)),
            None => {}
        }
    }
}

/// "steamwebhelper" → "Steamwebhelper".
fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_exe_name_gets_a_capital() {
        assert_eq!(capital("obs64"), "Obs64");
        assert_eq!(capital(""), "");
    }
}
