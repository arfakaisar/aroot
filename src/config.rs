//! Configuration in %APPDATA%\aroot\config.ini (simple key=value format, no dependencies).

use std::path::{Path, PathBuf};

use crate::util::log;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Theme {
    Auto,
    Dark,
    Light,
}

/// How the dock behaves when windows want its space.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DockMode {
    /// Slides away only while the active window overlaps it (maximized, fullscreen video,
    /// a window dragged onto it). Returns as soon as that window moves or loses focus.
    Smart,
    /// Always visible; maximized windows stop above it (reserved screen space).
    Always,
    /// Hidden until the pointer touches the bottom edge (classic macOS auto-hide).
    AutoHide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accent {
    Auto,
    System,
    Blue,
}

/// auto / on / off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tri {
    Auto,
    On,
    Off,
}

/// A desktop widget (`ui/desk`), small size.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeskKind {
    Clock,
    /// Day, date and the next date from the workflow's dates note ("Up Next").
    Calendar,
    /// The month grid.
    Month,
    Batteries,
}

impl DeskKind {
    pub const ALL: [DeskKind; 4] = [DeskKind::Clock, DeskKind::Calendar, DeskKind::Month, DeskKind::Batteries];

    /// The name in config.ini.
    pub fn key(self) -> &'static str {
        match self {
            DeskKind::Clock => "clock",
            DeskKind::Calendar => "calendar",
            DeskKind::Month => "month",
            DeskKind::Batteries => "batteries",
        }
    }

    /// The name people see (menus, Settings).
    pub fn title(self) -> &'static str {
        match self {
            DeskKind::Clock => "Clock",
            DeskKind::Calendar => "Calendar",
            DeskKind::Month => "Month",
            DeskKind::Batteries => "Batteries",
        }
    }
}

/// One widget on the desktop: its kind and its grid cell. `mon` 0 = the primary monitor;
/// columns count from the right edge, rows from the top (under the menu bar), like macOS
/// fills the desktop.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DeskItem {
    pub kind: DeskKind,
    pub mon: u8,
    pub col: u16,
    pub row: u16,
}

impl DeskItem {
    /// "clock,0,0,1": kind, monitor, column, row (missing numbers = 0).
    fn parse(v: &str) -> Option<DeskItem> {
        let mut parts = v.split(',').map(str::trim);
        let name = parts.next()?.to_ascii_lowercase();
        let kind = DeskKind::ALL.into_iter().find(|k| k.key() == name)?;
        let mut n = || parts.next().and_then(|p| p.parse::<u16>().ok()).unwrap_or(0).min(63);
        Some(DeskItem { kind, mon: n() as u8, col: n(), row: n() })
    }
}

/// Clock, Calendar and Batteries in a column at the top right of the primary monitor.
pub fn default_widgets() -> Vec<DeskItem> {
    [DeskKind::Clock, DeskKind::Calendar, DeskKind::Batteries].into_iter().enumerate().map(|(i, kind)| DeskItem { kind, mon: 0, col: 0, row: i as u16 }).collect()
}

