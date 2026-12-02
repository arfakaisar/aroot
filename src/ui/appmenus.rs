//! The menus of the app in front (HIG: the menu bar belongs to the front app). Three sources,
//! in this order:
//!  1. **Mirror**: the app has a classic Win32 menu bar (`GetMenu`): its real titles and items
//!     (system/winmenu.rs); picking one posts the app's own `WM_COMMAND`.
//!  2. **Profile**: a known app without a Win32 menu bar (browsers, File Explorer, VS Code, ...):
//!     the menus the macOS version of that app has, with that app's real Windows shortcuts.
//!     Picking an item presses its shortcut in the app (the label and the keys sent come from the
//!     same string, so they can't drift apart), or opens a folder / URL directly.
//!  3. **Fallback**: an unknown app: only commands nearly every Windows app understands.
//!
//! Every set ends with aroot's own Window menu (the app's Window items are merged into it) and
//! Help, whose first row is a search field over all of the app's menu items (HIG A8).

use std::sync::Mutex;

use crate::system::winmenu::Entry;
use crate::ui::menu::MenuItem;

/// Press the item's keys in the front app (`data` = packed keys, see `pack`).
pub const CMD_APP_KEYS: u32 = 350;
/// Open a folder / URL with the shell (`data` = index from `target_id`).
pub const CMD_APP_OPEN: u32 = 351;
/// Post the mirrored menu command `data` to the front window.
pub const CMD_APP_MENU: u32 = 352;
/// Close the front window (WM_CLOSE, like Alt+F4).
pub const CMD_APP_CLOSE: u32 = 353;

/// Separator between the combos of a chord ("Ctrl+K Ctrl+O") in packed keys.
pub const KEY_SEP: u16 = 0xFF;

// ------------------------------------------------------------------ shortcuts

const VK_CTRL: u16 = 0x11;
const VK_SHIFT: u16 = 0x10;
const VK_ALT: u16 = 0x12;
const VK_WIN: u16 = 0x5B;

/// One key name (aroot's spelling or a common alias) → (virtual key, canonical name).
fn key_token(t: &str) -> Option<(u16, &'static str)> {
    const NAMED: &[(&str, u16, &str)] = &[
        ("ctrl", VK_CTRL, "Ctrl"),
        ("control", VK_CTRL, "Ctrl"),
        ("strg", VK_CTRL, "Ctrl"),
        ("shift", VK_SHIFT, "Shift"),
        ("alt", VK_ALT, "Alt"),
        ("win", VK_WIN, "Win"),
        ("esc", 0x1B, "Esc"),
        ("escape", 0x1B, "Esc"),
        ("tab", 0x09, "Tab"),
        ("enter", 0x0D, "Enter"),
        ("return", 0x0D, "Enter"),
        ("space", 0x20, "Space"),
        ("del", 0x2E, "Del"),
        ("delete", 0x2E, "Del"),
        ("ins", 0x2D, "Ins"),
        ("insert", 0x2D, "Ins"),
        ("backspace", 0x08, "Backspace"),
        ("bksp", 0x08, "Backspace"),
        ("home", 0x24, "Home"),
        ("end", 0x23, "End"),
        ("pgup", 0x21, "PgUp"),
        ("pageup", 0x21, "PgUp"),
        ("page up", 0x21, "PgUp"),
        ("pgdn", 0x22, "PgDn"),
        ("pagedown", 0x22, "PgDn"),
        ("page down", 0x22, "PgDn"),
        ("left", 0x25, "←"),
        ("←", 0x25, "←"),
        ("up", 0x26, "↑"),
        ("↑", 0x26, "↑"),
        ("right", 0x27, "→"),
        ("→", 0x27, "→"),
        ("down", 0x28, "↓"),
        ("↓", 0x28, "↓"),
        ("=", 0xBB, "="),
        ("-", 0xBD, "-"),
        (",", 0xBC, ","),
        (".", 0xBE, "."),
        ("/", 0xBF, "/"),
        ("`", 0xC0, "`"),
        (";", 0xBA, ";"),
        ("'", 0xDE, "'"),
        ("[", 0xDB, "["),
        ("]", 0xDD, "]"),
        ("\\", 0xDC, "\\"),
        // Media keys: system-wide, for items that show no shortcut (Spotify Playback).
        ("playpause", 0xB3, "Play/Pause"),
        ("nexttrack", 0xB0, "Next Track"),
        ("prevtrack", 0xB1, "Previous Track"),
    ];
    let l = t.trim().to_lowercase();
    if let Some((_, vk, name)) = NAMED.iter().find(|(n, _, _)| *n == l) {
        return Some((*vk, name));
    }
    const LETTERS: [&str; 36] = [
        "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z", "0", "1", "2", "3", "4", "5", "6", "7", "8", "9",
    ];
    let u = l.to_uppercase();
    if let Some(name) = LETTERS.iter().find(|n| **n == u) {
        return Some((name.as_bytes()[0] as u16, *name));
    }
    const FKEYS: [&str; 24] = [
        "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
    ];
    FKEYS.iter().position(|n| *n == u).map(|i| (0x70 + i as u16, FKEYS[i]))
}

fn modifier_rank(vk: u16) -> Option<u8> {
    match vk {
        VK_WIN => Some(0),
        VK_CTRL => Some(1),
        VK_ALT => Some(2),
        VK_SHIFT => Some(3),
        _ => None,
    }
}

/// "Ctrl+Shift+S" → [[Ctrl, Shift, S]]; a chord "Ctrl+K Ctrl+O" → two combos. Each combo has
/// modifiers followed by exactly one key. Returns (keys per combo, canonical text).
fn parse(s: &str) -> Option<(Vec<Vec<u16>>, String)> {
    let mut combos = Vec::new();
    let mut texts = Vec::new();
    for part in s.split(' ').filter(|p| !p.is_empty()) {
        // A trailing "+" key ("Ctrl++") is the plus key.
        let (body, plus) = match part.strip_suffix("++") {
            Some(b) => (b, true),
            None => (part, false),
        };
        let mut toks: Vec<(u16, &'static str)> = Vec::new();
        for t in body.split('+') {
            toks.push(key_token(t)?);
        }
        if plus {
            toks.push((0xBB, "+"));
        }
        let (key, mods) = toks.split_last()?;
        if modifier_rank(key.0).is_some() || mods.iter().any(|m| modifier_rank(m.0).is_none()) {
            return None;
        }
        let mut mods = mods.to_vec();
        mods.sort_by_key(|m| modifier_rank(m.0));
        mods.dedup();
        let mut vks: Vec<u16> = mods.iter().map(|m| m.0).collect();
        vks.push(key.0);
        let mut text: Vec<&str> = mods.iter().map(|m| m.1).collect();
        text.push(key.1);
        combos.push(vks);
        texts.push(text.join("+"));
    }
    (!combos.is_empty()).then(|| (combos, texts.join(" ")))
}

/// A shortcut as aroot shows it (HIG B1: Win, Ctrl, Alt, Shift, then the key). Text that
/// doesn't parse (an app's own wording, "Ctrl+Num +") is kept as it is.
pub fn normalize_shortcut(s: &str) -> String {
    parse(s).map(|(_, t)| t).unwrap_or_else(|| s.trim().to_string())
}

/// The virtual keys of a shortcut packed into a menu item's `data` (one byte per key,
/// `KEY_SEP` between the combos of a chord). None if it doesn't parse or fit.
pub fn pack(s: &str) -> Option<isize> {
    let (combos, _) = parse(s)?;
    let mut bytes: Vec<u16> = Vec::new();
    for (i, c) in combos.iter().enumerate() {
        if i > 0 {
            bytes.push(KEY_SEP);
        }
        bytes.extend(c);
    }
    if bytes.len() > 8 || bytes.iter().any(|&b| b == 0 || b > 0xFF) {
        return None;
    }
    Some(bytes.iter().enumerate().fold(0i64, |acc, (i, &b)| acc | ((b as i64) << (8 * i))) as isize)
}

/// Packed keys → the key sequence (`KEY_SEP` between combos), for `shell::send_combo`.
pub fn unpack(data: isize) -> Vec<u16> {
    let v = data as i64 as u64;
    (0..8).map(|i| ((v >> (8 * i)) & 0xFF) as u16).take_while(|&b| b != 0).collect()
}

// ------------------------------------------------------------------ shell targets

static TARGETS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A small number for a folder or URL (menu data), stable for the life of the process.
pub fn target_id(t: &str) -> isize {
    let mut v = TARGETS.lock().unwrap_or_else(|e| e.into_inner());
    match v.iter().position(|x| x == t) {
        Some(i) => i as isize,
        None => {
            v.push(t.to_string());
            (v.len() - 1) as isize
        }
    }
}

pub fn target(id: isize) -> Option<String> {
    TARGETS.lock().unwrap_or_else(|e| e.into_inner()).get(id.max(0) as usize).cloned()
}

// ------------------------------------------------------------------ the model

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// An app menu (File, Edit, View, Go, ...).
    Menu,
    /// aroot's Window menu; `items` are the app's own window items, merged into it.
    Window,
    /// Help; `items` come after the search field.
    Help,
}

