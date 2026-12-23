//! Spotlight's sources and ranking (the window is `ui::spotlight`; instant answers live in
//! `system::quick`).
//!
//! Sources, all queried on worker threads (the UI thread never waits on any of them):
//!  - Applications: the Apps folder (`shell:AppsFolder` = Start menu shortcuts + packaged apps),
//!    plus the Start menu `.lnk` behind each desktop app. Kept in memory, refreshed in the
//!    background when Spotlight opens (at most every 30 s).
//!  - Windows: the open app windows (handed over by the app from the dock's list on open).
//!  - System Settings: a curated list of `ms-settings:` pages with keywords; system commands
//!    (Lock, Sleep, Restart…, Shut Down…, Log Out…, Empty Trash…).
//!  - Projects: aroot's Projects (workflow.ini): Return opens the project.
//!  - Files and folders: the Windows Search index over OLE DB (`Search.CollatorDSO`, SYSTEMINDEX).
//!    File-name matches rank above content matches. No indexer -> no files (logged once).
//!  - Paths (`C:\`, `~\`, `%appdata%\`) are browsed directly; URLs open; `>` runs a command.
//!  - Instant answers: calculator, unit conversion, developer helpers (`system::quick`).
//!  - Clipboard history (Windows clipboard history, Ctrl+4).
//!  - Nothing else: no filler rows ("search the web", "search in File Explorer"). A query
//!    without a match has no results; Spotlight hands it to an asker if one is registered.
//!
//! The fast sources answer at once; the index is asked ~60 ms after the last keystroke, and an
//! answer for an older query is dropped before it is sent. Idle threads block on a channel.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Search::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::system::quick;
use crate::util::log;

// ---------------------------------------------------------------- results

/// What a row is; also decides its section. Sections appear in this order.
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord, Hash)]
pub enum Kind {
    Calc,
    Convert,
    Dev,
    App,
    Window,
    Setting,
    Command,
    Project,
    Document,
    Folder,
    Image,
    Movie,
    Music,
    Other,
    Clipboard,
    Web,
}

impl Kind {
    pub fn group(self) -> &'static str {
        match self {
            Kind::Calc => "Calculator",
            Kind::Convert => "Conversion",
            Kind::Dev => "Developer",
            Kind::App => "Applications",
            Kind::Window => "Windows",
            Kind::Setting => "System Settings",
            Kind::Command => "Commands",
            Kind::Project => "Projects",
            Kind::Document => "Documents",
            Kind::Folder => "Folders",
            Kind::Image => "Images",
            Kind::Movie => "Movies",
            Kind::Music => "Music",
            Kind::Other => "Other",
            Kind::Clipboard => "Clipboard",
            Kind::Web => "Websites",
        }
    }

    /// Rows per section (the list scrolls past ~9 rows anyway).
    fn cap(self, filtered: bool) -> usize {
        if filtered {
            return 60;
        }
        match self {
            Kind::App => 8,
            Kind::Window => 6,
            Kind::Setting => 5,
            Kind::Document => 10,
            Kind::Folder => 6,
            Kind::Dev => 4,
            _ => 5,
        }
    }

    pub fn is_file(self) -> bool {
        matches!(self, Kind::Document | Kind::Folder | Kind::Image | Kind::Movie | Kind::Music | Kind::Other)
    }

    fn in_filter(self, f: Filter) -> bool {
        match f {
            Filter::All => self != Kind::Clipboard,
            Filter::Apps => matches!(self, Kind::App | Kind::Window),
            Filter::Files => self.is_file(),
            Filter::Actions => matches!(self, Kind::Setting | Kind::Command | Kind::Project | Kind::Dev | Kind::Calc | Kind::Convert),
            Filter::Clipboard => self == Kind::Clipboard,
        }
    }
}

/// The category filters (Ctrl+1…4, like Tahoe's Cmd+1…4).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Filter {
    #[default]
    All,
    Apps,
    Files,
    Actions,
    Clipboard,
}

impl Filter {
    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "",
            Filter::Apps => "Applications",
            Filter::Files => "Files",
            Filter::Actions => "Actions",
            Filter::Clipboard => "Clipboard",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Icon {
    /// Loaded with `icons::load`: a path or "shell:AppsFolder\<id>".
    Shell(String),
    /// A Segoe Fluent glyph on a coloured rounded square (System Settings, commands, answers).
    Glyph(char, (u8, u8, u8)),
}

/// System commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sys {
    Lock,
    Sleep,
    Restart,
    ShutDown,
    LogOut,
    EmptyTrash,
}

/// What Return does.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// Open a path, URI or "shell:AppsFolder\...".
    Open(String),
    /// Put a value on the clipboard (calculator, conversion, developer answers).
    Copy(String),
    /// Switch to an open window.
    Window(isize),
    /// Open a project, like the Projects menu.
    Project { path: String, name: String, git: bool, vault: Option<String> },
    System(Sys),
    /// Put a clipboard-history item back on the clipboard (by its id).
    Clip(String),
    /// Run a command line in a terminal (`> …`).
    Shell(String),
    /// Start a timer (milliseconds).
    Timer(u64),
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub kind: Kind,
    pub name: String,
    pub sub: String,
    pub act: Act,
    /// The file system path behind the row (Show in File Explorer, Open With, Properties…).
    pub path: Option<String>,
    /// What Ctrl+C copies.
    pub copy: String,
    /// What Tab puts into the field (path browsing).
    pub complete: Option<String>,
    pub icon: Icon,
    pub score: i32,
    /// Usage key; also keeps the selection on the same row when results refine.
    pub key: String,
}

impl Hit {
    fn new(kind: Kind, name: impl Into<String>, sub: impl Into<String>, act: Act, icon: Icon, key: impl Into<String>) -> Hit {
        Hit { kind, name: name.into(), sub: sub.into(), act, path: None, copy: String::new(), complete: None, icon, score: 0, key: key.into() }
    }
}

pub struct Section {
    pub title: String,
    pub hits: Vec<Hit>,
}

pub struct Results {
    pub gen: u64,
    pub sections: Vec<Section>,
    /// The index has answered (false = only the fast sources so far).
    pub complete: bool,
}

/// An open window, as the dock knows it.
#[derive(Clone, Debug)]
pub struct WinEntry {
    pub hwnd: isize,
    pub title: String,
    pub app: String,
    pub icon: String,
}

// ---------------------------------------------------------------- matching

fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
}

/// Optimal string alignment distance (one transposition counts as one edit), capped.
fn edits(a: &[char], b: &[char]) -> usize {
    let (n, m) = (a.len(), b.len());
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, v) in d[0].iter_mut().enumerate() {
        *v = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[n][m]
}

/// How well `name` matches `q` (both lowercase, `q` trimmed): exact > prefix > every query word
/// starts a word > initials > substring > one typo > letters in order. None = no match.
pub fn match_score(name: &str, q: &str) -> Option<i32> {
    if q.is_empty() || name.is_empty() {
        return None;
    }
    if name == q {
        return Some(1000);
    }
    let extra = (name.chars().count() as i32 - q.chars().count() as i32).clamp(0, 60);
    if name.starts_with(q) {
        return Some(900 - extra);
    }
    // Separators don't count: "wifi" / "wi fi" -> Wi-Fi.
    let squash = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let (sn, sq) = (squash(name), squash(q));
    if !sq.is_empty() && sn == sq {
        return Some(980);
    }
    if sq.chars().count() >= 3 && sn.starts_with(&sq) {
        return Some(880 - extra);
    }
    let qw: Vec<&str> = words(q).collect();
    let nw: Vec<&str> = words(name).collect();
    if qw.is_empty() {
        return name.contains(q).then_some(300);
    }
    // "code" -> Visual Studio Code, "dev man" -> Device Manager.
    if qw.iter().all(|w| nw.iter().any(|n| n.starts_with(w))) {
        let first = nw.first().is_some_and(|n| n.starts_with(qw[0]));
        return Some(if first { 780 } else { 700 } - extra / 4);
    }
    let ql = q.chars().count();
    // Initials: "vsc" -> Visual Studio Code.
    if qw.len() == 1 && ql >= 2 && nw.len() >= 2 {
        let ini: String = nw.iter().filter_map(|w| w.chars().next()).collect();
        if ini.starts_with(q) {
            return Some(620);
        }
    }
    // Inside a word only from 3 characters on ("bl" finding "Roblox" is noise).
    if ql >= 3 && name.contains(q) {
        return Some(400 - extra);
    }
    // One typo at the start of a word, from 4 characters on: "blutooth", "chorme", "spotfy".
    if qw.len() == 1 && ql >= 4 {
        let qc: Vec<char> = q.chars().collect();
        for w in &nw {
            let wc: Vec<char> = w.chars().collect();
            // The word, or its start while it is still being typed (prefix length ±1).
            let near = (qc.len() - 1..=qc.len() + 1).filter(|&n| n <= wc.len()).any(|n| edits(&wc[..n], &qc) <= 1);
            if near {
                return Some(330 - extra / 4);
            }
        }
    }
    // Letters in order, starting at a word ("vscd", "chrm"): the weakest match.
    if ql >= 3 && qw.len() == 1 {
        let qc: Vec<char> = q.chars().collect();
        if nw.iter().any(|w| w.starts_with(qc[0])) {
            let mut k = 0;
            let mut gaps = 0;
            let mut started = false;
            for c in sn.chars() {
                if k < qc.len() && c == qc[k] {
                    k += 1;
                    started = true;
                } else if started {
                    gaps += 1;
                }
            }
            if k == qc.len() && gaps <= 12 {
                return Some(240 - gaps * 4);
            }
        }
    }
    None
}

// ---------------------------------------------------------------- System Settings