#[derive(Clone, Debug)]
pub struct Config {
    pub icon_size: f32,
    pub magnification: f32,
    pub squircle_icons: bool,
    pub menubar: bool,
    pub menubar_height: f32,
    pub menubar_glass: bool,
    /// Unibody menu bar: takes the top-edge colour of a maximized or snapped window under it.
    pub menubar_match: bool,
    pub hide_taskbar: bool,
    pub dock_mode: DockMode,
    /// Pointer dwell at the bottom edge before a hidden dock slides up (ms).
    pub reveal_delay_ms: u32,
    /// Genie effect when minimizing into / restoring from the dock.
    pub genie: bool,
    /// Live window previews when hovering a running app.
    pub window_previews: bool,
    /// Liquid edge on the dock: a refracted band baked from the wallpaper (CPU, on events
    /// only), shown while nothing but the wallpaper is under the dock.
    pub dock_lens: bool,
    /// Liquid Glass: the glass refracts and lightly blurs a live copy of what is behind it
    /// (screen capture + a small shader; off = DWM's blurred glass).
    pub liquid_glass: bool,
    /// Most frames per second the liquid glass follows moving content behind it (15-60).
    pub liquid_fps: u32,
    /// Minutes a screen other than the primary may go unused before it turns black (0 = never).
    pub screen_off_min: u32,
    /// Widgets on the desktop (macOS desktop widgets, small size), and which ones where.
    pub widgets: bool,
    pub widget_items: Vec<DeskItem>,
    /// 0.0 = ultra clear, 1.0 = fully tinted (like the macOS Liquid Glass slider).
    pub glass_tint: f32,
    pub theme: Theme,
    /// Highlight colour: `auto` = macOS blue unless the user picked a Windows accent,
    /// `system` = always the Windows accent, `blue` = always macOS blue.
    pub accent: Accent,
    /// Reduce Motion (HIG): `auto` follows Windows "Animation effects", `on`/`off` force it.
    pub reduce_motion: Tri,
    pub eco_mode: bool,
    pub battery_percent: bool,
    pub max_fps: u32,
    pub logo_image: String,
    /// Global shortcut that opens Spotlight (default `ctrl+space`; `alt+space`, ...; empty or `off` = none).
    pub spotlight_hotkey: String,
    /// Exe names (lowercase). These processes are never opened, and while one is
    /// in the foreground the dock and menu bar are hidden completely.
    pub games: Vec<String>,
    pub pins: Vec<String>,
    /// Host the notification area (tray icons) in the menu bar (ADR-009). Only while the
    /// Windows taskbar is hidden.
    pub tray_host: bool,
    /// Tray icons shown in the menu bar, in order ("exe#uid" or "exe#{guid}").
    pub tray_pins: Vec<String>,
    /// Tray icons the user took out of the menu bar although Windows shows them.
    pub tray_hidden: Vec<String>,
    /// config.ini exists but could not be read: never overwrite it with these defaults.
    unreadable: bool,
}

/// v4: games added to DEFAULT_GAMES are merged into existing lists.
/// v5: menu bar 26 -> 24 DIP (Apple HIG), if it still had the old default.
/// v6: the Downloads folder joined the Dock as a stack; v7: taken out again (Arfa doesn't want it).
/// v8: Spotlight's shortcut alt+space -> ctrl+space (it replaces PowerToys Command Palette).
const CONFIG_VERSION: u32 = 8;

pub const DEFAULT_GAMES: &[&str] = &[
    "VALORANT-Win64-Shipping.exe",
    "VALORANT.exe",
    "League of Legends.exe",
    "cs2.exe",
    "FortniteClient-Win64-Shipping.exe",
    "FortniteClient-Win64-Shipping_EAC.exe",
    "FortniteClient-Win64-Shipping_EAC_EOS.exe",
    "FortniteClient-Win64-Shipping_BE.exe",
    "FortniteLauncher.exe",
    "r5apex.exe",
    "r5apex_dx12.exe",
    "dota2.exe",
    "GTA5.exe",
    "GTA5_Enhanced.exe",
    "RDR2.exe",
    "RainbowSix.exe",
    "RainbowSix_BE.exe",
    "Overwatch.exe",
    "TslGame.exe",
    "GenshinImpact.exe",
    "StarRail.exe",
    "ZenlessZoneZero.exe",
    "eldenring.exe",
    "nightreign.exe",
    "start_protected_game.exe",
    "RobloxPlayerBeta.exe",
    "EscapeFromTarkov.exe",
    "EscapeFromTarkov_BE.exe",
    "destiny2.exe",
    "cod.exe",
    "Marvel-Win64-Shipping.exe",
    "MarvelRivals_Launcher.exe",
    "RustClient.exe",
    "bf2042.exe",
    "FallGuys_client_game.exe",
    "project8.exe",
    "helldivers2.exe",
    "Discovery.exe",
    "NarakaBladepoint.exe",
    "LOSTARK.exe",
    "RocketLeague.exe",
    "DeadByDaylight-Win64-Shipping.exe",
    "HuntGame.exe",
    "SoTGame.exe",
    "HaloInfinite.exe",
    "SquadGame.exe",
    "Warframe.x64.exe",
    "TheDivision2.exe",
];