#[derive(Clone)]
pub struct AppMenu {
    pub title: String,
    pub role: Role,
    pub items: Vec<MenuItem>,
}

/// What the front app can take right now.
#[derive(Clone, Debug, Default)]
pub struct Ctx {
    /// Keystrokes reach it: a real app window that isn't elevated.
    pub keys: bool,
    /// The desktop is in front (File Explorer with no window).
    pub desktop: bool,
}

/// The menus of the front app, in bar order (they always end with Window, Help).
#[derive(Clone)]
pub struct Set {
    pub menus: Vec<AppMenu>,
    /// "Settings…" for the bold app menu, when the app has a shortcut for it.
    pub settings: Option<MenuItem>,
}

impl Set {
    pub fn titles(&self) -> Vec<String> {
        self.menus.iter().map(|m| m.title.clone()).collect()
    }
}

/// Apps with a curated set of menus.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    Chromium(Browser),
    Firefox,
    Finder,
    VsCode,
    Terminal,
    Discord,
    Spotify,
    RobloxStudio,
    Obs,
    Blender,
    Steam,
    Obsidian,
    Notepad,
    Word,
    Excel,
    PowerPoint,
    GitHubDesktop,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Browser {
    Chrome,
    Edge,
    Brave,
    Opera,
    Chromium,
}

/// The profile for a front window, by its program file name (any case) and window class.
pub fn profile_for(exe: &str, class: &str) -> Option<Profile> {
    let exe = exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_lowercase();
    Some(match exe.as_str() {
        "chrome.exe" => Profile::Chromium(Browser::Chrome),
        "msedge.exe" => Profile::Chromium(Browser::Edge),
        "brave.exe" => Profile::Chromium(Browser::Brave),
        "opera.exe" | "opera_gx.exe" => Profile::Chromium(Browser::Opera),
        "chromium.exe" | "thorium.exe" => Profile::Chromium(Browser::Chromium),
        "firefox.exe" | "librewolf.exe" | "waterfox.exe" | "floorp.exe" | "zen.exe" => Profile::Firefox,
        "explorer.exe" if matches!(class, "CabinetWClass" | "ExploreWClass" | "Progman" | "WorkerW") => Profile::Finder,
        "code.exe" | "code - insiders.exe" | "cursor.exe" | "windsurf.exe" | "vscodium.exe" | "codium.exe" => Profile::VsCode,
        "windowsterminal.exe" => Profile::Terminal,
        "discord.exe" | "discordptb.exe" | "discordcanary.exe" => Profile::Discord,
        "spotify.exe" => Profile::Spotify,
        "robloxstudiobeta.exe" | "robloxstudio.exe" => Profile::RobloxStudio,
        "obs64.exe" | "obs32.exe" | "obs.exe" => Profile::Obs,
        "blender.exe" => Profile::Blender,
        "steam.exe" | "steamwebhelper.exe" => Profile::Steam,
        "obsidian.exe" => Profile::Obsidian,
        "notepad.exe" => Profile::Notepad,
        "winword.exe" => Profile::Word,
        "excel.exe" => Profile::Excel,
        "powerpnt.exe" => Profile::PowerPoint,
        "githubdesktop.exe" => Profile::GitHubDesktop,
        _ => return None,
    })
}

// ------------------------------------------------------------------ item builders

/// An item that presses `keys` in the front app, with `keys` as its shortcut label.
pub fn key_item(label: &str, keys: &str) -> MenuItem {
    debug_assert!(pack(keys).is_some(), "bad shortcut {keys}");
    MenuItem::new(label, CMD_APP_KEYS).key(&normalize_shortcut(keys)).data(pack(keys).unwrap_or(0))
}

/// Presses `keys` but shows no shortcut (media keys).
fn quiet_key(label: &str, keys: &str) -> MenuItem {
    MenuItem::new(label, CMD_APP_KEYS).data(pack(keys).unwrap_or(0))
}

/// Opens a folder or URL with the shell.
pub fn open_item(label: &str, target: &str) -> MenuItem {
    MenuItem::new(label, CMD_APP_OPEN).data(target_id(target))
}

fn sep() -> MenuItem {
    MenuItem::sep()
}

fn menu(title: &str, items: Vec<MenuItem>) -> AppMenu {
    AppMenu { title: title.into(), role: Role::Menu, items }
}

fn window(items: Vec<MenuItem>) -> AppMenu {
    AppMenu { title: "Window".into(), role: Role::Window, items }
}

fn help(items: Vec<MenuItem>) -> AppMenu {
    AppMenu { title: "Help".into(), role: Role::Help, items }
}

/// Keystroke items are usable only when keys reach the front app.
struct B<'a> {
    c: &'a Ctx,
}

impl B<'_> {
    fn k(&self, label: &str, keys: &str) -> MenuItem {
        key_item(label, keys).enabled(self.c.keys)
    }
    /// Works on the desktop too (File Explorer with no window).
    fn kd(&self, label: &str, keys: &str) -> MenuItem {
        key_item(label, keys).enabled(self.c.keys || self.c.desktop)
    }
    fn close_window(&self) -> MenuItem {
        MenuItem::new("Close Window", CMD_APP_CLOSE).key("Alt+F4").enabled(self.c.keys)
    }
    /// Undo, Redo | Cut, Copy, Paste, Paste from History…, Select All.
    fn edit_basic(&self, redo: &str) -> Vec<MenuItem> {
        vec![
            self.k("Undo", "Ctrl+Z"),
            self.k("Redo", redo),
            sep(),
            self.k("Cut", "Ctrl+X"),
            self.k("Copy", "Ctrl+C"),
            self.k("Paste", "Ctrl+V"),
            self.k("Paste from History…", "Win+V"),
            self.k("Select All", "Ctrl+A"),
        ]
    }
    /// The two system items at the bottom of every Edit menu (HIG rule 12).
    fn edit_tail(&self) -> Vec<MenuItem> {
        vec![sep(), self.k("Start Dictation", "Win+H"), self.k("Emoji & Symbols", "Win+.")]
    }
    fn zoom(&self) -> Vec<MenuItem> {
        vec![self.k("Actual Size", "Ctrl+0"), self.k("Zoom In", "Ctrl+="), self.k("Zoom Out", "Ctrl+-")]
    }
    fn tabs(&self) -> Vec<MenuItem> {
        vec![self.k("Show Next Tab", "Ctrl+Tab"), self.k("Show Previous Tab", "Ctrl+Shift+Tab")]
    }
}

fn cat(parts: Vec<Vec<MenuItem>>) -> Vec<MenuItem> {
    parts.into_iter().flatten().collect()
}

// ------------------------------------------------------------------ profiles