const BLUE: (u8, u8, u8) = (0, 122, 255);
const GREEN: (u8, u8, u8) = (52, 199, 89);
const ORANGE: (u8, u8, u8) = (255, 149, 0);
const RED: (u8, u8, u8) = (255, 59, 48);
const PURPLE: (u8, u8, u8) = (175, 82, 222);
const INDIGO: (u8, u8, u8) = (88, 86, 214);
const PINK: (u8, u8, u8) = (255, 45, 85);
const TEAL: (u8, u8, u8) = (48, 176, 199);
const GRAY: (u8, u8, u8) = (142, 142, 147);

/// (name, URI, keywords, Segoe Fluent glyph, tile colour).
/// Label, keywords, target, glyph, tint.
type Entry<T> = (&'static str, &'static str, T, char, (u8, u8, u8));

const SETTINGS: &[Entry<&str>] = &[
    ("Bluetooth & devices", "ms-settings:bluetooth", "bluetooth devices pair headphones earbuds speaker controller", '\u{E702}', BLUE),
    ("Wi-Fi", "ms-settings:network-wifi", "wifi wi-fi wireless wlan network internet hotspot", '\u{E701}', BLUE),
    ("Network & internet", "ms-settings:network", "network internet ethernet status ip adapter data usage", '\u{E774}', BLUE),
    ("VPN", "ms-settings:network-vpn", "vpn virtual private network", '\u{E705}', BLUE),
    ("Airplane mode", "ms-settings:network-airplanemode", "airplane flight mode radios", '\u{E709}', ORANGE),
    ("Mobile hotspot", "ms-settings:network-mobilehotspot", "mobile hotspot tethering share internet", '\u{E704}', GREEN),
    ("Proxy", "ms-settings:network-proxy", "proxy server", '\u{E774}', GRAY),
    ("Display", "ms-settings:display", "display screen monitor resolution brightness scale scaling hdr refresh rate orientation", '\u{E7F4}', BLUE),
    ("Night light", "ms-settings:nightlight", "night light night shift blue light warm colour color temperature", '\u{E708}', ORANGE),
    ("Sound", "ms-settings:sound", "sound audio volume speakers headphones microphone output input", '\u{E767}', PINK),
    ("Notifications", "ms-settings:notifications", "notifications alerts banners do not disturb", '\u{EA8F}', RED),
    ("Focus", "ms-settings:quiethours", "focus do not disturb quiet hours concentration", '\u{E708}', INDIGO),
    ("Power & battery", "ms-settings:powersleep", "power battery sleep energy saver screen timeout lid shutdown", '\u{E83F}', GREEN),
    ("Storage", "ms-settings:storagesense", "storage disk space drive cleanup storage sense", '\u{EDA2}', GRAY),
    ("Multitasking", "ms-settings:multitasking", "multitasking snap windows alt tab virtual desktops", '\u{E7C4}', BLUE),
    ("Clipboard", "ms-settings:clipboard", "clipboard history copy paste", '\u{E77F}', GRAY),
    ("About", "ms-settings:about", "about this pc device name specifications windows version rename", '\u{E946}', GRAY),
    ("Personalization", "ms-settings:personalization", "personalization appearance theme", '\u{E771}', PURPLE),
    ("Background", "ms-settings:personalization-background", "background wallpaper desktop picture", '\u{E91B}', TEAL),
    ("Colors", "ms-settings:colors", "colors colours accent dark mode light mode appearance transparency", '\u{E790}', PURPLE),
    ("Themes", "ms-settings:themes", "themes cursor desktop icons", '\u{E771}', PURPLE),
    ("Lock screen", "ms-settings:lockscreen", "lock screen", '\u{E72E}', PURPLE),
    ("Fonts", "ms-settings:fonts", "fonts typefaces", '\u{E8D2}', GRAY),
    ("Taskbar", "ms-settings:taskbar", "taskbar system tray notification area", '\u{E75B}', BLUE),
    ("Start", "ms-settings:personalization-start", "start menu", '\u{E8FC}', BLUE),
    ("Installed apps", "ms-settings:appsfeatures", "apps installed apps uninstall programs features", '\u{E71D}', BLUE),
    ("Default apps", "ms-settings:defaultapps", "default apps browser file associations open with", '\u{E71D}', BLUE),
    ("Startup apps", "ms-settings:startupapps", "startup apps login items autostart", '\u{E7E8}', BLUE),
    ("Optional features", "ms-settings:optionalfeatures", "optional features", '\u{E71D}', GRAY),
    ("Accounts", "ms-settings:yourinfo", "accounts your info user profile picture microsoft account", '\u{E77B}', BLUE),
    ("Sign-in options", "ms-settings:signinoptions", "sign-in options password pin windows hello face fingerprint", '\u{E8D7}', BLUE),
    ("Email & accounts", "ms-settings:emailandaccounts", "email accounts", '\u{E715}', BLUE),
    ("Family", "ms-settings:family-group", "family other users", '\u{E716}', BLUE),
    ("Windows Backup", "ms-settings:backup", "backup onedrive sync restore", '\u{E753}', BLUE),
    ("Date & time", "ms-settings:dateandtime", "date time clock time zone", '\u{E823}', BLUE),
    ("Language & region", "ms-settings:regionlanguage", "language region country format locale", '\u{E774}', BLUE),
    ("Typing", "ms-settings:typing", "typing autocorrect spelling touch keyboard", '\u{E765}', GRAY),
    ("Speech", "ms-settings:speech", "speech voice microphone dictation", '\u{E720}', GRAY),
    ("Gaming", "ms-settings:gaming-gamebar", "gaming game bar game mode xbox captures", '\u{E7FC}', GREEN),
    ("Game Mode", "ms-settings:gaming-gamemode", "game mode performance", '\u{E7FC}', GREEN),
    ("Accessibility", "ms-settings:easeofaccess", "accessibility ease of access vision hearing", '\u{E776}', BLUE),
    ("Text size", "ms-settings:easeofaccess-display", "text size larger text", '\u{E8D2}', BLUE),
    ("Contrast themes", "ms-settings:easeofaccess-highcontrast", "contrast themes high contrast", '\u{E706}', BLUE),
    ("Narrator", "ms-settings:easeofaccess-narrator", "narrator screen reader", '\u{E776}', BLUE),
    ("Magnifier", "ms-settings:easeofaccess-magnifier", "magnifier zoom", '\u{E71E}', BLUE),
    ("Mouse", "ms-settings:mousetouchpad", "mouse pointer cursor speed scroll buttons", '\u{E962}', GRAY),
    ("Touchpad", "ms-settings:devices-touchpad", "touchpad trackpad gestures", '\u{EFA5}', GRAY),
    ("Keyboard", "ms-settings:keyboard", "keyboard input layout", '\u{E765}', GRAY),
    ("Printers & scanners", "ms-settings:printers", "printers scanners print", '\u{E749}', GRAY),
    ("Camera", "ms-settings:camera", "camera webcam", '\u{E722}', GRAY),
    ("Privacy & security", "ms-settings:privacy", "privacy security permissions location camera microphone", '\u{E72E}', BLUE),
    ("Windows Security", "ms-settings:windowsdefender", "windows security defender antivirus virus firewall", '\u{EA18}', BLUE),
    ("Location", "ms-settings:privacy-location", "location gps", '\u{E81D}', BLUE),
    ("Windows Update", "ms-settings:windowsupdate", "windows update updates upgrade patch", '\u{E895}', BLUE),
    ("Recovery", "ms-settings:recovery", "recovery reset this pc restore advanced startup", '\u{E777}', GRAY),
    ("Activation", "ms-settings:activation", "activation product key license", '\u{E930}', GRAY),
    ("Troubleshoot", "ms-settings:troubleshoot", "troubleshoot fix problems", '\u{E90F}', GRAY),
    ("For developers", "ms-settings:developers", "developer mode for developers sudo", '\u{E943}', GRAY),
    ("Remote Desktop", "ms-settings:remotedesktop", "remote desktop rdp", '\u{E7F8}', GRAY),
    ("Nearby sharing", "ms-settings:crossdevice", "nearby sharing share", '\u{E72D}', BLUE),
];


fn setting_hits(q: &str, usage: &Usage, out: &mut Vec<Hit>) {
    for &(name, uri, keys, glyph, color) in SETTINGS {
        let by_name = match_score(&name.to_lowercase(), q);
        // Keywords count less than the name, never as an exact hit, and only from the start
        // of a word.
        let by_keys = match_score(keys, q).filter(|&s| s >= 650).map(|s| s.min(700) - 120);
        let Some(score) = by_name.max(by_keys) else { continue };
        let key = format!("set:{uri}");
        let mut h = Hit::new(Kind::Setting, name, "System Settings", Act::Open(uri.into()), Icon::Glyph(glyph, color), key.clone());
        h.copy = uri.into();
        h.score = score + usage.boost(&key);
        out.push(h);
    }
}

/// Glyphs of the System Settings and command rows (the render check verifies the icon font).
#[cfg(aroot_dev)]
pub fn glyphs() -> Vec<(&'static str, char)> {
    SETTINGS.iter().map(|s| (s.0, s.3)).chain(COMMANDS.iter().map(|c| (c.0, c.3))).collect()
}

// ---------------------------------------------------------------- system commands

/// (name, keywords, command, glyph, colour)
const COMMANDS: &[Entry<Sys>] = &[
    ("Lock Screen", "lock screen computer pc away", Sys::Lock, '\u{E72E}', INDIGO),
    ("Sleep", "sleep suspend standby", Sys::Sleep, '\u{E708}', INDIGO),
    ("Restart…", "restart reboot", Sys::Restart, '\u{E777}', ORANGE),
    ("Shut Down…", "shut down shutdown power off turn off", Sys::ShutDown, '\u{E7E8}', RED),
    ("Log Out…", "log out logout sign out signout log off", Sys::LogOut, '\u{E748}', GRAY),
    ("Empty Trash…", "empty trash recycle bin delete", Sys::EmptyTrash, '\u{E74D}', GRAY),
];