pub fn dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        let d = base.join("aroot");
        if !d.exists() {
            migrate_legacy(&base.join("DockBar"), &d);
        }
        let _ = std::fs::create_dir_all(&d);
        d
    })
    .clone()
}

/// One-time copy of settings from the pre-rebrand folder (%APPDATA%\DockBar). The old folder
/// is only renamed (never deleted), and only once every file was copied.
/// Must not log: the log lives in the folder `dir()` is still initializing.
fn migrate_legacy(old: &Path, new: &Path) {
    if !old.is_dir() || std::fs::create_dir_all(new).is_err() {
        return;
    }
    let mut ok = true;
    for name in ["config.ini", "taskbar_state.txt"] {
        let src = old.join(name);
        if src.exists() && std::fs::copy(&src, new.join(name)).is_err() {
            ok = false;
        }
    }
    if ok {
        let _ = std::fs::rename(old, old.with_file_name("DockBar.migrated"));
    }
}

pub fn path() -> PathBuf {
    dir().join("config.ini")
}

impl Default for Config {
    fn default() -> Self {
        Config {
            icon_size: 48.0,
            magnification: 1.75,
            squircle_icons: true,
            menubar: true,
            menubar_height: 24.0,
            menubar_glass: false,
            menubar_match: true,
            hide_taskbar: true,
            dock_mode: DockMode::Smart,
            reveal_delay_ms: 120,
            genie: true,
            window_previews: true,
            dock_lens: true,
            liquid_glass: true,
            liquid_fps: 30,
            screen_off_min: 5,
            widgets: true,
            widget_items: default_widgets(),
            glass_tint: 0.25,
            theme: Theme::Auto,
            accent: Accent::Auto,
            reduce_motion: Tri::Auto,
            eco_mode: true,
            battery_percent: true,
            max_fps: 0,
            logo_image: String::new(),
            spotlight_hotkey: "ctrl+space".into(),
            games: DEFAULT_GAMES.iter().map(|s| s.to_lowercase()).collect(),
            pins: Vec::new(),
            tray_host: true,
            tray_pins: Vec::new(),
            tray_hidden: Vec::new(),
            unreadable: false,
        }
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Read the file, retrying briefly while another program (editor, antivirus) holds it locked.
fn read_with_retry(p: &Path) -> std::io::Result<Vec<u8>> {
    let mut attempt = 0;
    loop {
        match std::fs::read(p) {
            // ERROR_SHARING_VIOLATION / ERROR_LOCK_VIOLATION
            Err(e) if matches!(e.raw_os_error(), Some(32 | 33)) && attempt < 3 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            r => return r,
        }
    }
}

/// Decode config bytes whatever wrote them: UTF-8 (with or without BOM), UTF-16 LE/BE
/// (e.g. PowerShell 5 `>` / `Out-File`), or the ANSI code page (e.g. Notepad "ANSI").
pub(crate) fn decode(b: &[u8]) -> String {
    fn utf16(b: &[u8], unit: fn([u8; 2]) -> u16) -> String {
        let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|&c| unit(c)).collect();
        String::from_utf16_lossy(&units)
    }
    fn ansi(b: &[u8]) -> String {
        use windows::Win32::Globalization::{MultiByteToWideChar, CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
        if b.is_empty() {
            return String::new();
        }
        unsafe {
            let n = MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), b, None);
            let mut buf = vec![0u16; n.max(0) as usize];
            let n = MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), b, Some(&mut buf));
            String::from_utf16_lossy(&buf[..n.max(0) as usize])
        }
    }
    let text = if let Some(r) = b.strip_prefix(b"\xEF\xBB\xBF") {
        String::from_utf8_lossy(r).into_owned()
    } else if let Some(r) = b.strip_prefix(b"\xFF\xFE") {
        utf16(r, u16::from_le_bytes)
    } else if let Some(r) = b.strip_prefix(b"\xFE\xFF") {
        utf16(r, u16::from_be_bytes)
    } else if b.len() >= 4 && b.iter().skip(1).step_by(2).filter(|&&x| x == 0).count() * 4 > b.len() / 2 * 3 {
        // BOM-less UTF-16 LE: nearly every second byte is zero.
        utf16(b, u16::from_le_bytes)
    } else {
        // Per line, so a file mixing encodings (e.g. ANSI lines appended to UTF-8) still parses.
        b.split(|&x| x == b'\n')
            .map(|l| std::str::from_utf8(l).map(str::to_owned).unwrap_or_else(|_| ansi(l)))
            .collect::<Vec<_>>()
            .join("\n")
    };
    // NULs remain when UTF-16 text was appended to a UTF-8 file (PowerShell 5 `>>`).
    text.chars().filter(|&c| c != '\0').collect()
}