/// The curated menus of a known app.
pub fn profile_set(p: Profile, c: &Ctx) -> Set {
    let b = B { c };
    let mut settings = None;
    let menus = match p {
        Profile::Chromium(br) => chromium(&b, br, &mut settings),
        Profile::Firefox => firefox(&b),
        Profile::Finder => finder(&b),
        Profile::VsCode => {
            settings = Some(b.k("Settings…", "Ctrl+,"));
            vscode(&b)
        }
        Profile::Terminal => {
            settings = Some(b.k("Settings…", "Ctrl+,"));
            terminal(&b)
        }
        Profile::Discord => discord(&b),
        Profile::Spotify => spotify(&b),
        Profile::RobloxStudio => {
            settings = Some(b.k("Studio Settings…", "Alt+S"));
            roblox_studio(&b)
        }
        Profile::Obs => obs(&b),
        Profile::Blender => blender(&b),
        Profile::Steam => steam(&b),
        Profile::Obsidian => {
            settings = Some(b.k("Settings…", "Ctrl+,"));
            obsidian(&b)
        }
        Profile::Notepad => notepad(&b),
        Profile::Word | Profile::Excel | Profile::PowerPoint => office(&b, p),
        Profile::GitHubDesktop => {
            settings = Some(b.k("Options…", "Ctrl+,"));
            github_desktop(&b)
        }
    };
    Set { menus: finish(menus), settings }
}

fn chromium(b: &B, br: Browser, settings: &mut Option<MenuItem>) -> Vec<AppMenu> {
    let private = match br {
        Browser::Edge => "New InPrivate Window",
        Browser::Chrome | Browser::Chromium => "New Incognito Window",
        Browser::Brave | Browser::Opera => "New Private Window",
    };
    let opera = br == Browser::Opera;
    if opera {
        *settings = Some(b.k("Settings…", "Alt+P"));
    }
    let file = vec![
        b.k("New Tab", "Ctrl+T"),
        b.k("New Window", "Ctrl+N"),
        b.k(private, "Ctrl+Shift+N"),
        b.k("Reopen Closed Tab", "Ctrl+Shift+T"),
        b.k("Open File…", "Ctrl+O"),
        b.k("Open Location…", "Ctrl+L"),
        sep(),
        b.k("Close Tab", "Ctrl+W"),
        b.close_window(),
        b.k("Save Page As…", "Ctrl+S"),
        sep(),
        b.k("Print…", "Ctrl+P"),
    ];
    let edit = cat(vec![
        b.edit_basic("Ctrl+Y"),
        vec![b.k("Paste and Match Style", "Ctrl+Shift+V")],
        vec![sep(), b.k("Find…", "Ctrl+F"), b.k("Find Next", "Ctrl+G"), b.k("Find Previous", "Ctrl+Shift+G")],
        b.edit_tail(),
    ]);
    let mut view = Vec::new();
    match br {
        Browser::Edge => view.push(b.k("Always Show Favorites Bar", "Ctrl+Shift+B")),
        Browser::Opera => {}
        _ => view.push(b.k("Always Show Bookmarks Bar", "Ctrl+Shift+B")),
    }
    if !view.is_empty() {
        view.push(sep());
    }
    view.extend([b.k("Reload This Page", "Ctrl+R"), b.k("Force Reload This Page", "Ctrl+Shift+R"), sep(), b.k("Enter Full Screen", "F11"), sep()]);
    view.extend(b.zoom());
    view.push(sep());
    let dev = if opera {
        vec![b.k("View Source", "Ctrl+U"), b.k("Developer Tools", "Ctrl+Shift+I")]
    } else {
        vec![b.k("View Source", "Ctrl+U"), b.k("Developer Tools", "Ctrl+Shift+I"), b.k("JavaScript Console", "Ctrl+Shift+J"), b.k("Inspect Elements", "Ctrl+Shift+C")]
    };
    view.push(MenuItem::submenu("Developer", dev));
    let mut history = Vec::new();
    if !opera {
        history.push(b.k("Home", "Alt+Home"));
    }
    history.extend([
        b.k("Back", "Alt+←"),
        b.k("Forward", "Alt+→"),
        sep(),
        b.k("Show Full History", "Ctrl+H"),
        sep(),
        b.k("Clear Browsing Data…", "Ctrl+Shift+Del"),
    ]);
    let (bm_title, bookmarks) = match br {
        Browser::Edge => (
            "Favorites",
            vec![
                b.k("Show All Favorites", "Ctrl+Shift+O"),
                sep(),
                b.k("Add This Page to Favorites…", "Ctrl+D"),
                b.k("Add Open Pages to Favorites…", "Ctrl+Shift+D"),
                sep(),
                b.k("Collections", "Ctrl+Shift+Y"),
            ],
        ),
        Browser::Opera => ("Bookmarks", vec![b.k("Show All Bookmarks", "Ctrl+Shift+B"), sep(), b.k("Bookmark This Tab…", "Ctrl+D")]),
        _ => (
            "Bookmarks",
            vec![b.k("Bookmark Manager", "Ctrl+Shift+O"), sep(), b.k("Bookmark This Tab…", "Ctrl+D"), b.k("Bookmark All Tabs…", "Ctrl+Shift+D")],
        ),
    };
    let mut win = cat(vec![b.tabs(), vec![sep(), b.k("Downloads", "Ctrl+J")]]);
    if opera {
        win.push(b.k("Extensions", "Ctrl+Shift+E"));
    } else {
        win.push(b.k("Task Manager", "Shift+Esc"));
    }
    let help_items = match br {
        Browser::Chrome => vec![open_item("Chrome Help", "https://support.google.com/chrome")],
        Browser::Edge => vec![open_item("Microsoft Edge Help", "https://support.microsoft.com/microsoft-edge")],
        Browser::Brave => vec![open_item("Brave Help", "https://support.brave.com")],
        Browser::Opera => vec![open_item("Opera Help", "https://help.opera.com")],
        Browser::Chromium => Vec::new(),
    };
    vec![menu("File", file), menu("Edit", edit), menu("View", view), menu("History", history), menu(bm_title, bookmarks), window(win), help(help_items)]
}

fn firefox(b: &B) -> Vec<AppMenu> {
    let file = vec![
        b.k("New Tab", "Ctrl+T"),
        b.k("New Window", "Ctrl+N"),
        b.k("New Private Window", "Ctrl+Shift+P"),
        b.k("Open File…", "Ctrl+O"),
        b.k("Open Location…", "Ctrl+L"),
        sep(),
        b.k("Close Tab", "Ctrl+W"),
        b.close_window(),
        b.k("Save Page As…", "Ctrl+S"),
        sep(),
        b.k("Print…", "Ctrl+P"),
    ];
    let edit = cat(vec![
        b.edit_basic("Ctrl+Y"),
        vec![b.k("Paste Without Formatting", "Ctrl+Shift+V")],
        vec![sep(), b.k("Find in Page…", "Ctrl+F"), b.k("Find Again", "Ctrl+G"), b.k("Find Previous", "Ctrl+Shift+G")],
        b.edit_tail(),
    ]);
    let view = cat(vec![
        vec![MenuItem::submenu("Sidebar", vec![b.k("Bookmarks", "Ctrl+B"), b.k("History", "Ctrl+H")]), sep()],
        vec![b.k("Reload", "Ctrl+R"), b.k("Force Reload", "Ctrl+Shift+R"), sep()],
        b.zoom(),
        vec![sep(), b.k("Reader View", "F9"), b.k("Enter Full Screen", "F11")],
    ]);
    let history = vec![
        b.k("Show All History", "Ctrl+Shift+H"),
        sep(),
        b.k("Back", "Alt+←"),
        b.k("Forward", "Alt+→"),
        b.k("Home", "Alt+Home"),
        sep(),
        b.k("Reopen Closed Tab", "Ctrl+Shift+T"),
        b.k("Reopen Closed Window", "Ctrl+Shift+N"),
        sep(),
        b.k("Clear Recent History…", "Ctrl+Shift+Del"),
    ];
    let bookmarks = vec![
        b.k("Bookmark Current Tab…", "Ctrl+D"),
        b.k("Bookmark All Tabs…", "Ctrl+Shift+D"),
        sep(),
        b.k("Manage Bookmarks", "Ctrl+Shift+O"),
        b.k("Bookmarks Toolbar", "Ctrl+Shift+B"),
    ];
    let tools = vec![
        b.k("Downloads", "Ctrl+J"),
        b.k("Add-ons and Themes", "Ctrl+Shift+A"),
        sep(),
        MenuItem::submenu(
            "Browser Tools",
            vec![
                b.k("Web Developer Tools", "Ctrl+Shift+I"),
                b.k("Browser Console", "Ctrl+Shift+J"),
                b.k("Responsive Design Mode", "Ctrl+Shift+M"),
                b.k("Page Source", "Ctrl+U"),
            ],
        ),
        b.k("Page Info", "Ctrl+I"),
    ];
    vec![
        menu("File", file),
        menu("Edit", edit),
        menu("View", view),
        menu("History", history),
        menu("Bookmarks", bookmarks),
        menu("Tools", tools),
        window(b.tabs()),
        help(vec![open_item("Firefox Help", "https://support.mozilla.org/products/firefox")]),
    ]
}