fn command_hits(q: &str, usage: &Usage, all: bool, out: &mut Vec<Hit>) {
    for (i, &(name, keys, sys, glyph, color)) in COMMANDS.iter().enumerate() {
        let score = if all {
            // Listed in their own order (Lock, Sleep, Restart, Shut Down, Log Out, Empty Trash).
            Some(600 - i as i32)
        } else {
            let by_name = match_score(&name.trim_end_matches('…').to_lowercase(), q);
            let by_keys = match_score(keys, q).filter(|&s| s >= 650).map(|s| s.min(700) - 100);
            by_name.max(by_keys)
        };
        let Some(score) = score else { continue };
        let key = format!("sys:{name}");
        let mut h = Hit::new(Kind::Command, name, "Command", Act::System(sys), Icon::Glyph(glyph, color), key.clone());
        h.score = score + usage.boost(&key);
        out.push(h);
    }
}

// ---------------------------------------------------------------- applications

#[derive(Clone, Debug)]
pub struct AppEntry {
    pub name: String,
    lower: String,
    /// Apps-folder id (AUMID or known-folder path) when the app is in the Apps folder.
    pub id: Option<String>,
    /// The Start menu shortcut, for desktop apps.
    pub lnk: Option<String>,
}

/// A project from aroot's Projects (workflow.ini).
#[derive(Clone, Debug)]
pub struct ProjEntry {
    pub name: String,
    lower: String,
    pub path: String,
    pub git: bool,
    pub branch: Option<String>,
    pub vault: Option<String>,
}

#[derive(Default)]
pub struct Catalog {
    pub apps: Vec<AppEntry>,
    pub projects: Vec<ProjEntry>,
    /// How long building it took.
    pub ms: f32,
}

fn known_folder(id: &GUID) -> Option<String> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

fn junk_name(lower: &str) -> bool {
    lower.starts_with("uninstall")
        || lower.contains("uninstall ")
        || lower.ends_with(" uninstall")
        || lower.ends_with(" website")
        || lower.ends_with(" on the web")
        || lower.contains("read me")
        || lower.ends_with("readme")
        || lower.ends_with("release notes")
        || lower.ends_with(" help")
        || lower.ends_with(" documentation")
}

fn junk_target(lower: &str) -> bool {
    lower.contains("://")
        || [".url", ".chm", ".txt", ".pdf", ".html", ".htm", ".rtf", ".ini", ".log", ".md", ".hlp"]
            .iter()
            .any(|e| lower.ends_with(e))
}

/// Every .lnk under the Start menu folders: lowercase name -> path.
fn start_menu_links() -> HashMap<String, String> {
    fn walk(dir: &std::path::Path, depth: u32, out: &mut HashMap<String, String>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if depth < 4 {
                    walk(&p, depth + 1, out);
                }
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    out.entry(stem.to_lowercase()).or_insert_with(|| p.to_string_lossy().into_owned());
                }
            }
        }
    }
    let mut out = HashMap::new();
    for id in [&FOLDERID_Programs, &FOLDERID_CommonPrograms] {
        if let Some(d) = known_folder(id) {
            walk(std::path::Path::new(&d), 0, &mut out);
        }
    }
    out
}

/// Every app in `shell:AppsFolder`: (display name, parsing id).
unsafe fn apps_folder() -> Vec<(String, String)> {
    let mut v = Vec::new();
    let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(w!("shell:AppsFolder"), None) else { return v };
    let Ok(en) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return v };
    loop {
        let mut items: [Option<IShellItem>; 16] = Default::default();
        let mut got = 0u32;
        if en.Next(&mut items, Some(&mut got)).is_err() || got == 0 {
            break;
        }
        for it in items.iter().take(got as usize).flatten() {
            let name = it.GetDisplayName(SIGDN_NORMALDISPLAY).ok().and_then(|p| {
                let s = p.to_string().ok();
                CoTaskMemFree(Some(p.0 as *const _));
                s
            });
            let id = it.GetDisplayName(SIGDN_PARENTRELATIVEPARSING).ok().and_then(|p| {
                let s = p.to_string().ok();
                CoTaskMemFree(Some(p.0 as *const _));
                s
            });
            if let (Some(n), Some(i)) = (name, id) {
                if !n.is_empty() && !i.is_empty() {
                    v.push((n, i));
                }
            }
        }
    }
    v
}

/// Build the catalog: apps + projects (COM must be initialized on this thread). ~100-300 ms.
pub fn build_catalog() -> Catalog {
    let t0 = Instant::now();
    let links = start_menu_links();
    let folder = unsafe { apps_folder() };
    let mut seen = HashSet::new();
    let mut apps = Vec::with_capacity(folder.len() + 16);
    for (name, id) in folder {
        let lower = name.to_lowercase();
        if junk_name(&lower) || junk_target(&id.to_lowercase()) || !seen.insert(lower.clone()) {
            continue;
        }
        let lnk = links.get(&lower).cloned();
        apps.push(AppEntry { name, lower, id: Some(id), lnk });
    }
    // Shortcuts the Apps folder doesn't list (rare): still apps.
    for (lower, path) in &links {
        if junk_name(lower) || !seen.insert(lower.clone()) {
            continue;
        }
        let name = std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        apps.push(AppEntry { name, lower: lower.clone(), id: None, lnk: Some(path.clone()) });
    }
    let settings = crate::features::settings::Settings::load();
    let projects = crate::features::projects::scan(&settings)
        .into_iter()
        .map(|p| ProjEntry { lower: p.name.to_lowercase(), name: p.name, path: p.path, git: p.git, branch: p.branch, vault: p.vault })
        .collect();
    Catalog { apps, projects, ms: t0.elapsed().as_secs_f32() * 1000.0 }
}

fn app_hits(q: &str, cat: &Catalog, usage: &Usage, all: bool, out: &mut Vec<Hit>) {
    let short = q.chars().count() <= 3;
    for a in &cat.apps {
        let score = if all { Some(0) } else { match_score(&a.lower, q) };
        let Some(score) = score else { continue };
        let (target, icon) = match (&a.lnk, &a.id) {
            // The shortcut keeps its arguments and working folder.
            (Some(l), _) => (l.clone(), a.id.as_ref().map(|i| format!("shell:AppsFolder\\{i}")).unwrap_or_else(|| l.clone())),
            (None, Some(i)) => (format!("shell:AppsFolder\\{i}"), format!("shell:AppsFolder\\{i}")),
            (None, None) => continue,
        };
        let key = format!("app:{}", a.lower);
        let mut h = Hit::new(Kind::App, a.name.clone(), "Application", Act::Open(target), Icon::Shell(icon), key.clone());
        h.path = a.lnk.clone();
        h.copy = a.lnk.clone().unwrap_or_else(|| a.name.clone());
        // Apps win short queries ("ch" -> Chrome before "Charts.xlsx").
        h.score = score + if short { 120 } else { 40 } + usage.boost(&key) * if all { 4 } else { 1 };
        out.push(h);
    }
}

fn window_hits(q: &str, wins: &[WinEntry], all: bool, out: &mut Vec<Hit>) {
    for w in wins {
        let by_title = match_score(&w.title.to_lowercase(), q);
        let by_app = match_score(&w.app.to_lowercase(), q).map(|s| s - 60);
        let score = if all { Some(300) } else { by_title.max(by_app) };
        let Some(score) = score else { continue };
        let icon = if w.icon.is_empty() { Icon::Glyph('\u{E737}', BLUE) } else { Icon::Shell(w.icon.clone()) };
        let sub = if w.app.is_empty() { "Window".to_string() } else { format!("Window  ·  {}", w.app) };
        let mut h = Hit::new(Kind::Window, w.title.clone(), sub, Act::Window(w.hwnd), icon, format!("win:{}", w.hwnd));
        h.copy = w.title.clone();
        h.score = score;
        out.push(h);
    }
}

fn project_hits(q: &str, cat: &Catalog, usage: &Usage, all: bool, out: &mut Vec<Hit>) {
    let home = profile();
    for p in &cat.projects {
        let score = if all { Some(400) } else { match_score(&p.lower, q) };
        let Some(score) = score else { continue };
        let key = format!("proj:{}", p.path.to_lowercase());
        let mut sub = format!("Project  ·  Return: {}", crate::features::ext::project_verb().map_or("Open Terminal Here", |v| v.0));
        if let Some(b) = &p.branch {
            sub = format!("Project on {b}  ·  {}", short_path(&p.path, &home));
        }
        let act = Act::Project { path: p.path.clone(), name: p.name.clone(), git: p.git, vault: p.vault.clone() };
        let mut h = Hit::new(Kind::Project, p.name.clone(), sub, act, Icon::Shell(p.path.clone()), key.clone());
        h.path = Some(p.path.clone());
        h.copy = p.path.clone();
        h.score = score + 20 + usage.boost(&key);
        out.push(h);
    }
}

// ---------------------------------------------------------------- instant answers

const BLUE_GRAY: (u8, u8, u8) = (99, 99, 102);

fn random16() -> [u8; 16] {
    let g = unsafe { CoCreateGuid() }.unwrap_or_default();
    let mut b = [0u8; 16];
    b[..4].copy_from_slice(&g.data1.to_le_bytes());
    b[4..6].copy_from_slice(&g.data2.to_le_bytes());
    b[6..8].copy_from_slice(&g.data3.to_le_bytes());
    b[8..].copy_from_slice(&g.data4);
    b
}