impl Config {
    /// Fresh defaults (with the Windows taskbar's pins), written to disk.
    fn fresh() -> Config {
        let c = Config { pins: default_pins(), ..Config::default() };
        c.save();
        c
    }

    pub fn load() -> Config {
        let p = path();
        let bytes = match read_with_retry(&p) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Config::fresh(),
            Err(e) => {
                log(&format!("cannot read {}: {e}; using defaults and leaving the file untouched", p.display()));
                return Config { pins: default_pins(), unreadable: true, ..Config::default() };
            }
        };
        let text = decode(&bytes);
        if text.chars().all(|c| c.is_whitespace() || c == '\u{feff}') {
            return Config::fresh();
        }
        let (c, migrated) = Config::parse(&text);
        // Written back only after a version migration: a file the user edited (own comments,
        // order, keys of a newer build) is left as it is otherwise.
        if migrated {
            c.save();
        }
        c
    }

    /// Settings from config.ini's text. true = an older version was migrated (save it).
    fn parse(text: &str) -> (Config, bool) {
        let mut c = Config::default();
        let mut games = Vec::new();
        let mut saw_game = false;
        let mut widget_items = Vec::new();
        let mut saw_widget = false;
        let mut version = 1;
        for line in text.lines() {
            // Stray BOMs / mis-decoded BOM bytes in front of a line (files edited by several tools).
            let line = line.trim_start_matches(['\u{feff}', '\u{fffd}', 'ÿ', 'þ']).trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            let f = |d: f32, lo: f32, hi: f32| {
                v.parse::<f32>().ok().filter(|x| x.is_finite()).map(|x| x.clamp(lo, hi)).unwrap_or(d)
            };
            match k.as_str() {
                "version" => version = v.parse().unwrap_or(1),
                "icon_size" => c.icon_size = f(c.icon_size, 24.0, 128.0),
                "magnification" => c.magnification = f(c.magnification, 1.0, 2.5),
                "squircle_icons" => c.squircle_icons = parse_bool(v).unwrap_or(c.squircle_icons),
                "menubar" => c.menubar = parse_bool(v).unwrap_or(c.menubar),
                "menubar_height" => c.menubar_height = f(c.menubar_height, 20.0, 48.0),
                "menubar_glass" => c.menubar_glass = parse_bool(v).unwrap_or(c.menubar_glass),
                "menubar_match" => c.menubar_match = parse_bool(v).unwrap_or(c.menubar_match),
                "hide_taskbar" => c.hide_taskbar = parse_bool(v).unwrap_or(c.hide_taskbar),
                "dock_mode" => {
                    c.dock_mode = match v.to_ascii_lowercase().as_str() {
                        "always" => DockMode::Always,
                        "autohide" | "auto_hide" | "auto-hide" => DockMode::AutoHide,
                        _ => DockMode::Smart,
                    }
                }
                "reveal_delay_ms" => c.reveal_delay_ms = v.parse::<u32>().map(|x| x.min(2000)).unwrap_or(c.reveal_delay_ms),
                "genie" => c.genie = parse_bool(v).unwrap_or(c.genie),
                "window_previews" => c.window_previews = parse_bool(v).unwrap_or(c.window_previews),
                "dock_lens" => c.dock_lens = parse_bool(v).unwrap_or(c.dock_lens),
                "liquid_glass" => c.liquid_glass = parse_bool(v).unwrap_or(c.liquid_glass),
                "liquid_fps" => c.liquid_fps = v.trim().parse::<u32>().map(|x| x.clamp(15, 60)).unwrap_or(c.liquid_fps),
                "screen_off_min" => c.screen_off_min = v.trim().parse::<u32>().map(|x| x.min(240)).unwrap_or(c.screen_off_min),
                "glass_tint" => c.glass_tint = f(c.glass_tint, 0.0, 1.0),
                "widgets" => c.widgets = parse_bool(v).unwrap_or(c.widgets),
                "widget" => {
                    saw_widget = true;
                    // One of each kind (the first line wins).
                    if let Some(w) = DeskItem::parse(v).filter(|w| !widget_items.iter().any(|x: &DeskItem| x.kind == w.kind)) {
                        widget_items.push(w);
                    }
                }
                "eco_mode" => c.eco_mode = parse_bool(v).unwrap_or(c.eco_mode),
                "battery_percent" => c.battery_percent = parse_bool(v).unwrap_or(c.battery_percent),
                // 0 = the display refresh rate. 120 was the old default (judder on 144/165 Hz panels):
                // it means the display rate now as well.
                "max_fps" => c.max_fps = v.parse::<u32>().map(|x| if x == 0 || x == 120 { 0 } else { x.clamp(30, 360) }).unwrap_or(c.max_fps),
                "logo_image" => c.logo_image = v.to_string(),
                "spotlight_hotkey" => c.spotlight_hotkey = v.to_string(),
                "theme" => {
                    c.theme = match v.to_ascii_lowercase().as_str() {
                        "dark" => Theme::Dark,
                        "light" => Theme::Light,
                        _ => Theme::Auto,
                    }
                }
                "accent" => {
                    c.accent = match v.to_ascii_lowercase().as_str() {
                        "system" => Accent::System,
                        "blue" => Accent::Blue,
                        _ => Accent::Auto,
                    }
                }
                "reduce_motion" => {
                    c.reduce_motion = match parse_bool(v) {
                        Some(true) => Tri::On,
                        Some(false) => Tri::Off,
                        None => Tri::Auto,
                    }
                }
                "game" => {
                    saw_game = true;
                    if !v.is_empty() {
                        games.push(v.to_lowercase())
                    }
                }
                "pin" => {
                    if !v.is_empty() {
                        c.pins.push(v.to_string())
                    }
                }
                "tray_host" => c.tray_host = parse_bool(v).unwrap_or(c.tray_host),
                "tray_pin" => {
                    let v = v.to_lowercase();
                    if !v.is_empty() && !c.tray_pins.contains(&v) {
                        c.tray_pins.push(v)
                    }
                }
                "tray_hide" => {
                    let v = v.to_lowercase();
                    if !v.is_empty() && !c.tray_hidden.contains(&v) {
                        c.tray_hidden.push(v)
                    }
                }
                _ => {}
            }
        }
        if saw_game {
            c.games = games;
        }
        // No widget= line at all (a file from before the widgets): the default set.
        if saw_widget {
            c.widget_items = widget_items;
        }
        if version < 4 {
            // Upgrade: add games that joined DEFAULT_GAMES since (user additions are kept).
            c.games.extend(DEFAULT_GAMES.iter().map(|g| g.to_lowercase()));
        }
        let mut seen = std::collections::HashSet::new();
        c.games.retain(|g| seen.insert(g.clone()));
        if version < 8 && c.spotlight_hotkey.eq_ignore_ascii_case("alt+space") {
            c.spotlight_hotkey = "ctrl+space".into();
        }
        if version < 5 && (c.menubar_height - 26.0).abs() < 0.01 {
            c.menubar_height = 24.0;
        }
        if version == 6 {
            if let Some(d) = crate::system::shell::downloads_dir() {
                c.pins.retain(|p| !p.eq_ignore_ascii_case(&d));
            }
        }
        if version < 2 {
            // Migration from v1: adopt the new macOS-like sizes, keep pins and games.
            let d = Config::default();
            c.icon_size = d.icon_size;
            c.magnification = d.magnification;
            c.menubar_height = d.menubar_height;
        }
        (c, version < CONFIG_VERSION)
    }

    pub fn save(&self) {
        if self.unreadable {
            log("config.ini could not be read at startup; not overwriting it (fix it, then Reload Aroot)");
            return;
        }
        let s = self.render();
        let p = path();
        // Skip the write when nothing changed.
        if std::fs::read(&p).ok().as_deref() == Some(s.as_bytes()) {
            return;
        }
        if let Err(e) = write_atomic(&p, s.as_bytes()) {
            log(&format!("failed to save config: {e}"));
        }
    }

    /// The file's text, with comments.
    fn render(&self) -> String {
        let b = |x: bool| if x { "true" } else { "false" };
        let theme = match self.theme {
            Theme::Auto => "auto",
            Theme::Dark => "dark",
            Theme::Light => "light",
        };
        let mut s = String::new();
        s.push_str("# Aroot - configuration\r\n");
        s.push_str("# After editing: click the top-left logo > \"Reload Aroot\".\r\n");
        s.push_str(&format!("version={CONFIG_VERSION}\r\n\r\n"));
        s.push_str("# Dock: icon size (DIP), hover magnification (1.0 = off), uniform macOS-style squircle icons\r\n");
        s.push_str(&format!(
            "icon_size={}\r\nmagnification={}\r\nsquircle_icons={}\r\n\r\n",
            self.icon_size,
            self.magnification,
            b(self.squircle_icons)
        ));
        s.push_str("# Liquid Glass: 0.0 = ultra clear ... 1.0 = fully tinted\r\n");
        s.push_str(&format!("glass_tint={}\r\n", self.glass_tint));
        s.push_str("# theme = auto | dark | light\r\n");
        s.push_str(&format!("theme={theme}\r\n"));
        let accent = match self.accent {
            Accent::Auto => "auto",
            Accent::System => "system",
            Accent::Blue => "blue",
        };
        s.push_str("# Highlight colour: auto = macOS blue unless you picked a Windows accent | system | blue\r\n");
        s.push_str(&format!("accent={accent}\r\n"));
        let rm = match self.reduce_motion {
            Tri::Auto => "auto",
            Tri::On => "on",
            Tri::Off => "off",
        };
        s.push_str("# Reduce motion: auto = follow Windows \"Animation effects\" | on | off\r\n");
        s.push_str(&format!("reduce_motion={rm}\r\n\r\n"));
        s.push_str("# Top menu bar (transparent like macOS; menubar_glass=true for a glass background;\r\n# menubar_match=true: takes the colour of a maximized or snapped window that meets it)\r\n");
        s.push_str(&format!(
            "menubar={}\r\nmenubar_height={}\r\nmenubar_glass={}\r\nmenubar_match={}\r\nbattery_percent={}\r\n",
            b(self.menubar),
            self.menubar_height,
            b(self.menubar_glass),
            b(self.menubar_match),
            b(self.battery_percent)
        ));
        s.push_str("# Top-left logo: path to your own PNG file (empty = built-in logo)\r\n");
        s.push_str(&format!("logo_image={}\r\n\r\n", self.logo_image));
        s.push_str("# Spotlight: global shortcut (default ctrl+space; alt+space, win+shift+s, ...; off = none).\r\n");
        s.push_str("# The menu bar magnifier and Help > Search... always open it.\r\n");
        s.push_str(&format!("spotlight_hotkey={}\r\n\r\n", self.spotlight_hotkey));
        s.push_str("# Hide the Windows taskbar (restored automatically when Aroot exits)\r\n");
        s.push_str(&format!("hide_taskbar={}\r\n", b(self.hide_taskbar)));
        s.push_str("# Tray icons (notification area) in the menu bar while the taskbar is hidden.\r\n");
        s.push_str("# tray_pin = shown in the menu bar (in order), tray_hide = kept in the overflow menu\r\n");
        s.push_str(&format!("tray_host={}\r\n", b(self.tray_host)));
        for p in &self.tray_pins {
            s.push_str(&format!("tray_pin={p}\r\n"));
        }
        for p in &self.tray_hidden {
            s.push_str(&format!("tray_hide={p}\r\n"));
        }
        let mode = match self.dock_mode {
            DockMode::Smart => "smart",
            DockMode::Always => "always",
            DockMode::AutoHide => "autohide",
        };
        s.push_str("# Dock mode: smart = slides away only while the active window overlaps it\r\n");
        s.push_str("#            always = always visible, maximized windows stop above it\r\n");
        s.push_str("#            autohide = hidden until the pointer touches the bottom edge\r\n");
        s.push_str(&format!("dock_mode={mode}\r\n"));
        s.push_str("# Pointer dwell at the bottom edge before a hidden dock slides up (ms)\r\n");
        s.push_str(&format!("reveal_delay_ms={}\r\n", self.reveal_delay_ms));
        s.push_str("# Genie effect when minimizing to / restoring from the dock\r\n");
        s.push_str(&format!("genie={}\r\n", b(self.genie)));
        s.push_str("# Live window previews when hovering a running app\r\n");
        s.push_str(&format!("window_previews={}\r\n", b(self.window_previews)));
        s.push_str("# Liquid edge: the dock's rim refracts the wallpaper while no window is under the dock\r\n");
        s.push_str(&format!("dock_lens={}\r\n", b(self.dock_lens)));
        s.push_str("# Liquid Glass: the glass refracts a live copy of what is behind it (off = DWM blur)\r\n");
        s.push_str(&format!("liquid_glass={}\r\n", b(self.liquid_glass)));
        s.push_str("# Most frames per second the liquid glass follows moving content behind it (15-60)\r\n");
        s.push_str(&format!("liquid_fps={}\r\n\r\n", self.liquid_fps));
        s.push_str("# Minutes a second screen (not the primary) may go unused before it turns black; 0 = never\r\n");
        s.push_str(&format!("screen_off_min={}\r\n\r\n", self.screen_off_min));
        s.push_str("# Desktop widgets (small, like macOS): on the desktop, under every window.\r\n");
        s.push_str("# widget = clock | calendar | month | batteries, then monitor (0 = primary), column from the\r\n");
        s.push_str("# right edge, row from the top. Drag a widget to move it; Settings > Widgets adds and removes.\r\n");
        s.push_str(&format!("widgets={}\r\n", b(self.widgets)));
        for w in &self.widget_items {
            s.push_str(&format!("widget={},{},{},{}\r\n", w.kind.key(), w.mon, w.col, w.row));
        }
        if self.widget_items.is_empty() {
            // An empty list stays empty (without any widget= line the defaults would come back).
            s.push_str("widget=\r\n");
        }
        s.push_str("\r\n");
        s.push_str("# Animation FPS cap (only while something moves; idle = 0 FPS). 0 = the display's refresh rate\r\n");
        s.push_str(&format!("max_fps={}\r\n", self.max_fps));
        s.push_str("# EcoQoS: Windows runs Aroot on E-cores in power-saving mode, leaving P-cores free for games\r\n");
        s.push_str(&format!("eco_mode={}\r\n\r\n", b(self.eco_mode)));
        s.push_str("# Game list: while one is in the foreground, the dock and menu bar are hidden completely\r\n");
        s.push_str("# and Aroot NEVER opens a handle to these processes (anti-cheat safe).\r\n");
        s.push_str("# Other fullscreen games/apps are detected automatically without being listed.\r\n");
        for g in &self.games {
            s.push_str(&format!("game={g}\r\n"));
        }
        if self.games.is_empty() {
            // An empty list stays empty (without any game= line the defaults would come back).
            s.push_str("game=\r\n");
        }
        s.push_str("\r\n# Icons pinned to the dock (in order). A .exe path, a .lnk, or aumid:<AppUserModelID>\r\n");
        for p in &self.pins {
            s.push_str(&format!("pin={p}\r\n"));
        }
        s
    }

    pub fn is_game(&self, exe_name_lower: &str) -> bool {
        self.games.iter().any(|g| g == exe_name_lower)
    }

    /// config.ini existed but could not be read: these are defaults, not the user's settings.
    pub fn is_unreadable(&self) -> bool {
        self.unreadable
    }

    /// Must aroot keep its hands off this process (no OpenProcess)? Listed games, and every
    /// process while the game list is unknown (config.ini unreadable): user-added games would
    /// otherwise be missing and get a handle opened (anti-cheat promise).
    pub fn protect(&self, exe_name_lower: &str) -> bool {
        self.unreadable || self.is_game(exe_name_lower)
    }
}