/// File Explorer as macOS Finder, including the desktop (Finder with no window in front).
fn finder(b: &B) -> Vec<AppMenu> {
    let desk = b.c.desktop;
    let new_window = if desk { open_item("New Window", "explorer.exe") } else { b.k("New Window", "Ctrl+N") };
    let mut file = vec![new_window];
    if !desk {
        file.push(b.k("New Tab", "Ctrl+T"));
    }
    file.extend([b.kd("New Folder", "Ctrl+Shift+N"), b.kd("Open", "Enter"), sep()]);
    if !desk {
        file.extend([b.k("Close Tab", "Ctrl+W"), b.close_window(), sep()]);
    }
    file.extend([b.kd("Get Info", "Alt+Enter"), b.kd("Rename", "F2")]);
    if !desk {
        file.push(b.k("Copy as Path", "Ctrl+Shift+C"));
    }
    file.extend([sep(), b.kd("Move to Trash", "Del"), b.kd("Delete Immediately…", "Shift+Del")]);
    let mut edit = vec![
        b.kd("Undo", "Ctrl+Z"),
        b.kd("Redo", "Ctrl+Y"),
        sep(),
        b.kd("Cut", "Ctrl+X"),
        b.kd("Copy", "Ctrl+C"),
        b.kd("Paste", "Ctrl+V"),
        b.kd("Select All", "Ctrl+A"),
    ];
    if !desk {
        edit.extend([sep(), b.k("Find…", "Ctrl+F")]);
    }
    let mut view = Vec::new();
    if !desk {
        view.extend([
            b.k("as Large Icons", "Ctrl+Shift+2"),
            b.k("as Medium Icons", "Ctrl+Shift+3"),
            b.k("as List", "Ctrl+Shift+5"),
            b.k("as Details", "Ctrl+Shift+6"),
            b.k("as Tiles", "Ctrl+Shift+7"),
            b.k("as Content", "Ctrl+Shift+8"),
            sep(),
            b.k("Preview Pane", "Alt+P"),
            b.k("Details Pane", "Alt+Shift+P"),
            sep(),
        ]);
    }
    view.push(b.kd("Refresh", "F5"));
    if !desk {
        view.push(b.k("Enter Full Screen", "F11"));
    }
    let mut go = Vec::new();
    if !desk {
        go.extend([b.k("Back", "Alt+←"), b.k("Forward", "Alt+→"), b.k("Enclosing Folder", "Alt+↑"), sep()]);
    }
    go.extend([
        open_item("Recents", "shell:Recent"),
        open_item("Documents", "shell:Personal"),
        open_item("Desktop", "shell:Desktop"),
        open_item("Downloads", "shell:Downloads"),
        open_item("Home", "shell:Profile"),
        open_item("Pictures", "shell:My Pictures"),
        sep(),
        open_item("This PC", "shell:MyComputerFolder"),
        open_item("Network", "shell:NetworkPlacesFolder"),
        open_item("Applications", "shell:AppsFolder"),
        open_item("Trash", "shell:RecycleBinFolder"),
        sep(),
    ]);
    // The address bar in a window; on the desktop, Run takes a folder path just as well.
    go.push(if desk { key_item("Go to Folder…", "Win+R") } else { b.k("Go to Folder…", "Ctrl+L") });
    let win = if desk { Vec::new() } else { b.tabs() };
    vec![
        menu("File", file),
        menu("Edit", edit),
        menu("View", view),
        menu("Go", go),
        window(win),
        help(vec![b.kd("File Explorer Help", "F1")]),
    ]
}

fn vscode(b: &B) -> Vec<AppMenu> {
    let file = vec![
        b.k("New Text File", "Ctrl+N"),
        b.k("New Window", "Ctrl+Shift+N"),
        sep(),
        b.k("Open File…", "Ctrl+O"),
        b.k("Open Folder…", "Ctrl+K Ctrl+O"),
        b.k("Open Recent…", "Ctrl+R"),
        sep(),
        b.k("Save", "Ctrl+S"),
        b.k("Save As…", "Ctrl+Shift+S"),
        b.k("Save All", "Ctrl+K S"),
        sep(),
        b.k("Keyboard Shortcuts", "Ctrl+K Ctrl+S"),
        sep(),
        b.k("Close Editor", "Ctrl+F4"),
        b.k("Close Folder", "Ctrl+K F"),
        b.close_window(),
    ];
    let edit = cat(vec![
        vec![b.k("Undo", "Ctrl+Z"), b.k("Redo", "Ctrl+Y"), sep(), b.k("Cut", "Ctrl+X"), b.k("Copy", "Ctrl+C"), b.k("Paste", "Ctrl+V"), b.k("Paste from History…", "Win+V")],
        vec![
            sep(),
            b.k("Find…", "Ctrl+F"),
            b.k("Replace…", "Ctrl+H"),
            sep(),
            b.k("Find in Files…", "Ctrl+Shift+F"),
            b.k("Replace in Files…", "Ctrl+Shift+H"),
            sep(),
            b.k("Toggle Line Comment", "Ctrl+/"),
            b.k("Toggle Block Comment", "Alt+Shift+A"),
        ],
        b.edit_tail(),
    ]);
    let selection = vec![
        b.k("Select All", "Ctrl+A"),
        b.k("Expand Selection", "Alt+Shift+→"),
        b.k("Shrink Selection", "Alt+Shift+←"),
        sep(),
        b.k("Copy Line Up", "Alt+Shift+↑"),
        b.k("Copy Line Down", "Alt+Shift+↓"),
        b.k("Move Line Up", "Alt+↑"),
        b.k("Move Line Down", "Alt+↓"),
        sep(),
        b.k("Add Cursor Above", "Ctrl+Alt+↑"),
        b.k("Add Cursor Below", "Ctrl+Alt+↓"),
        b.k("Add Next Occurrence", "Ctrl+D"),
        b.k("Select All Occurrences", "Ctrl+Shift+L"),
    ];
    let view = cat(vec![
        vec![
            b.k("Command Palette…", "Ctrl+Shift+P"),
            sep(),
            b.k("Explorer", "Ctrl+Shift+E"),
            b.k("Search", "Ctrl+Shift+F"),
            b.k("Source Control", "Ctrl+Shift+G"),
            b.k("Run and Debug", "Ctrl+Shift+D"),
            b.k("Extensions", "Ctrl+Shift+X"),
            sep(),
            b.k("Problems", "Ctrl+Shift+M"),
            b.k("Output", "Ctrl+Shift+U"),
            b.k("Debug Console", "Ctrl+Shift+Y"),
            b.k("Terminal", "Ctrl+`"),
            sep(),
            b.k("Primary Side Bar", "Ctrl+B"),
            b.k("Panel", "Ctrl+J"),
            b.k("Word Wrap", "Alt+Z"),
            b.k("Zen Mode", "Ctrl+K Z"),
            b.k("Enter Full Screen", "F11"),
            sep(),
        ],
        vec![b.k("Zoom In", "Ctrl+="), b.k("Zoom Out", "Ctrl+-")],
    ]);
    let go = vec![
        b.k("Back", "Alt+←"),
        b.k("Forward", "Alt+→"),
        sep(),
        b.k("Go to File…", "Ctrl+P"),
        b.k("Go to Symbol in Workspace…", "Ctrl+T"),
        b.k("Go to Symbol in Editor…", "Ctrl+Shift+O"),
        b.k("Go to Line/Column…", "Ctrl+G"),
        b.k("Go to Bracket", "Ctrl+Shift+\\"),
        sep(),
        b.k("Go to Definition", "F12"),
        b.k("Go to References", "Shift+F12"),
        sep(),
        b.k("Next Problem", "F8"),
        b.k("Previous Problem", "Shift+F8"),
    ];
    let run = vec![
        b.k("Start Debugging", "F5"),
        b.k("Run Without Debugging", "Ctrl+F5"),
        b.k("Stop Debugging", "Shift+F5"),
        b.k("Restart Debugging", "Ctrl+Shift+F5"),
        sep(),
        b.k("Step Over", "F10"),
        b.k("Step Into", "F11"),
        b.k("Step Out", "Shift+F11"),
        sep(),
        b.k("Toggle Breakpoint", "F9"),
    ];
    let terminal = vec![b.k("New Terminal", "Ctrl+Shift+`"), b.k("Split Terminal", "Ctrl+Shift+5"), sep(), b.k("Run Build Task…", "Ctrl+Shift+B")];
    vec![
        menu("File", file),
        menu("Edit", edit),
        menu("Selection", selection),
        menu("View", view),
        menu("Go", go),
        menu("Run", run),
        menu("Terminal", terminal),
        window(vec![b.k("Show Next Editor", "Ctrl+PgDn"), b.k("Show Previous Editor", "Ctrl+PgUp")]),
        help(vec![
            b.k("Keyboard Shortcuts Reference", "Ctrl+K Ctrl+R"),
            sep(),
            open_item("Documentation", "https://code.visualstudio.com/docs"),
        ]),
    ]
}

