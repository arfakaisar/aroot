//! The menu bar's input menu and privacy indicator, the Wi-Fi strength, and when their watchers
//! run (only while the bar shows).

use super::*;
use crate::system::{inputlang, inuse, wifisignal};

/// Privacy indicator menu: open the Privacy & Security pane.
pub(super) const CMD_PRIVACY: u32 = 249;
/// Input menu: type with this layout (data = its `HKL`).
pub(super) const CMD_INPUT: u32 = 250;

/// The front app's keyboard layout may have changed: look once it settled.
pub(super) const TIMER_INPUT: usize = 42;

/// Programs that run other apps' pages: the app that started them is the one to name.
const HOSTS: [&str; 1] = ["msedgewebview2.exe"];

/// The process to name for `pid`: the app a web view belongs to. `procs` = pid → (parent, exe).
fn app_pid(pid: u32, procs: &HashMap<u32, (u32, String)>) -> u32 {
    let mut p = pid;
    for _ in 0..8 {
        match procs.get(&p) {
            Some((parent, exe)) if HOSTS.iter().any(|h| exe.eq_ignore_ascii_case(h)) && procs.contains_key(parent) => p = *parent,
            _ => break,
        }
    }
    p
}

/// "Windows Maps" for a package family name ("Microsoft.WindowsMaps_8wekyb3d8bbwe").
fn family_name(family: &str) -> String {
    let name = family.split('_').next().unwrap_or(family);
    let name = name.rsplit('.').next().unwrap_or(name);
    let mut out = String::new();
    let mut low = false;
    for c in name.chars() {
        if c.is_uppercase() && low {
            out.push(' ');
        }
        low = c.is_lowercase();
        out.push(c);
    }
    out
}

impl App {
    /// The menu bar is on screen.
    fn bar_shows(&self) -> bool {
        self.bar.is_some() && !self.game_mode && !self.ui_hidden && (self.main_bar_up() || self.extras_show())
    }

    /// Start or stop what only the visible bar needs (`shown`): the Wi-Fi strength while the
    /// icon stands for a joined network, and who uses the camera, microphone or location.
    pub(super) fn status_watch(&self, shown: bool) {
        use crate::system::netlink::Glyph;
        // (The main bar away for an app in full screen: those of the other displays still show.)
        let shown = shown || self.extras_show();
        let glyph = self.bar.as_ref().filter(|_| shown).map(|b| b.glyph);
        wifisignal::watch(matches!(glyph, Some(Glyph::Wifi(1..) | Glyph::WifiAlert)), self.dock.fg);
        inuse::watch(glyph.is_some(), self.dock.fg);
        self.live_watch(glyph.is_some());
        if glyph.is_none() {
            self.kill(TIMER_INPUT);
        }
    }

    /// The link the icon shows changed: the strength is followed only for a joined Wi-Fi.
    pub(super) fn status_link(&self) {
        self.status_watch(self.bar_shows());
    }

    /// `WM_APP_INUSE`: the indicator appears, changes or goes.
    pub(super) fn on_inuse(&mut self) {
        let now = inuse::usage().kinds();
        if let Some(b) = &mut self.bar {
            if b.in_use != now {
                b.in_use = now;
                self.render_bar();
            }
        }
    }

    /// The input item follows the front app's keyboard layout (with one layout there is none).
    /// true = it changed.
    pub(super) fn update_input(&mut self) -> bool {
        if self.bar.is_none() || self.game_mode {
            return false;
        }
        let list = inputlang::layouts();
        let fg = unsafe { GetForegroundWindow() };
        // Our own menu, a game or a console in front: what it showed stays.
        let cur = if list.len() < 2 || fg.is_invalid() || self.is_own(fg) || sysinfo::is_game_window(fg) { None } else { inputlang::current(fg) };
        let Some(b) = &mut self.bar else { return false };
        let code = match cur.and_then(|k| list.iter().find(|l| l.hkl == k)) {
            Some(l) => Some(l.code.clone()),
            None if list.len() < 2 => None,
            None => b.input.clone().filter(|c| list.iter().any(|l| l.code == *c)).or_else(|| Some(list[0].code.clone())),
        };
        let changed = code != b.input;
        b.input = code;
        changed
    }

    /// The shell saw the keyboard language change, or the menu asked for another one: the app
    /// switches when it gets to it.
    pub(super) fn input_changed(&self) {
        if self.bar.is_some() && !self.game_mode {
            self.one_shot(TIMER_INPUT, 120);
        }
    }

    /// Can the front app be asked for another layout? Never a game, a listed program or an
    /// elevated one (Windows drops messages to it).
    fn input_reaches_front(&mut self) -> bool {
        let pid = sysinfo::window_pid(self.last_fg);
        let listed = self.procs.name(pid).is_none_or(|n| self.cfg.protect(&n.to_lowercase()));
        !listed && !sysinfo::is_game_pid(pid) && self.keys_reach_front()
    }

    fn input_items(&mut self) -> Vec<MenuItem> {
        let list = inputlang::layouts();
        let on = self.input_reaches_front();
        let cur = if on { inputlang::current(self.last_fg) } else { None };
        let shown = self.bar.as_ref().and_then(|b| b.input.clone());
        let mut v: Vec<MenuItem> = list
            .iter()
            .map(|l| {
                let name = if l.keyboard.is_empty() { l.language.clone() } else { format!("{} ({})", l.language, l.keyboard) };
                let here = cur.map_or(shown.as_ref() == Some(&l.code), |k| k == l.hkl);
                MenuItem::new(name, CMD_INPUT).data(l.hkl).checked(here).enabled(on)
            })
            .collect();
        v.push(MenuItem::sep());
        v.push(MenuItem::new("Keyboard Settings…", CMD_INPUT).data(0));
        v
    }