/// Write to a temp file in the same folder, then rename over the target, so a crash or full
/// disk never leaves a truncated config.ini behind.
pub(crate) fn write_atomic(p: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut name = p.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".aroot-tmp");
    let tmp = p.with_file_name(name);
    let r = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        // MoveFileExW(MOVEFILE_REPLACE_EXISTING) under the hood.
        std::fs::rename(&tmp, p)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// Initial pins: File Explorer, then the shortcuts pinned to the Windows taskbar, then Settings.
fn default_pins() -> Vec<String> {
    let mut pins = Vec::new();
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    pins.push(format!("{windir}\\explorer.exe"));
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let folder = PathBuf::from(appdata).join("Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar");
        if let Ok(rd) = std::fs::read_dir(folder) {
            let mut lnks: Vec<PathBuf> = rd
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().map(|x| x.eq_ignore_ascii_case("lnk")).unwrap_or(false))
                .collect();
            lnks.sort();
            for l in lnks {
                let stem = l.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
                if stem.contains("file explorer") || stem == "explorer" {
                    continue;
                }
                pins.push(l.to_string_lossy().into_owned());
            }
        }
    }
    pins.push("aumid:windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel".into());
    pins
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_game_list_survives_a_round_trip() {
        let c = Config { games: Vec::new(), ..Config::default() };
        let text = c.render();
        assert!(text.contains("\r\ngame=\r\n"));
        let (back, migrated) = Config::parse(&text);
        assert!(back.games.is_empty(), "defaults came back: {:?}", back.games);
        assert!(!migrated);
        // And it stays empty (no empty name, no defaults) over a second round.
        assert_eq!(Config::parse(&back.render()).0.games, Vec::<String>::new());
    }

    #[test]
    fn widgets_round_trip_and_defaults() {
        // A file from before the widgets: on, with the default column.
        let (c, _) = Config::parse(&format!("version={CONFIG_VERSION}\r\nicon_size=50\r\n"));
        assert!(c.widgets);
        assert_eq!(c.widget_items, default_widgets());
        // Removed widgets stay removed; a moved one keeps its cell; a kind counts once.
        let c = Config { widget_items: Vec::new(), ..Config::default() };
        assert!(Config::parse(&c.render()).0.widget_items.is_empty());
        let (c, _) = Config::parse("widgets=off\r\nwidget=month, 1, 2, 3\r\nwidget=month,0,0,0\r\nwidget=nonsense\r\nwidget=clock\r\n");
        assert!(!c.widgets);
        assert_eq!(c.widget_items, vec![DeskItem { kind: DeskKind::Month, mon: 1, col: 2, row: 3 }, DeskItem { kind: DeskKind::Clock, mon: 0, col: 0, row: 0 }]);
        assert_eq!(Config::parse(&c.render()).0.widget_items, c.widget_items);
    }

    #[test]
    fn settings_round_trip() {
        let c = Config {
            icon_size: 60.0,
            theme: Theme::Light,
            accent: Accent::Blue,
            reduce_motion: Tri::On,
            dock_mode: DockMode::AutoHide,
            spotlight_hotkey: "alt+space".into(),
            games: vec!["a.exe".into(), "b.exe".into()],
            pins: vec!["C:\\x\\y.exe".into(), "aumid:app!id".into()],
            tray_pins: vec!["x.exe#1".into()],
            tray_hidden: vec!["y.exe#2".into()],
            ..Config::default()
        };
        let text = c.render();
        let (back, migrated) = Config::parse(&text);
        assert!(!migrated);
        assert_eq!(back.render(), text);
        assert_eq!(back.games, c.games);
        assert_eq!(back.spotlight_hotkey, "alt+space"); // no migration at the current version
    }

    #[test]
    fn missing_game_lines_mean_defaults_and_old_versions_migrate() {
        let (c, migrated) = Config::parse(&format!("version={CONFIG_VERSION}\r\nicon_size=50\r\n"));
        assert_eq!(c.games.len(), DEFAULT_GAMES.len());
        assert!(!migrated);
        let (c, migrated) = Config::parse("version=7\r\nspotlight_hotkey=alt+space\r\n");
        assert!(migrated);
        assert_eq!(c.spotlight_hotkey, "ctrl+space");
    }
}