/// Windows Terminal as macOS Terminal (Shell, Edit, View, Window, Help).
fn terminal(b: &B) -> Vec<AppMenu> {
    let shell = vec![
        b.k("New Tab", "Ctrl+Shift+T"),
        b.k("New Window", "Ctrl+Shift+N"),
        b.k("Duplicate Tab", "Ctrl+Shift+D"),
        MenuItem::submenu("Split Pane", vec![b.k("Duplicate", "Alt+Shift+D"), b.k("Right", "Alt+Shift+="), b.k("Down", "Alt+Shift+-")]),
        sep(),
        b.k("Close Pane", "Ctrl+Shift+W"),
        b.close_window(),
    ];
    let edit = vec![
        b.k("Copy", "Ctrl+Shift+C"),
        b.k("Paste", "Ctrl+Shift+V"),
        b.k("Paste from History…", "Win+V"),
        b.k("Select All", "Ctrl+Shift+A"),
        sep(),
        b.k("Find…", "Ctrl+Shift+F"),
        b.k("Command Palette…", "Ctrl+Shift+P"),
        sep(),
        b.k("Emoji & Symbols", "Win+."),
    ];
    let view = cat(vec![
        b.zoom(),
        vec![sep(), b.k("Scroll to Top", "Ctrl+Shift+Home"), b.k("Scroll to Bottom", "Ctrl+Shift+End"), sep(), b.k("Enter Full Screen", "F11")],
    ]);
    vec![
        menu("Shell", shell),
        menu("Edit", edit),
        menu("View", view),
        window(b.tabs()),
        help(vec![open_item("Terminal Help", "https://learn.microsoft.com/windows/terminal/")]),
    ]
}

fn discord(b: &B) -> Vec<AppMenu> {
    let edit = cat(vec![
        b.edit_basic("Ctrl+Y"),
        vec![sep(), b.k("Upload a File…", "Ctrl+Shift+U"), b.k("Emoji Picker", "Ctrl+E")],
        b.edit_tail(),
    ]);
    let view = cat(vec![
        vec![b.k("Reload", "Ctrl+R"), sep()],
        b.zoom(),
        vec![sep(), b.k("Member List", "Ctrl+U"), b.k("Pinned Messages", "Ctrl+P"), b.k("Inbox", "Ctrl+I")],
    ]);
    let go = vec![
        b.k("Find or Start a Conversation…", "Ctrl+K"),
        sep(),
        b.k("Previous Channel", "Alt+↑"),
        b.k("Next Channel", "Alt+↓"),
        b.k("Previous Unread Channel", "Alt+Shift+↑"),
        b.k("Next Unread Channel", "Alt+Shift+↓"),
        sep(),
        b.k("Previous Server", "Ctrl+Alt+↑"),
        b.k("Next Server", "Ctrl+Alt+↓"),
        sep(),
        b.k("Mark Channel as Read", "Esc"),
        b.k("Mark Server as Read", "Shift+Esc"),
    ];
    let voice = vec![b.k("Toggle Mute", "Ctrl+Shift+M"), b.k("Toggle Deafen", "Ctrl+Shift+D")];
    vec![
        menu("Edit", edit),
        menu("View", view),
        menu("Go", go),
        menu("Voice", voice),
        window(Vec::new()),
        help(vec![b.k("Keyboard Shortcuts", "Ctrl+/"), sep(), open_item("Discord Help", "https://support.discord.com")]),
    ]
}

fn spotify(b: &B) -> Vec<AppMenu> {
    vec![
        menu("File", vec![b.k("New Playlist", "Ctrl+N")]),
        menu("Edit", cat(vec![b.edit_basic("Ctrl+Y"), b.edit_tail()])),
        menu("View", cat(vec![vec![b.k("Back", "Alt+←"), b.k("Forward", "Alt+→"), sep()], b.zoom()])),
        // Media keys: they reach Spotify wherever the focus is (and need no shortcut label).
        menu("Playback", vec![quiet_key("Play/Pause", "PlayPause"), quiet_key("Next", "NextTrack"), quiet_key("Previous", "PrevTrack")]),
        window(Vec::new()),
        help(vec![open_item("Spotify Help", "https://support.spotify.com")]),
    ]
}

fn roblox_studio(b: &B) -> Vec<AppMenu> {
    let file = vec![
        b.k("Save", "Ctrl+S"),
        b.k("Save to Roblox with Notes…", "Ctrl+Alt+S"),
        b.k("Publish to Roblox…", "Alt+P"),
        sep(),
        b.close_window(),
    ];
    let edit = vec![
        b.k("Undo", "Ctrl+Z"),
        b.k("Redo", "Ctrl+Y"),
        sep(),
        b.k("Cut", "Ctrl+X"),
        b.k("Copy", "Ctrl+C"),
        b.k("Paste", "Ctrl+V"),
        b.k("Paste Into", "Ctrl+Shift+V"),
        b.k("Duplicate", "Ctrl+D"),
        b.k("Delete", "Del"),
        b.k("Select All", "Ctrl+A"),
        sep(),
        b.k("Insert Object…", "Ctrl+I"),
        sep(),
        b.k("Find All in Scripts…", "Ctrl+Shift+F"),
        b.k("Quick Open Script…", "Ctrl+P"),
    ];
    let model = vec![
        b.k("Move", "2"),
        b.k("Scale", "3"),
        b.k("Rotate", "4"),
        b.k("Local/World Space", "Ctrl+L"),
        sep(),
        b.k("Group as Model", "Ctrl+G"),
        b.k("Group as Folder", "Ctrl+Alt+G"),
        b.k("Ungroup", "Ctrl+U"),
        sep(),
        b.k("Anchor", "Alt+A"),
        b.k("Lock", "Alt+L"),
        sep(),
        b.k("Rotate 90° Around Y", "Ctrl+R"),
        b.k("Tilt 90° Around X", "Ctrl+T"),
        b.k("Focus on Selection", "F"),
    ];
    let test = vec![
        b.k("Play", "F5"),
        b.k("Run", "F8"),
        b.k("Start Server & Clients", "F7"),
        b.k("Stop", "Shift+F5"),
        sep(),
        b.k("Step Over", "F10"),
        b.k("Step Into", "F11"),
        b.k("Step Out", "Shift+F11"),
        sep(),
        b.k("Developer Console", "F9"),
    ];
    let view = vec![b.k("Command Bar", "Ctrl+9"), b.k("Search Explorer", "Ctrl+Shift+X"), b.k("Filter Properties", "Ctrl+Shift+P"), sep(), b.k("Clear Output", "Ctrl+K")];
    vec![
        menu("File", file),
        menu("Edit", edit),
        menu("View", view),
        menu("Model", model),
        menu("Test", test),
        window(Vec::new()),
        help(vec![open_item("Creator Documentation", "https://create.roblox.com/docs")]),
    ]
}

