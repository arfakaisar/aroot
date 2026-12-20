//! Now Playing: a click on the artwork or the title brings the player to the front.

use super::*;
use crate::system::controls::MediaInfo;

/// Is the app `id` of a media session the Dock item with this key, launch target and name?
/// `id` is an AppUserModelID (`SpotifyAB.SpotifyMusic_…!Spotify`, a web app's), an exe
/// (`vlc.exe`, with or without its folder), or just a name (`Chrome`, `MSEdge`); `app` is the
/// name Now Playing shows for it (Firefox's id is a number).
fn plays(id: &str, app: &str, key: &str, launch: &Launch, name: &str) -> bool {
    let id = id.to_lowercase();
    if id.is_empty() {
        return false;
    }
    if key == id || matches!(launch, Launch::Aumid(a) if a.to_lowercase() == id) {
        return true;
    }
    // A packaged app or a web app has an item of its own, or none: never its browser's.
    if id.contains('!') || id.contains("._crx_") {
        return false;
    }
    let stem = |p: &str| sysinfo::file_stem(p).to_lowercase();
    let exe = match launch {
        // (A pinned shortcut runs under its program's path: `key`.)
        Launch::Path(p) => [stem(p), stem(key)],
        Launch::Aumid(_) | Launch::None => return false,
    };
    let file = id.rsplit(['\\', '/']).next().unwrap_or(&id);
    let file = file.strip_suffix(".exe").unwrap_or(file);
    let app = app.to_lowercase();
    exe.iter().any(|e| e == file || *e == app) || (!app.is_empty() && name.to_lowercase() == app)
}

impl App {
    /// Bring the app that plays `m` to the front: the window that names the track (a browser's),
    /// else its last used one. Without a window it opens, like from the Dock. Never a game.
    pub(super) fn show_player(&mut self, m: &MediaInfo) {
        if self.game_mode || self.cfg.is_unreadable() {
            return;
        }
        let of = |it: &crate::ui::dock::Item| plays(&m.app_id, &m.app, &it.key, &it.launch, &it.name);
        let items = &self.dock.items;
        // (One that runs before a pinned copy that doesn't.)
        let Some(i) = items.iter().position(|it| of(it) && !it.windows.is_empty()).or_else(|| items.iter().position(of)) else {
            if m.app_id.contains('!') {
                crate::system::toasts::launch(m.app_id.clone());
            } else {
                log(&format!("now playing: no window of {}", m.app_id));
            }
            return;
        };
        let wins = crate::ui::dock::z_sorted(&items[i].windows);
        if wins.is_empty() {
            self.click_item(i, false);
            return;
        }
        let cfg = &self.cfg;
        let free: Vec<HWND> = wins.into_iter().filter(|&h| !sysinfo::is_game_window(h) && !self.procs.name(sysinfo::window_pid(h)).is_some_and(|n| cfg.protect(&n.to_lowercase()))).collect();
        let named = free.iter().copied().find(|&h| !m.title.is_empty() && sysinfo::window_title(h).contains(m.title.as_str()));
        if let Some(h) = named.or(free.first().copied()) {
            self.bring_forward(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_finds_its_dock_item() {
        let path = |p: &str| Launch::Path(p.into());
        let chrome = r"C:\Program Files\Google\Chrome\Application\chrome.exe";
        let k = chrome.to_lowercase();
        assert!(plays("Chrome", "Chrome", &k, &path(chrome), "Google Chrome"));
        assert!(!plays("Chrome._crx_abc", "Chrome", &k, &path(chrome), "Google Chrome"), "a web app isn't its browser");
        assert!(plays("Chrome._crx_abc", "Chrome", "chrome._crx_abc", &Launch::Aumid("Chrome._crx_abc".into()), "YouTube Music"));
        let edge = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe";
        assert!(plays("MSEdge", "Edge", &edge.to_lowercase(), &path(edge), "Microsoft Edge"));
        assert!(!plays("MSEdge", "Edge", &k, &path(chrome), "Google Chrome"));
        let vlc = r"C:\Program Files\VideoLAN\VLC\vlc.exe";
        for id in ["vlc.exe", r"{6D809377-6AF0-444B-8957-A3773F02200E}\VideoLAN\VLC\vlc.exe"] {
            assert!(plays(id, "VLC", &vlc.to_lowercase(), &path(vlc), "VLC media player"));
        }
        let fox = r"C:\Program Files\Mozilla Firefox\firefox.exe";
        assert!(plays("308046B0AF4A39CB", "Firefox", &fox.to_lowercase(), &path(fox), "Firefox"));
        // A pinned shortcut: the item's key is the program it runs.
        assert!(plays("Spotify.exe", "Spotify", r"c:\users\me\appdata\roaming\spotify\spotify.exe", &path(r"C:\Pins\Music.lnk"), "Music"));
        let store = "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify";
        assert!(plays(store, "Spotify", &store.to_lowercase(), &Launch::Aumid(store.into()), "Spotify"));
        assert!(!plays(store, "Spotify", "other!app", &Launch::Aumid("Other!App".into()), "Spotify"));
        assert!(!plays("", "", &k, &path(chrome), ""), "a player that gives no id");
    }
}