/// Local time minus UTC, in minutes (now).
fn local_offset_min() -> i64 {
    use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    let (l, u) = unsafe { (GetLocalTime(), GetSystemTime()) };
    let mins = |t: windows::Win32::Foundation::SYSTEMTIME| {
        let days = quick::parse_date(&format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay), 0).unwrap_or(0) / 86_400;
        days * 1440 + t.wHour as i64 * 60 + t.wMinute as i64
    };
    mins(l) - mins(u)
}

fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Longest query that is still tried as a calculation or conversion (nobody types one longer;
/// a pasted wall of text isn't parsed). Developer answers (hashes, base64) take any length.
const CALC_MAX_CHARS: usize = 512;

/// Calculator / conversion / developer answers: (the top hit, more answers).
fn quick_hits(q: &str) -> (Option<Hit>, Vec<Hit>) {
    let short = q.chars().count() <= CALC_MAX_CHARS;
    if let Some(ms) = short.then(|| crate::features::timer::phrase(q)).flatten() {
        let name = format!("Start a Timer for {}", crate::features::timer::words(ms));
        let mut h = Hit::new(Kind::Command, name, "A banner and a chime tell you when it is over", Act::Timer(ms), Icon::Glyph('\u{E916}', ORANGE), "timer");
        h.score = 2000;
        return (Some(h), Vec::new());
    }
    if let Some(c) = short.then(|| quick::calc(q)).flatten() {
        let mut h = Hit::new(Kind::Calc, format!("= {}", c.shown), format!("{}  ·  Return copies the result", q.trim()), Act::Copy(c.copy.clone()), Icon::Glyph('\u{E8EF}', ORANGE), "calc");
        h.copy = c.copy;
        h.score = 2000;
        return (Some(h), Vec::new());
    }
    if let Some(c) = short.then(|| quick::convert(q)).flatten() {
        let mut h = Hit::new(Kind::Convert, format!("= {}", c.shown), format!("{}  ·  Return copies the result", c.line), Act::Copy(c.copy.clone()), Icon::Glyph('\u{E8AB}', TEAL), "convert");
        h.copy = c.copy;
        h.score = 2000;
        return (Some(h), Vec::new());
    }
    let mut v: Vec<Hit> = quick::dev(q, now_unix(), local_offset_min(), random16())
        .into_iter()
        .enumerate()
        .map(|(i, d)| {
            let mut h = Hit::new(Kind::Dev, d.shown, d.sub, Act::Copy(d.copy.clone()), Icon::Glyph('\u{E943}', BLUE_GRAY), format!("dev{i}"));
            h.copy = d.copy;
            h.score = 1900 - i as i32;
            h
        })
        .collect();
    if v.is_empty() {
        return (None, v);
    }
    let top = v.remove(0);
    (Some(top), v)
}

// ---------------------------------------------------------------- paths, URLs, commands

fn profile() -> String {
    std::env::var("USERPROFILE").unwrap_or_default()
}

/// The user folder shortened to "~".
fn short_path(p: &str, home: &str) -> String {
    // `get` so a home length that falls inside a multi-byte character ("D:\音乐") is no match, not a panic.
    if !home.is_empty() && p.get(..home.len()).is_some_and(|h| h.eq_ignore_ascii_case(home)) {
        format!("~{}", &p[home.len()..])
    } else {
        p.to_string()
    }
}

/// `~\x`, `%appdata%\x`, `C:\x`, `\\server\share\x` -> an absolute path; None = not a path.
pub fn expand_path(q: &str) -> Option<String> {
    let q = q.trim().replace('/', "\\");
    let b = q.as_bytes();
    let absolute = (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') || q.starts_with("\\\\");
    if absolute {
        return Some(if q.len() == 2 { format!("{q}\\") } else { q });
    }
    if q == "~" || q.starts_with("~\\") {
        return Some(format!("{}{}", profile(), &q[1..]));
    }
    if let Some(rest) = q.strip_prefix('%') {
        let (var, tail) = rest.split_once('%')?;
        let v = std::env::var(var).ok()?;
        return Some(format!("{v}{tail}"));
    }
    None
}

fn file_hit(path: &std::path::Path, is_dir: bool) -> Hit {
    let p = path.to_string_lossy().into_owned();
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone());
    let kind = if is_dir { Kind::Folder } else { file_kind(&p, "") };
    let sub = if is_dir { "Folder  ·  Tab goes into it" } else { "File" };
    let mut h = Hit::new(kind, name, sub, Act::Open(p.clone()), Icon::Shell(p.clone()), format!("file:{}", p.to_lowercase()));
    h.path = Some(p.clone());
    h.copy = p.clone();
    h.complete = Some(if is_dir { format!("{}\\", p.trim_end_matches('\\')) } else { p });
    h
}

/// `\\server\share` paths and mapped network drives: one stat or listing there can wait
/// seconds for the server.
fn is_remote(path: &str) -> bool {
    const DRIVE_REMOTE: u32 = 4;
    let b = path.as_bytes();
    if path.starts_with("\\\\") {
        return true;
    }
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let root = HSTRING::from(format!("{}:\\", b[0] as char));
        return unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(&root) } == DRIVE_REMOTE;
    }
    false
}

/// Browse a typed path: the folder's entries starting with what follows the last `\`
/// (folders first). Returns (section title, hits). `stale` = a newer query is waiting: then a
/// network path skips the slow file-system calls (its result would be dropped anyway).
fn path_hits(q: &str, stale: &dyn Fn() -> bool) -> Option<(String, Vec<Hit>)> {
    let full = expand_path(q)?;
    let home = profile();
    let (dir, part) = if full.ends_with('\\') {
        (full.clone(), String::new())
    } else {
        let i = full.rfind('\\')?;
        (full[..=i].to_string(), full[i + 1..].to_lowercase())
    };
    let mut out = Vec::new();
    let title = format!("In {}", short_path(dir.trim_end_matches('\\'), &home));
    // Typing a network path sends a query per key: only the newest one waits for the server.
    let remote = is_remote(&full);
    let skip = || remote && stale();
    if skip() {
        return Some((title, out));
    }
    let exact = std::path::Path::new(&full);
    if !full.ends_with('\\') && exact.exists() {
        let mut h = file_hit(exact, exact.is_dir());
        h.score = 3000;
        out.push(h);
    }
    // (not a prefix match, hidden, not a folder, name): hidden entries (.git, desktop.ini) last.
    let mut entries: Vec<(bool, bool, bool, String, std::path::PathBuf)> = Vec::new();
    if skip() {
        return Some((title, out));
    }
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten().take(5000) {
            let name = e.file_name().to_string_lossy().into_owned();
            let lower = name.to_lowercase();
            let prefix = lower.starts_with(&part);
            if !(prefix || (part.chars().count() >= 2 && lower.contains(&part))) || lower == part {
                continue;
            }
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            let hidden = lower.starts_with('.') || {
                use std::os::windows::fs::MetadataExt;
                e.metadata().map(|m| m.file_attributes() & 0x6 != 0).unwrap_or(false)
            };
            entries.push((!prefix, hidden && !part.starts_with('.'), !is_dir, lower, e.path()));
        }
    }
    entries.sort();
    for (i, (_, _, not_dir, _, p)) in entries.into_iter().take(60).enumerate() {
        let mut h = file_hit(&p, !not_dir);
        h.score = 2000 - i as i32;
        out.push(h);
    }
    Some((title, out))
}

/// A URL to open directly: "https://x", "www.x.y", "github.com/a".
fn url_of(q: &str) -> Option<String> {
    let q = q.trim();
    if q.contains(char::is_whitespace) || q.len() < 4 {
        return None;
    }
    let l = q.to_lowercase();
    if l.starts_with("http://") || l.starts_with("https://") {
        return Some(q.to_string());
    }
    if l.starts_with("www.") {
        return Some(format!("https://{q}"));
    }
    let host = l.split(['/', '?', '#']).next().unwrap_or("");
    let tld = host.rsplit('.').next().unwrap_or("");
    const TLDS: &[&str] = &[
        "com", "net", "org", "io", "dev", "app", "ai", "co", "id", "me", "edu", "gov", "uk", "de", "info", "xyz", "gg", "tv", "so", "sh", "ly", "fm", "to", "us", "jp", "page",
    ];
    let ok_host = host.contains('.') && host.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    (ok_host && TLDS.contains(&tld)).then(|| format!("https://{q}"))
}

/// `q` only looks like an address ("deploy.sh"): it may be a file's name as well.
fn guessed_url(q: &str) -> bool {
    let l = q.trim().to_lowercase();
    url_of(&l).is_some() && !["http://", "https://", "www."].iter().any(|p| l.starts_with(p))
}

fn url_hit(url: &str) -> Hit {
    let mut h = Hit::new(Kind::Web, format!("Open {}", url.trim_start_matches("https://").trim_start_matches("http://")), "Website, in your default browser", Act::Open(url.into()), Icon::Glyph('\u{E774}', BLUE), "url");
    h.copy = url.into();
    h.score = 2500;
    h
}

fn shell_hit(cmd: &str) -> Hit {
    let mut h = Hit::new(Kind::Command, format!("Run \u{201C}{cmd}\u{201D}"), "In a new terminal window (PowerShell)", Act::Shell(cmd.into()), Icon::Glyph('\u{E756}', BLUE_GRAY), "shell");
    h.copy = cmd.into();
    h.score = 2500;
    h
}

// ---------------------------------------------------------------- the Windows Search index

/// DBGUID_DEFAULT: the provider's default SQL dialect.
const DBGUID_DEFAULT: GUID = GUID::from_u128(0xc8b521fb_5cf3_11ce_ade5_00aa0044773d);

struct Index {
    cmd: IDBCreateCommand,
}

struct FileRow {
    path: String,
    name: String,
    ty: String,
    rank: i32,
}