fn obs(b: &B) -> Vec<AppMenu> {
    vec![
        menu("Edit", vec![b.k("Undo", "Ctrl+Z"), b.k("Redo", "Ctrl+Y"), sep(), b.k("Copy", "Ctrl+C"), b.k("Paste", "Ctrl+V"), b.k("Remove", "Del")]),
        menu("View", vec![b.k("Full Screen Interface", "F11")]),
        window(Vec::new()),
        help(vec![open_item("OBS Help Portal", "https://obsproject.com/help")]),
    ]
}

fn blender(b: &B) -> Vec<AppMenu> {
    let file = vec![
        b.k("New…", "Ctrl+N"),
        b.k("Open…", "Ctrl+O"),
        b.k("Open Recent…", "Ctrl+Shift+O"),
        sep(),
        b.k("Save", "Ctrl+S"),
        b.k("Save As…", "Ctrl+Shift+S"),
    ];
    let edit = vec![
        b.k("Undo", "Ctrl+Z"),
        b.k("Redo", "Ctrl+Shift+Z"),
        b.k("Undo History…", "Ctrl+Alt+Z"),
        sep(),
        b.k("Repeat Last", "Shift+R"),
        b.k("Adjust Last Operation…", "F9"),
        sep(),
        b.k("Menu Search…", "F3"),
    ];
    let render = vec![b.k("Render Image", "F12"), b.k("Render Animation", "Ctrl+F12"), sep(), b.k("View Render", "F11"), b.k("View Animation", "Ctrl+F11")];
    let win = vec![
        b.k("Next Workspace", "Ctrl+PgDn"),
        b.k("Previous Workspace", "Ctrl+PgUp"),
        sep(),
        b.k("Toggle Maximize Area", "Ctrl+Space"),
        b.k("Toggle Fullscreen Area", "Ctrl+Alt+Space"),
    ];
    vec![
        menu("File", file),
        menu("Edit", edit),
        menu("Render", render),
        window(win),
        help(vec![open_item("Blender Manual", "https://docs.blender.org/manual/en/latest/")]),
    ]
}

/// Steam pages open through its own steam:// links (no keystrokes needed).
fn steam(b: &B) -> Vec<AppMenu> {
    vec![
        menu("Edit", cat(vec![b.edit_basic("Ctrl+Y")])),
        menu(
            "View",
            vec![
                open_item("Store", "steam://store"),
                open_item("Library", "steam://open/games"),
                open_item("Downloads", "steam://open/downloads"),
                sep(),
                open_item("Big Picture Mode", "steam://open/bigpicture"),
            ],
        ),
        menu("Friends", vec![open_item("Show Friends List", "steam://open/friends")]),
        window(Vec::new()),
        help(vec![open_item("Steam Support", "https://help.steampowered.com")]),
    ]
}

fn obsidian(b: &B) -> Vec<AppMenu> {
    let file = vec![
        b.k("New Note", "Ctrl+N"),
        b.k("New Tab", "Ctrl+T"),
        b.k("Open Quick Switcher…", "Ctrl+O"),
        sep(),
        b.k("Close Tab", "Ctrl+W"),
        b.k("Reopen Closed Tab", "Ctrl+Shift+T"),
        b.close_window(),
    ];
    let edit = cat(vec![
        b.edit_basic("Ctrl+Y"),
        vec![sep(), b.k("Find…", "Ctrl+F"), b.k("Replace…", "Ctrl+H"), b.k("Search in All Files…", "Ctrl+Shift+F")],
        b.edit_tail(),
    ]);
    let format = vec![b.k("Bold", "Ctrl+B"), b.k("Italic", "Ctrl+I"), sep(), b.k("Insert Link", "Ctrl+K"), b.k("Toggle Checkbox", "Ctrl+L")];
    let view = cat(vec![vec![b.k("Command Palette…", "Ctrl+P"), sep(), b.k("Toggle Reading View", "Ctrl+E"), b.k("Graph View", "Ctrl+G"), sep()], b.zoom()]);
    let go = vec![b.k("Back", "Ctrl+Alt+←"), b.k("Forward", "Ctrl+Alt+→")];
    vec![
        menu("File", file),
        menu("Edit", edit),
        menu("Format", format),
        menu("View", view),
        menu("Go", go),
        window(b.tabs()),
        help(vec![open_item("Obsidian Help", "https://help.obsidian.md")]),
    ]
}

/// Windows 11 Notepad (the classic Notepad has a Win32 menu bar and is mirrored instead).
fn notepad(b: &B) -> Vec<AppMenu> {
    let file = vec![
        b.k("New Tab", "Ctrl+N"),
        b.k("New Window", "Ctrl+Shift+N"),
        b.k("Open…", "Ctrl+O"),
        sep(),
        b.k("Close Tab", "Ctrl+W"),
        b.k("Close Window", "Ctrl+Shift+W"),
        b.k("Save", "Ctrl+S"),
        b.k("Save As…", "Ctrl+Shift+S"),
        b.k("Save All", "Ctrl+Alt+S"),
        sep(),
        b.k("Print…", "Ctrl+P"),
    ];
    let edit = cat(vec![
        b.edit_basic("Ctrl+Y"),
        vec![
            b.k("Delete", "Del"),
            sep(),
            b.k("Find…", "Ctrl+F"),
            b.k("Find Next", "F3"),
            b.k("Find Previous", "Shift+F3"),
            b.k("Replace…", "Ctrl+H"),
            b.k("Go To…", "Ctrl+G"),
            sep(),
            b.k("Time/Date", "F5"),
        ],
        b.edit_tail(),
    ]);
    vec![menu("File", file), menu("Edit", edit), menu("View", b.zoom()), window(b.tabs()), help(Vec::new())]
}

fn office(b: &B, p: Profile) -> Vec<AppMenu> {
    let name = match p {
        Profile::Word => "Word",
        Profile::Excel => "Excel",
        _ => "PowerPoint",
    };
    let file = vec![
        b.k("New", "Ctrl+N"),
        b.k("Open…", "Ctrl+O"),
        sep(),
        b.k("Close", "Ctrl+W"),
        b.k("Save", "Ctrl+S"),
        b.k("Save As…", "F12"),
        sep(),
        b.k("Print…", "Ctrl+P"),
    ];
    let mut find = vec![sep(), b.k("Find…", "Ctrl+F"), b.k("Replace…", "Ctrl+H")];
    if p != Profile::PowerPoint {
        find.push(b.k("Go To…", "Ctrl+G"));
    }
    let edit = cat(vec![
        vec![b.k("Undo", "Ctrl+Z"), b.k("Redo", "Ctrl+Y"), sep(), b.k("Cut", "Ctrl+X"), b.k("Copy", "Ctrl+C"), b.k("Paste", "Ctrl+V"), b.k("Select All", "Ctrl+A")],
        find,
        b.edit_tail(),
    ]);
    let mut format = Vec::new();
    match p {
        Profile::Word => format.extend([b.k("Font…", "Ctrl+D"), sep()]),
        Profile::Excel => format.extend([b.k("Format Cells…", "Ctrl+1"), sep()]),
        _ => {}
    }
    format.extend([b.k("Bold", "Ctrl+B"), b.k("Italic", "Ctrl+I"), b.k("Underline", "Ctrl+U"), sep(), b.k("Insert Link…", "Ctrl+K")]);
    let mut menus = vec![menu("File", file), menu("Edit", edit), menu("Format", format)];
    if p == Profile::PowerPoint {
        menus.push(menu("Slide Show", vec![b.k("New Slide", "Ctrl+M"), sep(), b.k("Play from Start", "F5"), b.k("Play from Current Slide", "Shift+F5")]));
    }
    menus.push(menu("Tools", vec![b.k("Spelling and Grammar…", "F7")]));
    menus.push(window(Vec::new()));
    menus.push(help(vec![b.k(&format!("{name} Help"), "F1")]));
    menus
}