    /// What an app is called. Only an app with a window in the Dock is opened for its full name
    /// (safety rule 3); a game, a listed program or a helper without a window (a game's voice
    /// chat) goes by its name in the process list.
    fn process_label(&mut self, pid: u32) -> Option<String> {
        let exe = self.procs.name(pid)?;
        if sysinfo::is_game_pid(pid) || self.cfg.protect(&exe.to_lowercase()) {
            return Some(super::game_mode::pretty_game_name(&exe));
        }
        if !self.dock.items.iter().flat_map(|it| &it.windows).any(|&h| sysinfo::window_pid(h) == pid) {
            return Some(sysinfo::file_stem(&exe));
        }
        let cfg = &self.cfg;
        let info = self.procs.info(pid, |n| cfg.protect(n));
        Some(match &info.path {
            Some(p) => sysinfo::exe_display_name(p),
            None => sysinfo::file_stem(&info.name),
        })
    }

    fn privacy_items(&mut self) -> Vec<MenuItem> {
        let u = inuse::usage();
        let mut procs = HashMap::new();
        sysinfo::each_process(|pid, parent, exe| {
            procs.insert(pid, (parent, exe.to_string()));
        });
        self.procs.begin_pass();
        let mut by_pid = |pids: &[u32]| -> Vec<String> { pids.iter().map(|&p| self.process_label(app_pid(p, &procs)).unwrap_or_else(|| "Unknown App".into())).collect() };
        let (camera, mic) = (by_pid(&u.camera), by_pid(&u.mic));
        let location = u.location.iter().map(|l| if l.contains('\\') { sysinfo::file_stem(l) } else { family_name(l) }).collect();
        let mut v = Vec::new();
        for (title, mut apps) in [("Camera", camera), ("Microphone", mic), ("Location", location)] {
            if apps.is_empty() {
                continue;
            }
            apps.sort_by_key(|a| a.to_lowercase());
            apps.dedup();
            v.push(MenuItem::header(title));
            v.extend(apps.into_iter().map(|a| MenuItem::new(a, CMD_PRIVACY)));
        }
        // (It ended while the click was on its way.)
        if v.is_empty() {
            v.push(MenuItem::new("Not in Use", 0).enabled(false));
        }
        v.push(MenuItem::sep());
        v.push(MenuItem::new("Privacy & Security Settings…", CMD_PRIVACY));
        v
    }

    /// Open the menu of the input item or the privacy indicator (as `open_bar_menu` does for the
    /// app menus).
    fn open_status_menu(&mut self, seg: Seg) {
        if self.game_mode || self.bar.is_none() {
            return;
        }
        self.close_panel(false);
        let items = if seg == Seg::Input { self.input_items() } else { self.privacy_items() };
        let at = (self.bar_menu_x(seg), self.bar_menu_y());
        self.bar_opens(seg);
        self.menu_ctx = Some(MenuCtx::Bar(seg));
        self.show_menu(items, at, false, false);
        self.render_bar();
    }

    /// The menu of any bar item that has one.
    pub(super) fn open_seg_menu(&mut self, seg: Seg) {
        match seg {
            Seg::Input | Seg::Privacy => self.open_status_menu(seg),
            _ => self.open_bar_menu(seg),
        }
    }

    /// Sliding or clicking from one open item of the bar to the next (`switch_bar_item`).
    pub(super) fn switch_seg(&mut self, seg: Seg) {
        if !matches!(seg, Seg::Input | Seg::Privacy) {
            return self.switch_bar_item(seg);
        }
        // The new menu first, while we have the focus; then the old panel goes.
        let panel_open = self.panel.open;
        self.menu.switching = true;
        self.open_status_menu(seg);
        if panel_open {
            self.panel.finish_close();
        }
    }

    /// The commands of these menus. true = it was one.
    pub(super) fn status_command(&mut self, cmd: u32, data: isize) -> bool {
        match cmd {
            CMD_PRIVACY => self.open_settings(crate::ui::settings::Pane::Privacy),
            CMD_INPUT if data == 0 => self.open_settings(crate::ui::settings::Pane::Keyboard),
            CMD_INPUT => {
                // Looked at again: another app may have come to the front meanwhile.
                if self.input_reaches_front() {
                    if !inputlang::switch(self.last_fg, data) {
                        log("input menu: the front app could not be asked");
                    }
                    self.input_changed();
                }
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_views_are_named_by_their_app() {
        let procs: HashMap<u32, (u32, String)> =
            [(10, (4, "ms-teams.exe".to_string())), (11, (10, "msedgewebview2.exe".to_string())), (12, (11, "MSEdgeWebView2.exe".to_string())), (13, (99, "msedgewebview2.exe".to_string()))].into();
        assert_eq!(app_pid(12, &procs), 10);
        assert_eq!(app_pid(10, &procs), 10);
        assert_eq!(app_pid(13, &procs), 13, "its app is gone");
        assert_eq!(app_pid(77, &procs), 77);
    }

    #[test]
    fn family_names() {
        assert_eq!(family_name("Microsoft.WindowsMaps_8wekyb3d8bbwe"), "Windows Maps");
        assert_eq!(family_name("Zoom_abc"), "Zoom");
    }
}