impl Index {
    fn open() -> Result<Index> {
        unsafe {
            let init: IDataInitialize = CoCreateInstance(&MSDAINITIALIZE, None, CLSCTX_INPROC_SERVER)?;
            let mut ds: Option<IUnknown> = None;
            init.GetDataSource(
                None,
                CLSCTX_INPROC_SERVER.0,
                w!("Provider=Search.CollatorDSO;Extended Properties='Application=Windows';"),
                &IDBInitialize::IID,
                &mut ds,
            )?;
            let ds: IDBInitialize = ds.ok_or_else(|| Error::from(E_FAIL))?.cast()?;
            ds.Initialize()?;
            let cs: IDBCreateSession = ds.cast()?;
            let sess = cs.CreateSession(None, &IDBCreateCommand::IID)?;
            Ok(Index { cmd: sess.cast()? })
        }
    }

    /// Run a SELECT of (path, file name, item type, rank).
    fn run(&self, sql: &str) -> Result<Vec<FileRow>> {
        const CH: usize = 520;
        const SLOT: usize = 16 + CH * 2;
        unsafe {
            let cmd: ICommandText = self.cmd.CreateCommand(None, &ICommandText::IID)?.cast()?;
            cmd.SetCommandText(&DBGUID_DEFAULT, &HSTRING::from(sql))?;
            let mut unk: Option<IUnknown> = None;
            cmd.Execute(None, &IRowset::IID, None, None, Some(&mut unk))?;
            let rowset: IRowset = unk.ok_or_else(|| Error::from(E_FAIL))?.cast()?;
            let acc: IAccessor = rowset.cast()?;
            let part = (DBPART_VALUE.0 | DBPART_LENGTH.0 | DBPART_STATUS.0) as u32;
            let mut binds: Vec<DBBINDING> = (0..3)
                .map(|i| DBBINDING {
                    iOrdinal: i + 1,
                    obStatus: i * SLOT,
                    obLength: i * SLOT + 8,
                    obValue: i * SLOT + 16,
                    dwPart: part,
                    dwMemOwner: DBMEMOWNER_CLIENTOWNED.0 as u32,
                    eParamIO: DBPARAMIO_NOTPARAM.0 as u32,
                    cbMaxLen: CH * 2,
                    wType: DBTYPE_WSTR.0 as u16,
                    ..Default::default()
                })
                .collect();
            binds.push(DBBINDING {
                iOrdinal: 4,
                obStatus: 3 * SLOT,
                obLength: 3 * SLOT + 8,
                obValue: 3 * SLOT + 16,
                dwPart: part,
                dwMemOwner: DBMEMOWNER_CLIENTOWNED.0 as u32,
                eParamIO: DBPARAMIO_NOTPARAM.0 as u32,
                cbMaxLen: 4,
                wType: DBTYPE_I4.0 as u16,
                ..Default::default()
            });
            let row_size = 3 * SLOT + 24;
            let mut hacc = HACCESSOR::default();
            acc.CreateAccessor(DBACCESSOR_ROWDATA.0 as u32, binds.len(), binds.as_ptr(), row_size, &mut hacc, None)?;
            // u64 storage: the row buffer is 8-byte aligned.
            let mut buf = vec![0u64; row_size / 8 + 1];
            let base = buf.as_mut_ptr() as *mut u8;
            let text = |i: usize| -> String {
                let status = *(base.add(i * SLOT) as *const u32);
                if status != DBSTATUS_S_OK.0 as u32 && status != DBSTATUS_S_TRUNCATED.0 as u32 {
                    return String::new();
                }
                let len = (*(base.add(i * SLOT + 8) as *const usize) / 2).min(CH - 1);
                let p = base.add(i * SLOT + 16) as *const u16;
                String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
            };
            let mut out = Vec::new();
            loop {
                let mut got = 0usize;
                let mut rows: *mut usize = std::ptr::null_mut();
                let hr = (Interface::vtable(&rowset).GetNextRows)(rowset.as_raw(), 0, 0, 32, &mut got, &mut rows);
                if hr.is_err() || got == 0 {
                    if !rows.is_null() {
                        CoTaskMemFree(Some(rows as *const _));
                    }
                    break;
                }
                for k in 0..got {
                    std::ptr::write_bytes(base, 0, row_size);
                    if rowset.GetData(*rows.add(k), hacc, base as *mut _).is_ok() {
                        let rank_ok = *(base.add(3 * SLOT) as *const u32) == DBSTATUS_S_OK.0 as u32;
                        out.push(FileRow {
                            path: text(0),
                            name: text(1),
                            ty: text(2),
                            rank: if rank_ok { *(base.add(3 * SLOT + 16) as *const i32) } else { 0 },
                        });
                    }
                }
                let _ = rowset.ReleaseRows(got, rows, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut());
                CoTaskMemFree(Some(rows as *const _));
                if hr == DB_S_ENDOFROWSET {
                    break;
                }
            }
            let _ = acc.ReleaseAccessor(hacc, None);
            Ok(out)
        }
    }
}

/// `"word1*" AND "word2*"` for CONTAINS, already escaped for a SQL string literal.
fn contains_terms(q: &str) -> Option<String> {
    let terms: Vec<String> = q
        .split_whitespace()
        .map(|w| w.chars().filter(|c| !matches!(c, '"' | '*' | '\'' | '(' | ')')).collect::<String>())
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{w}*\""))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" AND "))
}

fn file_kind(path: &str, ty: &str) -> Kind {
    if ty.eq_ignore_ascii_case("directory") || ty.eq_ignore_ascii_case("file folder") {
        return Kind::Folder;
    }
    let ext = std::path::Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "heic" | "heif" | "svg" | "ico" | "tif" | "tiff" | "psd" | "raw" | "avif" => Kind::Image,
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" | "m4v" | "flv" => Kind::Movie,
        "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "wma" | "opus" | "flp" => Kind::Music,
        "exe" | "msi" | "zip" | "rar" | "7z" | "dll" | "iso" | "bin" | "dat" | "tmp" | "cab" | "sys" => Kind::Other,
        _ => Kind::Document,
    }
}

/// Parent folder for the subtitle, with the user folder shortened to "~".
fn parent_label(path: &str, home: &str) -> String {
    let parent = std::path::Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    if !home.is_empty() && parent.get(..home.len()).is_some_and(|h| h.eq_ignore_ascii_case(home)) {
        format!("~{}", &parent[home.len()..])
    } else {
        parent
    }
}

fn skip_path(lower: &str) -> bool {
    // Dot folders (~\.rustup, .cargo, .vscode, .git, ...) hold tool data, not documents.
    lower.contains("\\.")
        || lower.contains("\\appdata\\")
        || lower.contains("\\start menu\\")
        || lower.contains("$recycle.bin")
        || lower.contains("\\node_modules\\")
        || lower.ends_with(".lnk")
        || lower.ends_with(".url")
        || lower.rsplit('\\').next().is_some_and(|n| n.starts_with("~$"))
}