fn github_desktop(b: &B) -> Vec<AppMenu> {
    let file = vec![b.k("New Repository…", "Ctrl+N"), b.k("Add Local Repository…", "Ctrl+O"), b.k("Clone Repository…", "Ctrl+Shift+O")];
    let view = cat(vec![
        vec![b.k("Changes", "Ctrl+1"), b.k("History", "Ctrl+2"), b.k("Repository List", "Ctrl+T"), b.k("Branches List", "Ctrl+B"), sep()],
        b.zoom(),
        vec![sep(), b.k("Enter Full Screen", "F11")],
    ]);
    let repo = vec![
        b.k("Push", "Ctrl+P"),
        b.k("Pull", "Ctrl+Shift+P"),
        sep(),
        b.k("View on GitHub", "Ctrl+Shift+G"),
        b.k("Open in Shell", "Ctrl+`"),
        b.k("Show in File Explorer", "Ctrl+Shift+F"),
        b.k("Open in External Editor", "Ctrl+Shift+A"),
    ];
    let branch = vec![b.k("New Branch…", "Ctrl+Shift+N"), b.k("Merge into Current Branch…", "Ctrl+Shift+M"), sep(), b.k("Create Pull Request", "Ctrl+R")];
    vec![
        menu("File", file),
        menu("Edit", cat(vec![b.edit_basic("Ctrl+Y")])),
        menu("View", view),
        menu("Repository", repo),
        menu("Branch", branch),
        window(Vec::new()),
        help(vec![open_item("GitHub Desktop Help", "https://docs.github.com/desktop")]),
    ]
}

/// An unknown app: only what nearly every Windows app understands, each with its shortcut so
/// the menu also teaches it. No View menu: no view command works in every app.
pub fn fallback_set(c: &Ctx) -> Set {
    let b = B { c };
    let menus = vec![
        menu("File", vec![b.close_window()]),
        menu(
            "Edit",
            cat(vec![
                vec![b.k("Undo", "Ctrl+Z"), b.k("Redo", "Ctrl+Y"), sep(), b.k("Cut", "Ctrl+X"), b.k("Copy", "Ctrl+C"), b.k("Paste", "Ctrl+V")],
                vec![b.k("Paste from History…", "Win+V"), b.k("Select All", "Ctrl+A")],
                b.edit_tail(),
            ]),
        ),
        window(Vec::new()),
        help(Vec::new()),
    ];
    Set { menus: finish(menus), settings: None }
}

// ------------------------------------------------------------------ mirrored Win32 menus

/// A mirrored menu bar → menus. `usable` = our posted commands can reach the window (not
/// elevated, not disabled behind a modal dialog); otherwise every command is dimmed.
pub fn mirror_set(bar: Vec<(String, Vec<Entry>)>, usable: bool) -> Set {
    let mut menus = Vec::new();
    for (title, entries) in bar {
        let items: Vec<MenuItem> = entries.iter().flat_map(|e| entry_item(e, usable, true)).collect();
        let role = match title.to_lowercase().as_str() {
            "window" | "windows" => Role::Window,
            "help" | "?" => Role::Help,
            _ => Role::Menu,
        };
        // The app's Window / Help items are merged into ours (finish), under our titles.
        let title = match role {
            Role::Window => "Window".to_string(),
            Role::Help => "Help".to_string(),
            Role::Menu => title,
        };
        menus.push(AppMenu { title, role, items });
    }
    Set { menus: finish(menus), settings: None }
}

/// Bar titles of a mirrored menu bar (same order rules as `mirror_set`, no items read).
pub fn mirror_titles(titles: Vec<String>) -> Vec<String> {
    mirror_set(titles.into_iter().map(|t| (t, Vec::new())).collect(), false).titles()
}

/// One mirrored entry. At the top level a popup becomes a submenu (our one level); deeper
/// popups are flattened into the submenu under a section header.
fn entry_item(e: &Entry, usable: bool, top: bool) -> Vec<MenuItem> {
    if e.sep {
        return vec![MenuItem::sep()];
    }
    if e.popup {
        let inner: Vec<MenuItem> = e.sub.iter().flat_map(|s| entry_item(s, usable, false)).collect();
        let inner = tidy(inner);
        if inner.is_empty() {
            return vec![MenuItem::new(e.label.clone(), 0).enabled(false)];
        }
        return if top {
            vec![MenuItem::submenu(e.label.clone(), inner)]
        } else {
            let mut v = vec![MenuItem::sep(), MenuItem::header(e.label.clone())];
            v.extend(inner);
            v.push(MenuItem::sep());
            v
        };
    }
    let mut it = MenuItem::new(e.label.clone(), CMD_APP_MENU).data(e.id as isize).enabled(usable && e.enabled).checked(e.checked);
    it.shortcut = e.shortcut.clone();
    vec![it]
}

/// No separator first, last, or twice in a row (also not right after a header).
fn tidy(v: Vec<MenuItem>) -> Vec<MenuItem> {
    let mut out: Vec<MenuItem> = Vec::new();
    for it in v {
        if it.sep && out.last().map(|l| l.sep || l.header).unwrap_or(true) {
            continue;
        }
        out.push(it);
    }
    while out.last().is_some_and(|l| l.sep) {
        out.pop();
    }
    out
}

/// Bar order (HIG A1): the app's menus as they come, then Window, then Help (both always).
fn finish(menus: Vec<AppMenu>) -> Vec<AppMenu> {
    let mut normal = Vec::new();
    let mut win: Option<AppMenu> = None;
    let mut hlp: Option<AppMenu> = None;
    for mut m in menus {
        m.items = tidy(m.items);
        match m.role {
            Role::Menu => normal.push(m),
            Role::Window => win = Some(win.map(|mut w| {
                w.items.extend(m.items.clone());
                w
            }).unwrap_or(m)),
            Role::Help => hlp = Some(hlp.map(|mut h| {
                h.items.extend(m.items.clone());
                h
            }).unwrap_or(m)),
        }
    }
    normal.push(win.unwrap_or_else(|| window(Vec::new())));
    normal.push(hlp.unwrap_or_else(|| help(Vec::new())));
    normal
}

// ------------------------------------------------------------------ Help > search