/// Files and folders from the index: file-name matches first, then content (words of 3+).
fn index_hits(index: &Index, q: &str, usage: &Usage) -> Result<Vec<Hit>> {
    let Some(terms) = contains_terms(q) else { return Ok(Vec::new()) };
    let cols = "System.ItemPathDisplay, System.FileName, System.ItemType, System.Search.Rank";
    let by_name = format!(
        "SELECT TOP 40 {cols} FROM SYSTEMINDEX WHERE SCOPE='file:' AND CONTAINS(System.FileName, '{terms}') ORDER BY System.Search.Rank DESC"
    );
    let mut rows: Vec<(FileRow, bool)> = index.run(&by_name)?.into_iter().map(|r| (r, true)).collect();
    // Content only for real words: short prefixes over every document are slow and noisy.
    if q.split_whitespace().all(|w| w.chars().count() >= 3) && q.chars().count() >= 3 {
        let by_content = format!("SELECT TOP 8 {cols} FROM SYSTEMINDEX WHERE SCOPE='file:' AND CONTAINS(*, '{terms}') ORDER BY System.Search.Rank DESC");
        if let Ok(more) = index.run(&by_content) {
            rows.extend(more.into_iter().map(|r| (r, false)));
        }
    }
    let home = profile();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (r, by_name) in rows {
        let lower = r.path.to_lowercase();
        if r.path.is_empty() || skip_path(&lower) || !seen.insert(lower) {
            continue;
        }
        let name = if r.name.is_empty() {
            std::path::Path::new(&r.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        } else {
            r.name.clone()
        };
        let lname = name.to_lowercase();
        let stem = std::path::Path::new(&lname).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let base = if by_name {
            // The index matched the name (word prefix); rank it like our own matcher would.
            match_score(&stem, q).max(match_score(&lname, q)).unwrap_or(500) - 150
        } else {
            120
        };
        let key = format!("file:{}", r.path.to_lowercase());
        let mut h = Hit::new(file_kind(&r.path, &r.ty), name, parent_label(&r.path, &home), Act::Open(r.path.clone()), Icon::Shell(r.path.clone()), key.clone());
        h.path = Some(r.path.clone());
        h.copy = r.path.clone();
        h.score = base + (r.rank / 100).clamp(0, 10) + usage.boost(&key);
        out.push(h);
    }
    Ok(out)
}

// ---------------------------------------------------------------- clipboard history

struct ClipItem {
    id: String,
    text: Option<String>,
    when: i64,
    item: windows::ApplicationModel::DataTransfer::ClipboardHistoryItem,
}

/// The Windows clipboard history (Win+V), newest first. Err = a line telling why it's empty.
fn clip_history() -> std::result::Result<Vec<ClipItem>, String> {
    use windows::ApplicationModel::DataTransfer::*;
    const OFF: &str = "Clipboard history is off: turn it on in Settings > System > Clipboard";
    if !Clipboard::IsHistoryEnabled().unwrap_or(false) {
        return Err(OFF.into());
    }
    let res = Clipboard::GetHistoryItemsAsync().and_then(|op| op.join()).map_err(|e| format!("Clipboard history is not available ({e})"))?;
    match res.Status() {
        Ok(ClipboardHistoryItemsResultStatus::Success) => {}
        Ok(ClipboardHistoryItemsResultStatus::ClipboardHistoryDisabled) => return Err(OFF.into()),
        Ok(_) => return Err("Clipboard history can only be read while Spotlight is in front".into()),
        Err(e) => return Err(format!("Clipboard history is not available ({e})")),
    }
    let mut out = Vec::new();
    let mut read = || -> Result<()> {
        let items = res.Items()?;
        let text_fmt = StandardDataFormats::Text()?;
        for i in 0..items.Size()?.min(50) {
            let it = items.GetAt(i)?;
            let content = it.Content()?;
            let text = if content.Contains(&text_fmt)? { content.GetTextAsync()?.join().ok().map(|h| h.to_string()) } else { None };
            // 100 ns ticks since 1601 -> Unix seconds.
            let when = it.Timestamp().map(|t| t.UniversalTime / 10_000_000 - 11_644_473_600).unwrap_or(0);
            out.push(ClipItem { id: it.Id()?.to_string(), text, when, item: it });
        }
        Ok(())
    };
    let _ = read();
    Ok(out)
}

fn ago(secs: i64) -> String {
    match secs.max(0) {
        0..=59 => "Copied just now".into(),
        60..=3599 => format!("Copied {} min ago", secs / 60),
        3600..=86_399 => format!("Copied {} h ago", secs / 3600),
        _ => format!("Copied {} days ago", secs / 86_400),
    }
}

fn clip_hits(q: &str, clip: &std::result::Result<Vec<ClipItem>, String>, out: &mut Vec<Hit>) {
    match clip {
        Err(why) => {
            let mut h = Hit::new(Kind::Clipboard, "Turn On Clipboard History", why.clone(), Act::Open("ms-settings:clipboard".into()), Icon::Glyph('\u{E77F}', GRAY), "clip:off");
            h.score = 1;
            out.push(h);
        }
        Ok(items) => {
            let now = now_unix();
            for (i, c) in items.iter().enumerate() {
                let (name, copy) = match &c.text {
                    Some(t) => {
                        let one: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
                        (one.chars().take(160).collect::<String>(), t.clone())
                    }
                    None => ("Image or other content".to_string(), String::new()),
                };
                if !q.is_empty() && !(name.to_lowercase().contains(q) || match_score(&name.to_lowercase(), q).is_some()) {
                    continue;
                }
                let lines = c.text.as_ref().map(|t| t.lines().count()).unwrap_or(0);
                let mut sub = ago(now - c.when);
                if lines > 1 {
                    sub = format!("{sub}  ·  {lines} lines");
                }
                sub.push_str("  ·  Return copies it again");
                let glyph = if c.text.is_some() { '\u{E8C8}' } else { '\u{E91B}' };
                let mut h = Hit::new(Kind::Clipboard, if name.is_empty() { " ".to_string() } else { name }, sub, Act::Clip(c.id.clone()), Icon::Glyph(glyph, GRAY), format!("clip:{}", c.id));
                h.copy = copy;
                h.score = 1000 - i as i32;
                out.push(h);
            }
        }
    }
}

// ---------------------------------------------------------------- ranking & sections

/// Everything found for one query, before it is put into sections.
#[derive(Default, Clone)]
struct Pieces {
    hits: Vec<Hit>,
    /// Calculator / conversion / URL / command: always the Top Hit.
    top: Option<Hit>,
    /// More developer answers, right under the Top Hit.
    extra: Vec<Hit>,
    /// A typed path: only its folder listing.
    path: Option<(String, Vec<Hit>)>,
}

fn assemble(q: &str, filter: Filter, mut p: Pieces) -> Vec<Section> {
    let mut sections = Vec::new();
    if let Some((title, hits)) = p.path.take() {
        let mut hits = hits;
        if let Some(t) = p.top.take() {
            hits.insert(0, t);
        }
        if !hits.is_empty() {
            sections.push(Section { title, hits });
        }
        return sections;
    }
    let filtered = filter != Filter::All;
    let mut hits: Vec<Hit> = p.hits.into_iter().filter(|h| h.kind.in_filter(filter)).collect();
    hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.name.len().cmp(&b.name.len())).then(a.name.cmp(&b.name)));
    let top = match p.top {
        Some(t) => Some(t),
        None if !filtered && !q.trim().is_empty() && !hits.is_empty() => Some(hits.remove(0)),
        None => None,
    };
    if let Some(t) = top {
        // A file with exactly this name goes before an address that was only guessed.
        let file = if t.kind == Kind::Web && guessed_url(q) { hits.iter().position(|h| h.path.is_some() && h.name.eq_ignore_ascii_case(q.trim())) } else { None };
        let mut top: Vec<Hit> = file.map(|i| hits.remove(i)).into_iter().collect();
        top.push(t);
        sections.push(Section { title: "Top Hit".into(), hits: top });
    }
    if !p.extra.is_empty() {
        sections.push(Section { title: Kind::Dev.group().into(), hits: p.extra });
    }
    let order = [
        Kind::App,
        Kind::Window,
        Kind::Setting,
        Kind::Command,
        Kind::Project,
        Kind::Document,
        Kind::Folder,
        Kind::Image,
        Kind::Movie,
        Kind::Music,
        Kind::Other,
        Kind::Clipboard,
    ];
    for k in order {
        // The Applications grid shows every app.
        let cap = if filter == Filter::Apps && k == Kind::App { 2000 } else { k.cap(filtered) };
        let v: Vec<Hit> = hits.iter().filter(|h| h.kind == k).take(cap).cloned().collect();
        if !v.is_empty() {
            sections.push(Section { title: k.group().into(), hits: v });
        }
    }
    sections
}

/// The fast sources for `q` (everything but the index). Returns the pieces and whether the
/// index should be asked as well. `stale` = a newer query is waiting (see `path_hits`).
fn fast(q: &str, filter: Filter, cat: &Catalog, wins: &[WinEntry], usage: &Usage, clip: Option<&std::result::Result<Vec<ClipItem>, String>>, stale: &dyn Fn() -> bool) -> (Pieces, bool) {
    let raw = q.trim();
    let ql = raw.to_lowercase();
    let mut p = Pieces::default();
    if filter == Filter::Clipboard {
        if let Some(c) = clip {
            clip_hits(&ql, c, &mut p.hits);
        }
        return (p, false);
    }
    // `> command`
    if let Some(cmd) = raw.strip_prefix('>') {
        let cmd = cmd.trim();
        if !cmd.is_empty() {
            p.top = Some(shell_hit(cmd));
        }
        return (p, false);
    }
    if let Some(ph) = path_hits(raw, stale) {
        p.path = Some(ph);
        return (p, false);
    }
    let all = ql.is_empty();
    if all && filter == Filter::All {
        return (p, false);
    }
    if filter == Filter::All || filter == Filter::Actions {
        let (top, extra) = quick_hits(raw);
        if top.is_some() {
            p.top = top;
            p.extra = extra;
            return (p, false);
        }
    }
    if let Some(u) = url_of(raw).filter(|_| filter == Filter::All) {
        p.top = Some(url_hit(&u));
    }
    if matches!(filter, Filter::All | Filter::Apps) {
        app_hits(&ql, cat, usage, all, &mut p.hits);
        window_hits(&ql, wins, all, &mut p.hits);
    }
    if matches!(filter, Filter::All | Filter::Actions) {
        // An empty Actions filter lists commands and projects, not 60 settings pages.
        if !all {
            setting_hits(&ql, usage, &mut p.hits);
        }
        command_hits(&ql, usage, all, &mut p.hits);
        project_hits(&ql, cat, usage, all, &mut p.hits);
    }
    let want_index = matches!(filter, Filter::All | Filter::Files) && ql.chars().count() >= 2 && (p.top.is_none() || guessed_url(raw));
    (p, want_index)
}

// ---------------------------------------------------------------- usage

/// How often each result was opened (`%APPDATA%\aroot\spotlight-usage.txt`, "count<TAB>key").
#[derive(Default)]
pub struct Usage(HashMap<String, u32>);

impl Usage {
    fn path() -> std::path::PathBuf {
        crate::config::dir().join("spotlight-usage.txt")
    }

    pub fn load() -> Usage {
        let mut m = HashMap::new();
        if let Ok(s) = std::fs::read_to_string(Self::path()) {
            for line in s.lines() {
                if let Some((n, k)) = line.split_once('\t') {
                    if let Ok(n) = n.trim().parse::<u32>() {
                        m.insert(k.to_string(), n);
                    }
                }
            }
        }
        Usage(m)
    }

    fn bump(&mut self, key: &str) {
        *self.0.entry(key.to_string()).or_insert(0) += 1;
        // Keep the 300 most used.
        if self.0.len() > 300 {
            let mut v: Vec<(String, u32)> = self.0.drain().collect();
            v.sort_by_key(|a| std::cmp::Reverse(a.1));
            v.truncate(300);
            self.0 = v.into_iter().collect();
        }
        let mut s = String::new();
        for (k, n) in &self.0 {
            s.push_str(&format!("{n}\t{k}\n"));
        }
        let _ = crate::config::write_atomic(&Self::path(), s.as_bytes());
    }

    /// A small push for things opened before (never enough to beat a better match).
    fn boost(&self, key: &str) -> i32 {
        self.0.get(key).map(|&n| (n.min(8) * 15) as i32).unwrap_or(0)
    }
}

// ---------------------------------------------------------------- synchronous search (render check)

/// Everything at once on the calling thread (COM initialized): `--spotlight-render`.
/// Returns the sections and a timing line.
#[cfg(aroot_dev)]
pub fn search_now(q: &str, filter: Filter, cat: &Catalog, wins: &[WinEntry]) -> (Vec<Section>, String) {
    let usage = Usage::load();
    let t0 = Instant::now();
    let clip = (filter == Filter::Clipboard).then(clip_history);
    let clip_line = match &clip {
        Some(Ok(v)) => format!("; clipboard history: {} items", v.len()),
        Some(Err(e)) => format!("; clipboard history: {e}"),
        None => String::new(),
    };
    let (mut p, want_index) = fast(q, filter, cat, wins, &usage, clip.as_ref(), &|| false);
    let fast_ms = t0.elapsed().as_secs_f32() * 1000.0;
    let mut idx_line = String::from("index: skipped");
    if want_index {
        let t1 = Instant::now();
        match Index::open() {
            Ok(ix) => {
                let open_ms = t1.elapsed().as_secs_f32() * 1000.0;
                let t2 = Instant::now();
                match index_hits(&ix, &q.trim().to_lowercase(), &usage) {
                    Ok(f) => {
                        idx_line = format!("index: open {open_ms:.1} ms, query {:.1} ms, {} files", t2.elapsed().as_secs_f32() * 1000.0, f.len());
                        p.hits.extend(f);
                    }
                    Err(e) => idx_line = format!("index: query failed {e}"),
                }
            }
            Err(e) => idx_line = format!("index: unavailable {e}"),
        }
    }
    let n = p.hits.len();
    (assemble(q, filter, p), format!("query {q:?} [{filter:?}]: fast {fast_ms:.2} ms ({n} hits); {idx_line}{clip_line}"))
}

// ---------------------------------------------------------------- worker

enum Msg {
    Query(u64, String, Filter),
    /// The open windows, when Spotlight opens.
    Windows(Vec<WinEntry>),
    /// Put this clipboard-history item back on the clipboard.
    ClipPick(String),
    Refresh,
    CatalogReady,
    Used(String),
    /// Spotlight closed: let go of the index connection and the clipboard snapshot.
    Idle,
}

/// The search worker. Results are announced by posting `msg` to the window given to `new`.
pub struct Engine {
    tx: Sender<Msg>,
    /// The worker while it has no thread (`Worker::rest`).
    rests: Rests,
    rx: Receiver<Results>,
    latest: Arc<AtomicU64>,
}

type Shared = Arc<Mutex<Arc<Catalog>>>;
type Rests = Arc<Mutex<Option<Worker>>>;

/// With Spotlight closed the worker's thread ends after this long without a message.
const IDLE_EXIT: Duration = Duration::from_secs(30);

fn spawn(worker: Worker) {
    if std::thread::Builder::new().name("aroot-spotlight".into()).spawn(move || worker.run()).is_err() {
        log("spotlight: no thread for the search");
    }
}

impl Engine {
    pub fn new(notify: HWND, msg: u32) -> Engine {
        let (tx, rx) = channel::<Msg>();
        let (otx, orx) = channel::<Results>();
        let latest = Arc::new(AtomicU64::new(0));
        let catalog: Shared = Arc::new(Mutex::new(Arc::new(Catalog::default())));
        let rests: Rests = Arc::default();
        let worker = Worker {
            rx,
            rests: Arc::clone(&rests),
            me: tx.clone(),
            out: otx,
            notify: notify.0 as isize,
            msg,
            latest: Arc::clone(&latest),
            catalog,
            refreshing: Arc::new(AtomicBool::new(false)),
            refreshed: None,
        };
        spawn(worker);
        Engine { tx, rests, rx: orx, latest }
    }

    /// To the worker, which gets a thread again if it had none. (Both under one lock: `Worker::rest`.)
    fn tell(&self, m: Msg) {
        let mut rests = self.rests.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.tx.send(m);
        if let Some(w) = rests.take() {
            spawn(w);
        }
    }

    /// Search for `q`; results come back with the same `gen` (older ones are dropped).
    pub fn query(&self, gen: u64, q: &str, filter: Filter) {
        self.latest.store(gen, Ordering::SeqCst);
        self.tell(Msg::Query(gen, q.to_string(), filter));
    }

    pub fn windows(&self, w: Vec<WinEntry>) {
        self.tell(Msg::Windows(w));
    }

    pub fn clip_pick(&self, id: &str) {
        self.tell(Msg::ClipPick(id.to_string()));
    }

    /// Spotlight opened: refresh the app list in the background.
    pub fn refresh(&self) {
        self.tell(Msg::Refresh);
    }

    pub fn used(&self, key: &str) {
        self.tell(Msg::Used(key.to_string()));
    }

    pub fn idle(&self) {
        self.tell(Msg::Idle);
    }

    /// The newest finished results, if any arrived.
    pub fn take(&self) -> Option<Results> {
        let mut last = None;
        while let Ok(r) = self.rx.try_recv() {
            last = Some(r);
        }
        last
    }
}

struct Worker {
    rx: Receiver<Msg>,
    rests: Rests,
    me: Sender<Msg>,
    out: Sender<Results>,
    notify: isize,
    msg: u32,
    latest: Arc<AtomicU64>,
    catalog: Shared,
    refreshing: Arc<AtomicBool>,
    refreshed: Option<Instant>,
}

impl Worker {
    fn run(mut self) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut usage = Usage::load();
        let mut index: Option<Index> = None;
        // After a failure, don't knock on the indexer again for a while.
        let mut index_down: Option<Instant> = None;
        let mut last: Option<(u64, String, Filter)> = None;
        let mut pending: Option<Msg> = None;
        let mut wins: Vec<WinEntry> = Vec::new();
        let mut clip: Option<std::result::Result<Vec<ClipItem>, String>> = None;
        loop {
            let m = match pending.take() {
                Some(m) => m,
                // Spotlight is closed and holds nothing: no thread for it either, after a while.
                None if last.is_none() && wins.is_empty() && !self.refreshing.load(Ordering::SeqCst) => match self.rx.recv_timeout(IDLE_EXIT) {
                    Ok(m) => m,
                    Err(RecvTimeoutError::Timeout) => match self.rest() {
                        None => return,
                        Some((w, m)) => {
                            self = w;
                            m
                        }
                    },
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match self.rx.recv() {
                    Ok(m) => m,
                    Err(_) => break,
                },
            };
            match m {
                Msg::Query(gen, q, filter) => {
                    last = Some((gen, q.clone(), filter));
                    let cat = self.catalog.lock().map(|c| Arc::clone(&c)).unwrap_or_default();
                    if filter == Filter::Clipboard && clip.is_none() {
                        clip = Some(clip_history());
                    }
                    let t0 = Instant::now();
                    let latest = Arc::clone(&self.latest);
                    let stale = move || latest.load(Ordering::SeqCst) != gen;
                    let (pieces, want_index) = fast(&q, filter, &cat, &wins, &usage, clip.as_ref(), &stale);
                    let fast_ms = t0.elapsed().as_secs_f32() * 1000.0;
                    self.send(Results { gen, sections: assemble(&q, filter, pieces.clone()), complete: !want_index });
                    if !want_index {
                        continue;
                    }
                    // Debounce: only the index waits for typing to pause.
                    let until = Instant::now() + Duration::from_millis(60);
                    let mut newer = false;
                    loop {
                        let left = until.saturating_duration_since(Instant::now());
                        match self.rx.recv_timeout(left) {
                            Ok(m @ Msg::Query(..)) => {
                                pending = Some(m);
                                newer = true;
                                break;
                            }
                            Ok(Msg::Used(k)) => usage.bump(&k),
                            Ok(Msg::Refresh) => self.start_refresh(),
                            Ok(Msg::Windows(w)) => wins = w,
                            Ok(Msg::ClipPick(id)) => pick(&clip, &id),
                            // The app list arrived while waiting: this query runs again with it
                            // (as the main loop does), not on to the index with the old list.
                            Ok(Msg::CatalogReady) => {
                                if self.latest.load(Ordering::SeqCst) == gen {
                                    pending = Some(Msg::Query(gen, q.clone(), filter));
                                    newer = true;
                                    break;
                                }
                            }
                            // Spotlight closed while typing: handled by the main loop (one place
                            // forgets the query, the windows and the index).
                            Ok(m @ Msg::Idle) => {
                                pending = Some(m);
                                newer = true;
                                break;
                            }
                            Err(RecvTimeoutError::Timeout) => break,
                            Err(RecvTimeoutError::Disconnected) => return,
                        }
                    }
                    if newer || self.latest.load(Ordering::SeqCst) != gen {
                        continue;
                    }
                    if index.is_none() && index_down.is_none_or(|t| t.elapsed() > Duration::from_secs(30)) {
                        let t = Instant::now();
                        match Index::open() {
                            Ok(ix) => {
                                index = Some(ix);
                                index_down = None;
                                if crate::util::debug() {
                                    log(&format!("spotlight: index connected in {:.1} ms", t.elapsed().as_secs_f32() * 1000.0));
                                }
                            }
                            Err(e) => {
                                if index_down.is_none() {
                                    log(&format!("spotlight: Windows Search index unavailable ({e}); files are left out"));
                                }
                                index_down = Some(Instant::now());
                            }
                        }
                    }
                    let mut all = pieces;
                    if let Some(ix) = &index {
                        let t = Instant::now();
                        match index_hits(ix, &q.trim().to_lowercase(), &usage) {
                            Ok(f) => {
                                if crate::util::debug() {
                                    log(&format!(
                                        "spotlight: {q:?} fast {fast_ms:.1} ms, index {:.1} ms ({} files)",
                                        t.elapsed().as_secs_f32() * 1000.0,
                                        f.len()
                                    ));
                                }
                                all.hits.extend(f);
                            }
                            Err(e) => {
                                log(&format!("spotlight: index query failed ({e})"));
                                index = None;
                            }
                        }
                    }
                    if self.latest.load(Ordering::SeqCst) != gen {
                        continue;
                    }
                    self.send(Results { gen, sections: assemble(&q, filter, all), complete: true });
                }
                Msg::Windows(w) => wins = w,
                Msg::ClipPick(id) => pick(&clip, &id),
                Msg::Refresh => self.start_refresh(),
                Msg::CatalogReady => {
                    // Show the new app list in the current results.
                    if let Some((g, q, f)) = last.clone() {
                        if g == self.latest.load(Ordering::SeqCst) {
                            pending = Some(Msg::Query(g, q, f));
                        }
                    }
                }
                Msg::Used(k) => usage.bump(&k),
                Msg::Idle => {
                    if index.take().is_some() {
                        // The index connection loaded OLE DB / Windows Search client DLLs: let COM
                        // unload what is no longer used.
                        unsafe { CoFreeUnusedLibrariesEx(0, None) };
                    }
                    clip = None;
                    last = None;
                    wins.clear();
                }
            }
        }
    }