/// Every command in `menus` as one flat list for the Help search, each with where it lives
/// ("File ▸ Open Recent") as its subtitle.
pub fn search_pool(menus: &[(String, Vec<MenuItem>)]) -> Vec<MenuItem> {
    let mut out = Vec::new();
    for (title, items) in menus {
        let mut section = String::new();
        for it in items {
            if it.sep {
                continue;
            }
            if it.header {
                section = it.label.clone();
                continue;
            }
            if it.has_sub() {
                let path = format!("{title} ▸ {}", it.label);
                let mut sub_section = String::new();
                for s in &it.sub {
                    if s.header {
                        sub_section = s.label.clone();
                    } else if !s.sep && s.cmd != 0 {
                        let p = if sub_section.is_empty() { path.clone() } else { format!("{path} ▸ {sub_section}") };
                        out.push(s.clone().detail(p));
                    }
                }
                continue;
            }
            if it.cmd == 0 {
                continue;
            }
            let p = if section.is_empty() { title.clone() } else { format!("{title} ▸ {section}") };
            let mut r = it.clone().detail(p);
            r.alt = None;
            out.push(r);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_profiles() -> Vec<Profile> {
        let mut v = vec![
            Profile::Firefox,
            Profile::Finder,
            Profile::VsCode,
            Profile::Terminal,
            Profile::Discord,
            Profile::Spotify,
            Profile::RobloxStudio,
            Profile::Obs,
            Profile::Blender,
            Profile::Steam,
            Profile::Obsidian,
            Profile::Notepad,
            Profile::Word,
            Profile::Excel,
            Profile::PowerPoint,
            Profile::GitHubDesktop,
        ];
        v.extend([Browser::Chrome, Browser::Edge, Browser::Brave, Browser::Opera, Browser::Chromium].map(Profile::Chromium));
        v
    }

    #[test]
    fn shortcuts_parse_pack_and_normalize() {
        assert_eq!(normalize_shortcut("Shift+Ctrl+S"), "Ctrl+Shift+S");
        assert_eq!(normalize_shortcut("Ctrl+Alt+Win+Shift+X"), "Win+Ctrl+Alt+Shift+X");
        assert_eq!(normalize_shortcut("control+left"), "Ctrl+←");
        assert_eq!(normalize_shortcut("Ctrl+Num +"), "Ctrl+Num +", "unknown text is kept");
        assert_eq!(normalize_shortcut("Ctrl+K Ctrl+O"), "Ctrl+K Ctrl+O");
        assert_eq!(unpack(pack("Ctrl+Shift+S").unwrap()), vec![0x11, 0x10, b'S' as u16]);
        assert_eq!(unpack(pack("Ctrl+K Ctrl+O").unwrap()), vec![0x11, b'K' as u16, KEY_SEP, 0x11, b'O' as u16]);
        assert_eq!(unpack(pack("Alt+←").unwrap()), vec![0x12, 0x25]);
        assert_eq!(unpack(pack("Win+.").unwrap()), vec![0x5B, 0xBE]);
        assert_eq!(unpack(pack("F11").unwrap()), vec![0x7A]);
        assert!(pack("Ctrl+Shift").is_none(), "a combo needs a key");
        assert!(pack("Ctrl+Bogus").is_none());
    }

    #[test]
    fn profiles_by_exe_and_class() {
        assert_eq!(profile_for("C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe", "Chrome_WidgetWin_1"), Some(Profile::Chromium(Browser::Chrome)));
        assert_eq!(profile_for("msedge.exe", ""), Some(Profile::Chromium(Browser::Edge)));
        assert_eq!(profile_for("opera.exe", ""), Some(Profile::Chromium(Browser::Opera)));
        assert_eq!(profile_for("FIREFOX.EXE", ""), Some(Profile::Firefox));
        assert_eq!(profile_for("explorer.exe", "CabinetWClass"), Some(Profile::Finder));
        assert_eq!(profile_for("explorer.exe", "Progman"), Some(Profile::Finder));
        assert_eq!(profile_for("explorer.exe", "Shell_TrayWnd"), None, "the taskbar isn't Finder");
        assert_eq!(profile_for("Code.exe", ""), Some(Profile::VsCode));
        assert_eq!(profile_for("WindowsTerminal.exe", ""), Some(Profile::Terminal));
        assert_eq!(profile_for("RobloxStudioBeta.exe", ""), Some(Profile::RobloxStudio));
        assert_eq!(profile_for("steamwebhelper.exe", ""), Some(Profile::Steam));
        assert_eq!(profile_for("somegame.exe", ""), None);
    }

    #[test]
    fn every_profile_is_well_formed() {
        let ctx = Ctx { keys: true, desktop: false };
        for p in all_profiles() {
            let set = profile_set(p, &ctx);
            let titles = set.titles();
            assert!(titles.len() >= 3, "{p:?}");
            assert_eq!(titles[titles.len() - 2], "Window", "{p:?}: Window comes second to last");
            assert_eq!(titles[titles.len() - 1], "Help", "{p:?}: Help is last");
            for m in &set.menus {
                if m.role == Role::Menu {
                    assert!(!m.items.is_empty(), "{p:?} {}: empty menu", m.title);
                }
                for it in m.items.iter().chain(m.items.iter().flat_map(|i| i.sub.iter())) {
                    if it.sep || it.header || it.has_sub() {
                        continue;
                    }
                    assert!(!it.label.contains("..."), "{}: use the ellipsis character", it.label);
                    assert!(it.cmd != 0, "{p:?} {}: no action", it.label);
                    if it.cmd == CMD_APP_KEYS {
                        assert!(it.data != 0, "{p:?} {}: keys don't pack", it.label);
                        if !it.shortcut.is_empty() {
                            assert_eq!(it.shortcut, normalize_shortcut(&it.shortcut), "{}: shortcut order", it.label);
                        }
                    }
                    // Title case: every word that isn't a short function word starts upper-case.
                    for (i, w) in it.label.split(' ').enumerate() {
                        let small = ["a", "an", "and", "as", "at", "by", "for", "from", "in", "into", "of", "on", "or", "the", "to", "with"];
                        let first = w.chars().next().unwrap();
                        if i > 0 && small.contains(&w) || !first.is_alphabetic() {
                            continue;
                        }
                        // "as Details" (Finder's View) starts with a lower-case word on macOS too.
                        if i == 0 && w == "as" {
                            continue;
                        }
                        assert!(first.is_uppercase(), "{p:?}: '{}' isn't title case", it.label);
                    }
                }
            }
            // A shortcut is never shown twice in one app with different meanings.
            let mut seen: std::collections::HashMap<String, String> = std::collections::HashMap::new();
            for m in &set.menus {
                for it in m.items.iter().chain(m.items.iter().flat_map(|i| i.sub.iter())) {
                    if it.shortcut.is_empty() {
                        continue;
                    }
                    if let Some(prev) = seen.insert(it.shortcut.clone(), it.label.clone()) {
                        // The app's own context-dependent keys (F11 = full screen, or Step Into
                        // while debugging; Ctrl+Shift+F = Search view = Find in Files).
                        let ok = [("Search", "Find in Files…"), ("Enter Full Screen", "Step Into"), ("Find in Files…", "Search")];
                        assert!(prev == it.label || ok.contains(&(prev.as_str(), it.label.as_str())), "{p:?}: {} used by '{prev}' and '{}'", it.shortcut, it.label);
                    }
                }
            }
        }
    }

    #[test]
    fn items_follow_the_front_app_state() {
        let off = Ctx { keys: false, desktop: false };
        let set = profile_set(Profile::Chromium(Browser::Chrome), &off);
        let file = &set.menus[0];
        assert!(file.items.iter().filter(|i| !i.sep).all(|i| !i.enabled), "elevated / no window: keystrokes dimmed, not hidden");
        // Desktop: Finder without a window. Window-only items are left out; the rest works.
        let desk = Ctx { keys: false, desktop: true };
        let set = profile_set(Profile::Finder, &desk);
        let file = &set.menus[0];
        assert!(file.items.iter().all(|i| i.label != "Close Tab" && i.label != "Close Window"));
        assert!(file.items.iter().find(|i| i.label == "New Folder").unwrap().enabled);
        let go = set.menus.iter().find(|m| m.title == "Go").unwrap();
        assert!(go.items.iter().all(|i| i.label != "Back"));
        let dl = go.items.iter().find(|i| i.label == "Downloads").unwrap();
        assert_eq!((dl.cmd, target(dl.data).as_deref()), (CMD_APP_OPEN, Some("shell:Downloads")));
    }

    #[test]
    fn fallback_is_short_and_honest() {
        let set = fallback_set(&Ctx { keys: true, ..Default::default() });
        assert_eq!(set.titles(), vec!["File", "Edit", "Window", "Help"]);
    }

    #[test]
    fn mirror_orders_window_and_help_last() {
        let e = |l: &str, id: u32| Entry { label: l.into(), id, enabled: true, ..Default::default() };
        let bar = vec![
            ("File".to_string(), vec![e("New", 1)]),
            ("Window".to_string(), vec![e("Cascade", 2)]),
            ("?".to_string(), vec![e("About", 3)]),
            ("Plugins".to_string(), vec![e("Run", 4), Entry { label: "Recent".into(), popup: true, ..Default::default() }]),
        ];
        let set = mirror_set(bar, true);
        assert_eq!(set.titles(), vec!["File", "Plugins", "Window", "Help"]);
        assert_eq!(set.menus[2].items[0].label, "Cascade");
        assert_eq!(set.menus[3].items[0].label, "About");
        let run = &set.menus[1].items[0];
        assert_eq!((run.cmd, run.data, run.enabled), (CMD_APP_MENU, 4, true));
        assert!(!set.menus[1].items[1].enabled, "an empty submenu is a dimmed row");
        let set = mirror_set(vec![("File".to_string(), vec![e("New", 1)])], false);
        assert!(!set.menus[0].items[0].enabled, "elevated: dimmed");
        assert_eq!(mirror_titles(vec!["&File".into(), "Help".into(), "Edit".into()]), vec!["&File", "Edit", "Window", "Help"]);
    }

    #[test]
    fn search_pool_has_paths() {
        let ctx = Ctx { keys: true, ..Default::default() };
        let set = profile_set(Profile::Chromium(Browser::Chrome), &ctx);
        let menus: Vec<(String, Vec<MenuItem>)> = set.menus.iter().map(|m| (m.title.clone(), m.items.clone())).collect();
        let pool = search_pool(&menus);
        let dev = pool.iter().find(|i| i.label == "Developer Tools").unwrap();
        assert_eq!(dev.detail, "View ▸ Developer");
        assert!(pool.iter().all(|i| !i.sep && i.cmd != 0));
    }
}