    /// Leave the thread: the worker waits in `rests` for the next message. Some = one came in this very
    /// moment. (Under the lock `Engine::tell` sends with: a message is either seen here or finds the
    /// worker there.)
    fn rest(self) -> Option<(Worker, Msg)> {
        let rests = Arc::clone(&self.rests);
        let mut slot = rests.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(m) = self.rx.try_recv() {
            return Some((self, m));
        }
        *slot = Some(self);
        drop(slot);
        // What lives in the process's apartment stays usable (this thread held it).
        super::controls::keep_mta();
        unsafe { CoUninitialize() };
        None
    }

    fn send(&self, r: Results) {
        if self.out.send(r).is_ok() {
            unsafe {
                let _ = PostMessageW(Some(HWND(self.notify as *mut _)), self.msg, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn start_refresh(&mut self) {
        if self.refreshed.is_some_and(|t| t.elapsed() < Duration::from_secs(30)) || self.refreshing.swap(true, Ordering::SeqCst) {
            return;
        }
        self.refreshed = Some(Instant::now());
        let catalog = Arc::clone(&self.catalog);
        let flag = Arc::clone(&self.refreshing);
        let me = self.me.clone();
        let spawned = super::spawn_com("aroot-spotlight-apps", true, move || {
            let c = build_catalog();
            if crate::util::debug() {
                log(&format!("spotlight: {} apps, {} projects in {:.0} ms", c.apps.len(), c.projects.len(), c.ms));
            }
            if let Ok(mut g) = catalog.lock() {
                *g = Arc::new(c);
            }
            flag.store(false, Ordering::SeqCst);
            let _ = me.send(Msg::CatalogReady);
        });
        if spawned.is_err() {
            // No thread, so nobody clears the flag: without this the list was never built again.
            self.refreshing.store(false, Ordering::SeqCst);
            self.refreshed = None;
        }
    }
}

/// Put a clipboard-history item back on the clipboard (all its formats, not just text).
fn pick(clip: &Option<std::result::Result<Vec<ClipItem>, String>>, id: &str) {
    use windows::ApplicationModel::DataTransfer::{Clipboard, SetHistoryItemAsContentStatus};
    if let Some(Ok(items)) = clip {
        if let Some(c) = items.iter().find(|c| c.id == id) {
            let ok = matches!(Clipboard::SetHistoryItemAsContent(&c.item), Ok(SetHistoryItemAsContentStatus::Success));
            if !ok {
                // Text still goes back through the plain Win32 clipboard (any thread).
                match &c.text {
                    Some(t) => copy_text(t),
                    None => log("spotlight: could not restore a clipboard item"),
                }
            }
        }
    }
}

/// Plain text onto the clipboard (Win32; works from any thread).
pub fn copy_text(text: &str) {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2) {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                let _ = GlobalUnlock(h);
                const CF_UNICODETEXT: u32 = 13;
                if SetClipboardData(CF_UNICODETEXT, Some(HANDLE(h.0))).is_err() {
                    let _ = GlobalFree(Some(h));
                }
            }
        }
        let _ = CloseClipboard();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The worker leaves its thread, a message brings it back, and one that comes in that very moment is
    /// not lost.
    #[test]
    fn a_resting_worker_comes_back() {
        let (tx, rx) = channel::<Msg>();
        let (out, results) = channel::<Results>();
        let rests: Rests = Arc::default();
        let latest = Arc::new(AtomicU64::new(0));
        let w = Worker {
            rx,
            rests: Arc::clone(&rests),
            me: tx.clone(),
            out,
            notify: 0,
            msg: 0,
            latest: Arc::clone(&latest),
            catalog: Arc::default(),
            refreshing: Arc::default(),
            refreshed: None,
        };
        let e = Engine { tx, rests: Arc::clone(&rests), rx: results, latest };
        e.idle();
        let (w, m) = w.rest().expect("a message was there");
        assert!(matches!(m, Msg::Idle));
        // (On a thread with COM set up, as the worker's own.)
        std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            assert!(w.rest().is_none());
        })
        .join()
        .unwrap();
        assert!(rests.lock().unwrap().is_some());
        e.query(1, "lock", Filter::Actions);
        assert!(rests.lock().unwrap().is_none(), "it has a thread again");
        assert_eq!(e.rx.recv_timeout(Duration::from_secs(20)).map(|r| r.gen), Ok(1));
    }

    #[test]
    fn ranking() {
        assert_eq!(match_score("chrome", "chrome"), Some(1000));
        assert!(match_score("google chrome", "chr").unwrap() > match_score("rich text", "ch").unwrap_or(0));
        assert!(match_score("visual studio code", "code").is_some());
        assert_eq!(match_score("visual studio code", "vsc"), Some(620));
        assert!(match_score("notepad", "note").unwrap() > match_score("onenote", "note").unwrap());
        assert_eq!(match_score("paint", "xyz"), None);
        assert_eq!(match_score("wi-fi", "wi fi"), Some(980));
        assert_eq!(match_score("wi-fi", "wifi"), Some(980));
        assert_eq!(match_score("roblox player", "bl"), None);
    }

    #[test]
    fn a_timer_phrase_is_the_top_hit() {
        let h = quick_hits("timer 10 min").0.unwrap();
        assert!(matches!(h.act, Act::Timer(600_000)) && h.name == "Start a Timer for 10 minutes");
        // The word alone, or a duration without it, is no timer.
        for q in ["timer", "10 min", "timer app"] {
            assert!(!matches!(quick_hits(q).0.map(|h| h.act), Some(Act::Timer(_))), "{q}");
        }
    }

    #[test]
    fn a_file_named_like_an_address_comes_first() {
        let search = |q: &str, files: &[&str]| {
            let (mut p, index) = fast(q, Filter::All, &Catalog::default(), &[], &Usage::default(), None, &|| false);
            p.hits.retain(|h| h.path.is_some());
            p.hits.extend(files.iter().map(|f| file_hit(std::path::Path::new(f), false)));
            let top = assemble(q, Filter::All, p).into_iter().next().unwrap();
            (index, top.hits.into_iter().map(|h| h.name).collect::<Vec<_>>())
        };
        assert_eq!(search("deploy.sh", &["C:\\x\\deploy.sh.txt", "C:\\x\\Deploy.sh"]), (true, vec!["Deploy.sh".into(), "Open deploy.sh".into()]));
        assert_eq!(search("deploy.sh", &["C:\\x\\deploy.sh.txt"]), (true, vec!["Open deploy.sh".into()]));
        // An address typed out is one.
        assert_eq!(search("https://deploy.sh", &["C:\\x\\deploy.sh"]), (false, vec!["Open deploy.sh".into()]));
    }

    #[test]
    fn fuzzy() {
        // One typo, a swap, a missing letter: still found, but below every real match.
        let typo = match_score("bluetooth & devices", "blutooth").unwrap();
        assert!(typo < match_score("bluetooth & devices", "blue").unwrap());
        assert!(typo < match_score("roblox", "blox").unwrap());
        assert!(match_score("google chrome", "chorme").is_some());
        assert!(match_score("spotify", "spotfy").is_some());
        assert!(match_score("visual studio code", "vscd").is_some());
        // Typo tolerance needs 4+ letters, and doesn't match unrelated words.
        assert_eq!(match_score("paint", "pant"), Some(330));
        assert_eq!(match_score("calculator", "zzzz"), None);
        assert_eq!(match_score("notepad", "xte"), None);
    }

    #[test]
    fn paths_and_urls() {
        assert_eq!(url_of("github.com/microsoft"), Some("https://github.com/microsoft".into()));
        assert_eq!(url_of("https://x.y/z"), Some("https://x.y/z".into()));
        assert_eq!(url_of("notes.txt"), None);
        assert_eq!(url_of("hello world.com"), None);
        assert!(guessed_url("deploy.sh") && guessed_url("Logo.AI") && guessed_url("github.com/microsoft"));
        for q in ["https://deploy.sh", "www.deploy.sh", "notes.txt", "deploy"] {
            assert!(!guessed_url(q), "{q}");
        }
        assert!(expand_path("C:").is_some_and(|p| p == "C:\\"));
        assert!(expand_path("c:/windows").is_some_and(|p| p == "c:\\windows"));
        assert_eq!(expand_path("notepad"), None);
        std::env::set_var("AROOT_TEST_DIR", "D:\\x");
        assert_eq!(expand_path("%AROOT_TEST_DIR%\\y").as_deref(), Some("D:\\x\\y"));
    }
}
