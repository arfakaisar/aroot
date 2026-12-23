//! Configuration in %APPDATA%\aroot\config.ini (simple key=value format, no dependencies).

use std::path::{Path, PathBuf};

use crate::system::topology;
use crate::util::log;

mod deskopt; // a desktop widget's own options
pub use deskopt::{hundredths, round_place, DeskOpt, TempUnit};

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
    /// "Multicolour": the Windows accent, macOS blue while Windows still has its factory blue.
    Auto,
    System,
    Blue,
    Purple,
    Pink,
    Red,
    Orange,
    Yellow,
    Green,
    Graphite,
}

impl Accent {
    /// The Appearance swatches in order (macOS: Multicolour, then the colours).
    pub const SWATCHES: [Accent; 9] =
        [Accent::Auto, Accent::Blue, Accent::Purple, Accent::Pink, Accent::Red, Accent::Orange, Accent::Yellow, Accent::Green, Accent::Graphite];

    pub fn name(self) -> &'static str {
        match self {
            Accent::Auto => "auto",
            Accent::System => "system",
            Accent::Blue => "blue",
            Accent::Purple => "purple",
            Accent::Pink => "pink",
            Accent::Red => "red",
            Accent::Orange => "orange",
            Accent::Yellow => "yellow",
            Accent::Green => "green",
            Accent::Graphite => "graphite",
        }
    }

    pub fn parse(v: &str) -> Accent {
        let v = v.to_ascii_lowercase();
        [Accent::System, Accent::Blue, Accent::Purple, Accent::Pink, Accent::Red, Accent::Orange, Accent::Yellow, Accent::Green, Accent::Graphite]
            .into_iter()
            .find(|a| a.name() == v)
            .unwrap_or(Accent::Auto)
    }
}

/// Settings > Appearance > macOS look: what Apply sets Windows' own appearance to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LookTheme {
    Keep,
    Light,
    Dark,
}

/// Settings > Appearance > Windows (ADR-021): the edge drawn around other apps' windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WinBorder {
    /// A thin neutral line like a macOS window edge (light and dark variants).
    Hairline,
    /// No border line at all.
    None,
    /// Windows' own border (not touched).
    Default,
}

impl WinBorder {
    pub const ALL: [WinBorder; 3] = [WinBorder::Hairline, WinBorder::None, WinBorder::Default];

    pub fn key(self) -> &'static str {
        match self {
            WinBorder::Hairline => "hairline",
            WinBorder::None => "none",
            WinBorder::Default => "default",
        }
    }
}

/// Settings > Appearance > Windows (ADR-021): the system backdrop asked for behind other apps'
/// windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WinBackdrop {
    /// Not touched.
    Off,
    Mica,
    Acrylic,
}

impl WinBackdrop {
    pub const ALL: [WinBackdrop; 3] = [WinBackdrop::Off, WinBackdrop::Mica, WinBackdrop::Acrylic];

    pub fn key(self) -> &'static str {
        match self {
            WinBackdrop::Off => "off",
            WinBackdrop::Mica => "mica",
            WinBackdrop::Acrylic => "acrylic",
        }
    }
}

/// auto / on / off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tri {
    Auto,
    On,
    Off,
}

/// A desktop widget (`ui/desk`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeskKind {
    Clock,
    /// Day, date and the next date from the workflow's dates note ("Up Next").
    Calendar,
    /// The month grid.
    Month,
    Batteries,
    /// The media session's artwork, title and transport buttons.
    NowPlaying,
    /// The weather in a city the user chose (ADR-034: nothing is asked for before that).
    Weather,
    /// The open tasks of a Markdown note the user chose.
    Reminders,
}

impl DeskKind {
    pub const ALL: [DeskKind; 7] = [DeskKind::Clock, DeskKind::Calendar, DeskKind::Month, DeskKind::Batteries, DeskKind::NowPlaying, DeskKind::Weather, DeskKind::Reminders];

    /// The name in config.ini.
    pub fn key(self) -> &'static str {
        match self {
            DeskKind::Clock => "clock",
            DeskKind::Calendar => "calendar",
            DeskKind::Month => "month",
            DeskKind::Batteries => "batteries",
            DeskKind::NowPlaying => "nowplaying",
            DeskKind::Weather => "weather",
            DeskKind::Reminders => "reminders",
        }
    }

    /// The sizes it comes in, smallest first (only those with a layout of their own).
    pub fn sizes(self) -> &'static [DeskSize] {
        match self {
            DeskKind::Calendar => &[DeskSize::Small, DeskSize::Medium, DeskSize::Large, DeskSize::XLarge],
            DeskKind::Batteries | DeskKind::Weather | DeskKind::Reminders => &[DeskSize::Small, DeskSize::Medium, DeskSize::Large],
            DeskKind::Month => &[DeskSize::Small, DeskSize::Large, DeskSize::XLarge],
            DeskKind::NowPlaying => &[DeskSize::Small, DeskSize::Medium],
            DeskKind::Clock => &[DeskSize::Small],
        }
    }

    /// It has options of its own (Edit Widget…).
    pub fn has_options(self) -> bool {
        !matches!(self, DeskKind::Batteries | DeskKind::NowPlaying)
    }

    /// The name people see (menus, Settings).
    pub fn title(self) -> &'static str {
        match self {
            DeskKind::Clock => "Clock",
            DeskKind::Calendar => "Calendar",
            DeskKind::Month => "Month",
            DeskKind::Batteries => "Batteries",
            DeskKind::NowPlaying => "Now Playing",
            DeskKind::Weather => "Weather",
            DeskKind::Reminders => "Reminders",
        }
    }
}

/// A widget's size: small (one cell), medium (two cells side by side, 2:1), large (2 x 2) or
/// extra large (4 x 2).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum DeskSize {
    #[default]
    Small,
    Medium,
    Large,
    XLarge,
}

impl DeskSize {
    pub const ALL: [DeskSize; 4] = [DeskSize::Small, DeskSize::Medium, DeskSize::Large, DeskSize::XLarge];

    /// Grid cells it covers: across, down.
    pub fn span(self) -> (i32, i32) {
        match self {
            DeskSize::Small => (1, 1),
            DeskSize::Medium => (2, 1),
            DeskSize::Large => (2, 2),
            DeskSize::XLarge => (4, 2),
        }
    }

    /// The name in config.ini.
    pub fn key(self) -> &'static str {
        match self {
            DeskSize::Small => "small",
            DeskSize::Medium => "medium",
            DeskSize::Large => "large",
            DeskSize::XLarge => "xlarge",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            DeskSize::Small => "Small",
            DeskSize::Medium => "Medium",
            DeskSize::Large => "Large",
            DeskSize::XLarge => "Extra Large",
        }
    }
}

/// How the desktop widgets look while the desktop is in front (macOS 27 "Icon & widget style").
/// Behind an app every style dims to the wallpaper-tinted look.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WidgetStyle {
    /// Full colour on a light plate (a dark one in Dark mode).
    Default,
    /// The dark plate, in Light mode too.
    Dark,
    /// See-through glass, white content.
    Clear,
    /// A plate in the wallpaper's colour, content tinted to match.
    Tinted,
}

impl WidgetStyle {
    pub const ALL: [WidgetStyle; 4] = [WidgetStyle::Default, WidgetStyle::Dark, WidgetStyle::Clear, WidgetStyle::Tinted];

    /// The name in config.ini.
    pub fn key(self) -> &'static str {
        match self {
            WidgetStyle::Default => "default",
            WidgetStyle::Dark => "dark",
            WidgetStyle::Clear => "clear",
            WidgetStyle::Tinted => "tinted",
        }
    }
}

/// When the desktop widgets step back to the dimmed look (macOS: "Dim widgets on desktop").
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum WidgetDim {
    /// While an app is in front of the desktop.
    #[default]
    Auto,
    Always,
    Never,
}

impl WidgetDim {
    pub const ALL: [WidgetDim; 3] = [WidgetDim::Auto, WidgetDim::Always, WidgetDim::Never];

    /// The name in config.ini.
    pub fn key(self) -> &'static str {
        match self {
            WidgetDim::Auto => "auto",
            WidgetDim::Always => "always",
            WidgetDim::Never => "never",
        }
    }
}

/// Widgets on the desktop at most (each one has two windows).
pub const WIDGETS_MAX: usize = 40;

/// One widget on the desktop: its kind, its grid cell, its size and its options. `mon` 0 = the
/// primary monitor; columns count from the right edge, rows from the top (under the menu bar),
/// like macOS fills the desktop. A wider widget's cell is its top right one.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DeskItem {
    pub kind: DeskKind,
    pub mon: u8,
    pub col: u16,
    pub row: u16,
    pub size: DeskSize,
    pub opt: DeskOpt,
    pub tag: DeskTag,
}

/// What a `DeskItem` carries along; it doesn't count when two are compared.
#[derive(Clone, Debug)]
pub struct DeskTag {
    /// Tells it from every other one while Aroot runs (its place in the list can change).
    id: u32,
    /// The line it was read from ("" = none).
    line: String,
}

impl DeskTag {
    fn new(line: &str) -> DeskTag {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        DeskTag { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), line: line.into() }
    }
}

impl PartialEq for DeskTag {
    fn eq(&self, _: &DeskTag) -> bool {
        true
    }
}

impl Eq for DeskTag {}

impl DeskItem {
    /// A widget with nothing chosen yet.
    pub fn new(kind: DeskKind, mon: u8, col: u16, row: u16, size: DeskSize) -> DeskItem {
        DeskItem { kind, mon, col, row, size, opt: DeskOpt::default(), tag: DeskTag::new("") }
    }

    pub fn id(&self) -> u32 {
        self.tag.id
    }

    /// "clock,0,0,1" or "batteries,0,0,2,medium": kind, monitor, column, row (missing numbers
    /// = 0), then the size if it is not small (one the kind does not come in = the next smaller)
    /// and the widget's options (`DeskOpt`).
    fn parse(v: &str) -> Option<DeskItem> {
        // The options are the rest of the line: a path in them may have commas.
        let mut parts = v.splitn(6, ',').map(str::trim);
        let name = parts.next()?.to_ascii_lowercase();
        let kind = DeskKind::ALL.into_iter().find(|k| k.key() == name)?;
        let mut n = || parts.next().and_then(|p| p.parse::<u16>().ok()).unwrap_or(0).min(63);
        let (mon, col, row) = (n() as u8, n(), n());
        let want = parts.next().and_then(|p| DeskSize::ALL.into_iter().find(|s| s.key().eq_ignore_ascii_case(p))).unwrap_or_default();
        let size = kind.sizes().iter().copied().rfind(|s| *s <= want).unwrap_or_default();
        let opt = parts.next().map(|p| DeskOpt::parse(kind, p)).unwrap_or_default();
        Some(DeskItem { kind, mon, col, row, size, opt, tag: DeskTag::new(v) })
    }

    /// The config.ini value (`parse` reads it back). What wasn't changed since it was read stays
    /// as it was written, also where this version didn't understand it (a typo, a newer size or
    /// option).
    fn render(&self) -> String {
        let line = self.tag.line.as_str();
        let old: Vec<&str> = if line.is_empty() { Vec::new() } else { line.splitn(6, ',').collect() };
        let same = DeskItem::parse(line).map_or([false; 6], |w| [true, w.mon == self.mon, w.col == self.col, w.row == self.row, w.size == self.size, w.opt == self.opt]);
        let mut opt = self.opt.render(self.kind);
        for o in old.get(5).into_iter().flat_map(|o| DeskOpt::unknown(self.kind, o)) {
            opt = if opt.is_empty() { o.to_string() } else { format!("{opt}|{o}") };
        }
        let new = [self.kind.key().to_string(), self.mon.to_string(), self.col.to_string(), self.row.to_string(), self.size.key().to_string(), opt];
        let mut f: Vec<String> = new.into_iter().enumerate().map(|(i, n)| old.get(i).filter(|_| same[i]).map_or(n, |o| o.to_string())).collect();
        // No options and the usual size say nothing (unless the line had them).
        if f[5].is_empty() && !(same[5] && old.len() == 6) {
            f.pop();
            if self.size == DeskSize::Small && old.get(4).is_none_or(|_| !same[4]) {
                f.pop();
            }
        }
        f.join(",")
    }
}

/// Which displays have a menu bar (`menubar_displays`, ADR-028): the main one, or every display
/// (macOS with "Displays have separate Spaces").
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BarDisplays {
    #[default]
    Main,
    All,
}

impl BarDisplays {
    pub fn parse(v: &str) -> Option<BarDisplays> {
        match v.trim().to_ascii_lowercase().as_str() {
            "main" | "primary" => Some(BarDisplays::Main),
            "all" => Some(BarDisplays::All),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            BarDisplays::Main => "main",
            BarDisplays::All => "all",
        }
    }
}

/// Which display the Dock is on (`dock_display`, ADR-036).
#[derive(Clone, Debug, PartialEq, Default)]
pub enum DockDisplay {
    /// The one it was last called to from its bottom edge, until called to another (macOS).
    #[default]
    Follow,
    /// The main display, and only there.
    Main,
    /// This one by its id (`system::topology`), and only there; not connected = the main one.
    Id(String),
}

impl DockDisplay {
    fn parse(v: &str) -> DockDisplay {
        match v.trim().to_ascii_lowercase().as_str() {
            "" | "follow" => DockDisplay::Follow,
            "main" | "primary" => DockDisplay::Main,
            _ => DockDisplay::Id(topology::clean(v)),
        }
    }

    fn text(&self) -> &str {
        match self {
            DockDisplay::Follow => "follow",
            DockDisplay::Main => "main",
            DockDisplay::Id(id) => id,
        }
    }
}

/// Which display the widgets are on (`widgets_display`): the main display (macOS, the
/// default), every display (each widget's `mon` index: 0 = main, then the others), or one
/// display by its id (`system::topology`; not connected = the main display).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum WidgetsDisplay {
    #[default]
    Main,
    All,
    Id(String),
}

impl WidgetsDisplay {
    pub fn parse(v: &str) -> WidgetsDisplay {
        let v = v.trim();
        if v.is_empty() || v.eq_ignore_ascii_case("main") || v.eq_ignore_ascii_case("primary") {
            WidgetsDisplay::Main
        } else if v.eq_ignore_ascii_case("all") {
            WidgetsDisplay::All
        } else {
            WidgetsDisplay::Id(topology::clean(v))
        }
    }

    pub fn key(&self) -> &str {
        match self {
            WidgetsDisplay::Main => "main",
            WidgetsDisplay::All => "all",
            WidgetsDisplay::Id(id) => id,
        }
    }
}

/// Clock, Calendar and Batteries in a column at the top right of the primary monitor.
pub fn default_widgets() -> Vec<DeskItem> {
    [DeskKind::Clock, DeskKind::Calendar, DeskKind::Batteries].into_iter().enumerate().map(|(i, kind)| DeskItem::new(kind, 0, 0, i as u16, DeskSize::Small)).collect()
}

#[derive(Clone, Debug)]
pub struct Config {
    pub icon_size: f32,
    pub magnification: f32,
    pub squircle_icons: bool,
    /// How app icons look on their tiles (macOS 26/27 icon style): Dock, Spotlight, switcher.
    pub icon_style: WidgetStyle,
    pub menubar: bool,
    pub menubar_height: f32,
    pub menubar_glass: bool,
    /// Unibody menu bar: takes the top-edge colour of a maximized or snapped window under it.
    pub menubar_match: bool,
    /// Which displays have a menu bar.
    pub menubar_displays: BarDisplays,
    /// The menu bar's status items, left to right (`ui/barorder.rs`; empty = the default order).
    pub extras_order: Vec<String>,
    /// Control Center's modules, in order (`ui/panel/modules.rs`; empty = the default ones).
    pub control_center: Vec<String>,
    pub hide_taskbar: bool,
    pub dock_mode: DockMode,
    /// The display the Dock is on (`dock_display`, ADR-036).
    pub dock_display: DockDisplay,
    /// `follow`: the display the Dock was last called to (a device name; None = the main one).
    pub dock_last: Option<String>,
    /// Pointer dwell at the bottom edge before a hidden dock slides up (ms).
    pub reveal_delay_ms: u32,
    /// Genie effect when minimizing into / restoring from the dock.
    pub genie: bool,
    /// Live window previews when hovering a running app.
    pub window_previews: bool,
    /// Dock menus, stacks and window previews pour out of the Dock's glass and flow back into it
    /// (ADR-048; Liquid Glass only).
    pub glass_pour: bool,
    /// Coloured edge: the glass splits the light in its rim like a prism (ADR-050; Liquid Glass
    /// only). Apple's glass doesn't, so it is off until asked for.
    pub glass_prism: bool,
    /// Badges and progress bars on Dock icons, from what apps send the Windows taskbar
    /// (ADR-027; needs the tray host).
    pub dock_badges: bool,
    /// Experiment (ADR-049): Windows' compositor moves the Dock's icons instead of our drawing.
    /// Needs `liquid_glass` (its Direct3D device); software drawing otherwise.
    pub dock_compositor: bool,
    /// Liquid edge on the dock: a refracted band baked from the wallpaper (CPU, on events
    /// only), shown while nothing but the wallpaper is under the dock.
    pub dock_lens: bool,
    /// Liquid Glass: the glass refracts and lightly blurs a live copy of what is behind it
    /// (screen capture + a small shader; off = DWM's blurred glass).
    pub liquid_glass: bool,
    /// Most frames per second the liquid glass follows moving content behind it (15-90, key
    /// `glass_fps`; never more than the monitor's refresh, and on a faster monitor a whole
    /// fraction of its refresh: 165 Hz -> 82.5, 144 -> 72). The old key `liquid_fps` (default
    /// 30, which made the glass stutter next to a 60 fps animated wallpaper) is ignored.
    pub liquid_fps: u32,
    /// Minutes a screen other than the primary may go unused before it turns black (0 = never).
    pub screen_off_min: u32,
    /// The display games are played on, by its id (`system::topology`, ADR-051). None = where they
    /// open.
    pub game_display: Option<String>,
    /// A game filling one display: the menu bar and the Dock move to a free display for as long
    /// as it runs (ADR-026). Off: everything hides (with Spotlight and a visiting Dock on the
    /// free display, ADR-025).
    pub game_other_display: bool,
    /// The game stats panel (FPS, CPU / GPU load and temperature) on that display (ADR-026).
    pub game_stats: bool,
    /// Where the game stats panel was dragged to: its top left from the display's top left
    /// (DIP). None = under the menu bar at the left.
    pub game_stats_at: Option<(f32, f32)>,
    /// Widgets on the desktop (macOS desktop widgets), and which ones where.
    pub widgets: bool,
    pub widget_items: Vec<DeskItem>,
    /// `widget=` lines this version can't read (a typo, a newer kind) or has no room for: written
    /// back as they were.
    pub widget_other: Vec<String>,
    pub widget_style: WidgetStyle,
    pub widget_dim: WidgetDim,
    pub widgets_display: WidgetsDisplay,
    /// The Desktop folders' items on Aroot's desktop (shell and companion mode). Default off: a clean
    /// desktop with widgets only (Arfa's choice, 2026-12-13); Explorer's icons stay hidden.
    pub desktop_icons: bool,
    /// 0.0 = ultra clear, 1.0 = fully tinted (like the macOS Liquid Glass slider).
    pub glass_tint: f32,
    pub theme: Theme,
    /// Highlight colour: `auto` = macOS blue unless the user picked a Windows accent,
    /// `system` = always the Windows accent, `blue` = always macOS blue.
    pub accent: Accent,
    /// Text selection colour (macOS "Highlight colour"): `auto` = from the accent colour, or one
    /// of the swatch colours.
    pub highlight: Accent,
    /// Aroot's own text: `font = inter` (bundled Inter, the open stand-in for SF Pro; default)
    /// or `segoe` (Segoe UI Variable). Needs a restart (Settings does it).
    pub font_inter: bool,
    /// Third-party tray icons in the menu bar as template (single-colour) images in the bar's
    /// text colour, like macOS menu bar extras. Off: only icons that are single-colour already.
    pub tray_monochrome: bool,
    /// A capsule in the menu bar while a timer runs, music plays or headphones connect (ADR-046).
    pub live_capsule: bool,
    /// Music in that capsule.
    pub live_music: bool,
    /// Reduce Motion (HIG): `auto` follows Windows "Animation effects", `on`/`off` force it.
    pub reduce_motion: Tri,
    /// macOS look (ADR-020), used only when Apply is pressed: Windows' light/dark, the accent,
    /// Aroot's pointers and wallpaper.
    pub look_theme: LookTheme,
    pub look_accent: bool,
    pub look_cursors: bool,
    pub look_wallpaper: bool,
    /// Window style (ADR-021): other apps' windows get macOS-like corners, title bars, border
    /// and backdrop through DWM attributes. Off by default.
    pub window_style: bool,
    pub window_corners: bool,
    /// Title bars follow Windows' app mode: neutral light, or dark (never the accent).
    pub window_titlebars: bool,
    pub window_border: WinBorder,
    pub window_backdrop: WinBackdrop,
    /// Traffic lights (ADR-024): close / minimize / zoom as macOS lights drawn by Aroot in place of
    /// each window's own caption buttons (top right), on a patch coloured and shaped like its title
    /// bar. On by default; games and full-screen windows never get them.
    pub traffic_lights: bool,
    /// Lights also on windows that draw their own title bar (browsers, Electron, WinUI, Explorer,
    /// Terminal), over their own caption buttons.
    pub traffic_lights_selfdrawn: bool,
    pub eco_mode: bool,
    pub battery_percent: bool,
    pub max_fps: u32,
    pub logo_image: String,
    /// Global shortcut that opens Spotlight (default `ctrl+space`; `alt+space`, ...; empty or `off` = none).
    pub spotlight_hotkey: String,
    /// Global shortcut that opens Mission Control (default `ctrl+up`, like macOS; `off` = none).
    pub mission_hotkey: String,
    /// The app switcher's trigger: `auto` (default: Alt+Tab where Windows lets Aroot have it,
    /// else Alt+`), a chord like alt+tab, alt+`, ctrl+alt+tab, or off.
    pub switcher_hotkey: String,
    /// "Take over Windows" (ADR-023): Explorer leaves Aroot the Win+ letters it reimplements
    /// (`shell::takeover`, HKCU `DisabledHotkeys`, backed up and restored exactly). Needs one
    /// sign-out each way. Default off.
    pub takeover: bool,
    /// Part of "Take over Windows": the per-user policy `DisableControlCenter=1` removes Windows'
    /// Quick Settings so Win+A can open Aroot's Control Center. Default off: on build 26300 the
    /// policy removes Quick Settings but Explorer keeps Win+A registered, so the key did nothing.
    pub takeover_quick_settings: bool,
    /// Part of "Take over Windows": `DisableNotificationCenter=1` removes Windows' Notification
    /// Center (and calendar flyout) so Win+N opens Aroot's. Default off; never written while
    /// `notify_takeover` is on (Windows may stop keeping the toasts it reads).
    pub takeover_notification_center: bool,
    /// The lone Win key opens Spotlight (`RegisterHotKey(MOD_WIN, VK_LWIN)`) next to Explorer.
    /// Experimental: whether Start still opens as well is being tested. Default off.
    pub win_key_spotlight: bool,
    /// Exe names (lowercase). These processes are never opened, and while one is
    /// in the foreground the dock and menu bar are hidden completely.
    pub games: Vec<String>,
    pub pins: Vec<String>,
    /// Host the notification area (tray icons) in the menu bar (ADR-009). Only while the
    /// Windows taskbar is hidden.
    pub tray_host: bool,
    /// Show tray apps' notifications (balloons) as Aroot banners instead of Windows toasts.
    /// Shell mode always does (Explorer shows none); this only matters next to Explorer.
    pub tray_banners: bool,
    /// Notification takeover (ADR-023): every app's notifications as Aroot banners and in
    /// Aroot's Notification Center, Windows' own banners off (`system::toasts`). Off by default:
    /// turning it on registers Aroot's package identity and asks Windows for notification access.
    pub notify_takeover: bool,
    /// Tray icons shown in the menu bar, in order ("exe#uid" or "exe#{guid}").
    pub tray_pins: Vec<String>,
    /// Tray icons the user took out of the menu bar although Windows shows them.
    pub tray_hidden: Vec<String>,
    /// config.ini exists but could not be read: never overwrite it with these defaults.
    unreadable: bool,
    /// There was no config.ini: a new user (never written; the welcome window asks).
    new_user: bool,
}

/// v4: games added to DEFAULT_GAMES are merged into existing lists.
/// v5: menu bar 26 -> 24 DIP (Apple HIG), if it still had the old default.
/// v6: the Downloads folder joined the Dock as a stack; v7: taken out again (Arfa doesn't want it).
/// v8: Spotlight's shortcut alt+space -> ctrl+space (it replaces PowerToys Command Palette).
const CONFIG_VERSION: u32 = 9;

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
    #[cfg(test)]
    return DIR
        .get_or_init(|| {
            // Next to the test program: tests never write into the user's settings or log.
            let d = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join("test-data"))).unwrap_or_else(|| PathBuf::from("test-data"));
            let _ = std::fs::create_dir_all(&d);
            d
        })
        .clone();
    #[cfg(not(test))]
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
#[cfg_attr(test, allow(dead_code))] // `dir` is another folder in tests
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
            icon_size: 54.0,
            magnification: 1.75,
            squircle_icons: true,
            icon_style: WidgetStyle::Default,
            menubar: true,
            menubar_height: 24.0,
            menubar_glass: false,
            menubar_match: true,
            menubar_displays: BarDisplays::Main,
            extras_order: Vec::new(),
            control_center: Vec::new(),
            hide_taskbar: true,
            dock_mode: DockMode::Smart,
            dock_display: DockDisplay::Follow,
            dock_last: None,
            reveal_delay_ms: 120,
            genie: true,
            window_previews: true,
            glass_pour: true,
            glass_prism: false,
            dock_badges: false,
            dock_compositor: false,
            dock_lens: true,
            liquid_glass: true,
            liquid_fps: 90,
            screen_off_min: 5,
            game_display: None,
            game_other_display: true,
            game_stats: true,
            game_stats_at: None,
            widgets: true,
            widget_items: default_widgets(),
            widget_other: Vec::new(),
            widget_style: WidgetStyle::Default,
            widget_dim: WidgetDim::Auto,
            widgets_display: WidgetsDisplay::Main,
            desktop_icons: false,
            glass_tint: 0.25,
            theme: Theme::Auto,
            accent: Accent::Auto,
            highlight: Accent::Auto,
            font_inter: true,
            tray_monochrome: true,
            live_capsule: true,
            live_music: true,
            reduce_motion: Tri::Auto,
            look_theme: LookTheme::Keep,
            look_accent: true,
            look_cursors: true,
            look_wallpaper: true,
            window_style: false,
            window_corners: true,
            window_titlebars: true,
            window_border: WinBorder::Hairline,
            window_backdrop: WinBackdrop::Off,
            traffic_lights: true,
            traffic_lights_selfdrawn: true,
            eco_mode: true,
            battery_percent: true,
            max_fps: 0,
            logo_image: String::new(),
            spotlight_hotkey: "ctrl+space".into(),
            mission_hotkey: crate::ui::mission::DEFAULT_HOTKEY.into(),
            switcher_hotkey: crate::ui::switcher::DEFAULT_HOTKEY.into(),
            takeover: false,
            takeover_quick_settings: false,
            takeover_notification_center: false,
            win_key_spotlight: false,
            games: DEFAULT_GAMES.iter().map(|s| s.to_lowercase()).collect(),
            pins: Vec::new(),
            tray_host: true,
            tray_banners: false,
            notify_takeover: false,
            tray_pins: Vec::new(),
            tray_hidden: Vec::new(),
            unreadable: false,
            new_user: false,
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

/// What the running settings and config.ini last had in common (as `render` writes it), and what
/// the file said when an edit in it was last seen.
static AGREED: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

fn is_blank(text: &str) -> bool {
    text.chars().all(|c| c.is_whitespace() || c == '\u{feff}')
}

/// `mine` with what was edited in the file since `base` (all three as `render` writes them). A key
/// that changed in both is `mine`'s: that change came last.
fn merge(base: &str, mine: &str, theirs: &str) -> Config {
    type Keys<'a> = std::collections::BTreeMap<&'a str, Vec<&'a str>>;
    fn keys(text: &str) -> Keys<'_> {
        let mut m = Keys::new();
        for l in text.lines().filter(|l| !l.starts_with('#')) {
            if let Some((k, _)) = l.split_once('=') {
                m.entry(k).or_default().push(l);
            }
        }
        m
    }
    let (base, mine, theirs) = (keys(base), keys(mine), keys(theirs));
    let all: std::collections::BTreeSet<&str> = mine.keys().chain(theirs.keys()).copied().collect();
    let lines: Vec<&str> = all.into_iter().flat_map(|k| if mine.get(k) == base.get(k) { theirs.get(k) } else { mine.get(k) }).flatten().copied().collect();
    Config::parse(&lines.join("\r\n")).0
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
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Config { new_user: true, ..Config::fresh() },
            Err(e) => {
                log(&format!("cannot read {}: {e}; using defaults and leaving the file untouched", p.display()));
                return Config { pins: default_pins(), unreadable: true, ..Config::default() };
            }
        };
        let text = decode(&bytes);
        if is_blank(&text) {
            return Config::fresh();
        }
        let (c, migrated) = Config::parse(&text);
        let read = c.render();
        *AGREED.lock().unwrap_or_else(|e| e.into_inner()) = Some((read.clone(), read));
        // Written back only after a version migration: a file the user edited (own comments,
        // order, keys of a newer build) is left as it is otherwise.
        if migrated {
            c.save();
        }
        c
    }

    /// The games list on disk, only read (any thread). None = the file can't be read.
    pub fn read_games() -> Option<Vec<String>> {
        match read_with_retry(&path()) {
            Ok(b) => Some(Config::parse(&decode(&b)).0.games),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Config::default().games),
            Err(_) => None,
        }
    }

    /// Settings from config.ini's text. true = an older version was migrated (save it).
    fn parse(text: &str) -> (Config, bool) {
        let mut c = Config::default();
        let mut games = Vec::new();
        let mut saw_game = false;
        let mut widget_items = Vec::new();
        let mut saw_widget = false;
        let mut saw_display = false;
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
                "icon_style" => c.icon_style = WidgetStyle::ALL.into_iter().find(|w| w.key().eq_ignore_ascii_case(v.trim())).unwrap_or(c.icon_style),
                "menubar" => c.menubar = parse_bool(v).unwrap_or(c.menubar),
                "menubar_height" => c.menubar_height = f(c.menubar_height, 20.0, 48.0),
                "menubar_glass" => c.menubar_glass = parse_bool(v).unwrap_or(c.menubar_glass),
                "menubar_match" => c.menubar_match = parse_bool(v).unwrap_or(c.menubar_match),
                "extras_order" => c.extras_order = v.split(',').map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty()).collect(),
                "control_center" => c.control_center = v.split(',').map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty()).collect(),
                "menubar_displays" => c.menubar_displays = BarDisplays::parse(v).unwrap_or(c.menubar_displays),
                "hide_taskbar" => c.hide_taskbar = parse_bool(v).unwrap_or(c.hide_taskbar),
                "dock_display" => c.dock_display = DockDisplay::parse(v),
                "dock_last" => c.dock_last = Some(topology::clean(v)).filter(|v| !v.is_empty() && v != "MAIN"),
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
                "glass_pour" => c.glass_pour = parse_bool(v).unwrap_or(c.glass_pour),
                "glass_prism" => c.glass_prism = parse_bool(v).unwrap_or(c.glass_prism),
                "dock_badges" => c.dock_badges = parse_bool(v).unwrap_or(c.dock_badges),
                "dock_compositor" => c.dock_compositor = parse_bool(v).unwrap_or(c.dock_compositor),
                "dock_lens" => c.dock_lens = parse_bool(v).unwrap_or(c.dock_lens),
                "liquid_glass" => c.liquid_glass = parse_bool(v).unwrap_or(c.liquid_glass),
                "glass_fps" => c.liquid_fps = v.trim().parse::<u32>().map(|x| x.clamp(15, 90)).unwrap_or(c.liquid_fps),
                "screen_off_min" => c.screen_off_min = v.trim().parse::<u32>().map(|x| x.min(240)).unwrap_or(c.screen_off_min),
                "game_display" => c.game_display = Some(topology::clean(v)).filter(|v| !v.is_empty() && v != "ANY"),
                "game_other_display" => c.game_other_display = parse_bool(v).unwrap_or(c.game_other_display),
                "game_stats" => c.game_stats = parse_bool(v).unwrap_or(c.game_stats),
                "game_stats_at" => {
                    let mut it = v.split(',').map(|n| n.trim().parse::<f32>());
                    c.game_stats_at = match (it.next(), it.next()) {
                        (Some(Ok(x)), Some(Ok(y))) if x.is_finite() && y.is_finite() => Some((x.clamp(0.0, 20000.0), y.clamp(0.0, 20000.0))),
                        _ => None,
                    };
                }
                "glass_tint" => c.glass_tint = f(c.glass_tint, 0.0, 1.0),
                "widgets" => c.widgets = parse_bool(v).unwrap_or(c.widgets),
                "desktop_icons" => c.desktop_icons = parse_bool(v).unwrap_or(c.desktop_icons),
                "widget_style" => c.widget_style = WidgetStyle::ALL.into_iter().find(|w| w.key().eq_ignore_ascii_case(v.trim())).unwrap_or(c.widget_style),
                "widget_dim" => c.widget_dim = WidgetDim::ALL.into_iter().find(|w| w.key().eq_ignore_ascii_case(v.trim())).unwrap_or(c.widget_dim),
                "widgets_display" => {
                    saw_display = true;
                    c.widgets_display = WidgetsDisplay::parse(v);
                }
                "widget" => {
                    saw_widget = true;
                    // Any number of each kind. The same line twice is two widgets (the second one
                    // is shown in the next free place).
                    match DeskItem::parse(v).filter(|_| widget_items.len() < WIDGETS_MAX) {
                        Some(w) => widget_items.push(w),
                        None if !v.is_empty() => c.widget_other.push(v.to_string()),
                        None => {}
                    }
                }
                "eco_mode" => c.eco_mode = parse_bool(v).unwrap_or(c.eco_mode),
                "battery_percent" => c.battery_percent = parse_bool(v).unwrap_or(c.battery_percent),
                // 0 = the display refresh rate. 120 was the old default (judder on 144/165 Hz panels):
                // it means the display rate now as well.
                "max_fps" => c.max_fps = v.parse::<u32>().map(|x| if x == 0 || x == 120 { 0 } else { x.clamp(30, 360) }).unwrap_or(c.max_fps),
                "logo_image" => c.logo_image = v.to_string(),
                "spotlight_hotkey" => c.spotlight_hotkey = v.to_string(),
                "mission_hotkey" => c.mission_hotkey = v.to_string(),
                "switcher_hotkey" => c.switcher_hotkey = v.to_string(),
                "takeover" => c.takeover = parse_bool(v).unwrap_or(c.takeover),
                "takeover_quick_settings" => c.takeover_quick_settings = parse_bool(v).unwrap_or(c.takeover_quick_settings),
                "takeover_notification_center" => c.takeover_notification_center = parse_bool(v).unwrap_or(c.takeover_notification_center),
                "win_key_spotlight" => c.win_key_spotlight = parse_bool(v).unwrap_or(c.win_key_spotlight),
                "theme" => {
                    c.theme = match v.to_ascii_lowercase().as_str() {
                        "dark" => Theme::Dark,
                        "light" => Theme::Light,
                        _ => Theme::Auto,
                    }
                }
                "accent" => c.accent = Accent::parse(v),
                "highlight" => c.highlight = Accent::parse(v),
                "font" => c.font_inter = !v.trim().eq_ignore_ascii_case("segoe"),
                "tray_monochrome" => c.tray_monochrome = parse_bool(v).unwrap_or(c.tray_monochrome),
                "live_capsule" => c.live_capsule = parse_bool(v).unwrap_or(c.live_capsule),
                "live_music" => c.live_music = parse_bool(v).unwrap_or(c.live_music),
                "look_theme" => {
                    c.look_theme = match v.to_ascii_lowercase().as_str() {
                        "light" => LookTheme::Light,
                        "dark" => LookTheme::Dark,
                        _ => LookTheme::Keep,
                    }
                }
                "look_accent" => c.look_accent = parse_bool(v).unwrap_or(c.look_accent),
                "look_cursors" => c.look_cursors = parse_bool(v).unwrap_or(c.look_cursors),
                "look_wallpaper" => c.look_wallpaper = parse_bool(v).unwrap_or(c.look_wallpaper),
                "window_style" => c.window_style = parse_bool(v).unwrap_or(c.window_style),
                "traffic_lights" => c.traffic_lights = parse_bool(v).unwrap_or(c.traffic_lights),
                // Retired (the macOS title bar plate over native captions): ignored.
        "traffic_titlebar" => {}
                "traffic_lights_selfdrawn" => c.traffic_lights_selfdrawn = parse_bool(v).unwrap_or(c.traffic_lights_selfdrawn),
                "window_corners" => c.window_corners = parse_bool(v).unwrap_or(c.window_corners),
                "window_titlebars" => c.window_titlebars = parse_bool(v).unwrap_or(c.window_titlebars),
                "window_border" => {
                    let v = v.to_ascii_lowercase();
                    c.window_border = WinBorder::ALL.into_iter().find(|b| b.key() == v).unwrap_or(c.window_border);
                }
                "window_backdrop" => {
                    let v = v.to_ascii_lowercase();
                    c.window_backdrop = WinBackdrop::ALL.into_iter().find(|b| b.key() == v).unwrap_or(c.window_backdrop);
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
                "tray_banners" => c.tray_banners = parse_bool(v).unwrap_or(c.tray_banners),
                "notify_takeover" => c.notify_takeover = parse_bool(v).unwrap_or(c.notify_takeover),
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
        // A file from before `widgets_display`: the widgets move to the main display once (their
        // cells kept where they fit), as macOS shows them.
        let widgets_moved = !saw_display && c.widget_items.iter().any(|w| w.mon != 0);
        if !saw_display {
            for w in &mut c.widget_items {
                w.mon = 0;
            }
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
        if version < 9 && c.liquid_fps == 60 {
            // The old default capped the glass at 60 Hz: on a 75 Hz display it stepped unevenly
            // next to the content it shows.
            c.liquid_fps = 90;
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
        (c, version < CONFIG_VERSION || widgets_moved)
    }

    /// Write config.ini. What was edited in it since it was read stays, for "Reload Aroot" to
    /// take up.
    pub fn save(&self) {
        if self.unreadable {
            log("config.ini could not be read at startup; not overwriting it (fix it, then Reload Aroot)");
            return;
        }
        let s = self.render();
        let p = path();
        let mut agreed = AGREED.lock().unwrap_or_else(|e| e.into_inner());
        let now = read_with_retry(&p).ok();
        let (mut text, mut seen) = (s.clone(), s.clone());
        if let (Some((base, told)), Some(now)) = (&*agreed, now.as_deref().map(decode).filter(|t| !is_blank(t))) {
            let theirs = Config::parse(&now).0.render();
            if theirs != *base {
                text = merge(base, &s, &theirs).render();
                if theirs != *told {
                    log("config.ini was edited: kept as it is there, used after Reload Aroot");
                }
                seen = text.clone();
            }
        }
        // Skip the write when nothing changed.
        if now.as_deref() != Some(text.as_bytes()) {
            if let Err(e) = write_atomic(&p, text.as_bytes()) {
                log(&format!("failed to save config: {e}"));
                return;
            }
        }
        *agreed = Some((s, seen));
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
        s.push_str("# App icon style on their tiles (Dock, Spotlight, switcher): default | dark | clear | tinted\r\n");
        s.push_str(&format!("icon_style={}\r\n\r\n", self.icon_style.key()));
        s.push_str("# Liquid Glass: 0.0 = ultra clear ... 1.0 = fully tinted\r\n");
        s.push_str(&format!("glass_tint={}\r\n", self.glass_tint));
        s.push_str("# theme = auto | dark | light\r\n");
        s.push_str(&format!("theme={theme}\r\n"));
        s.push_str("# Accent colour: auto = the Windows accent (macOS blue unless you picked one) | system |\r\n");
        s.push_str("# blue | purple | pink | red | orange | yellow | green | graphite\r\n");
        s.push_str(&format!("accent={}\r\n", self.accent.name()));
        s.push_str("# Highlight colour (selected text): auto = from the accent colour | blue | purple | pink | red | orange | yellow | green | graphite\r\n");
        s.push_str(&format!("highlight={}\r\n", self.highlight.name()));
        s.push_str("# Font for Aroot's own text: inter (bundled, like SF Pro) | segoe (Segoe UI Variable)\r\n");
        s.push_str(&format!("font={}\r\n", if self.font_inter { "inter" } else { "segoe" }));
        let rm = match self.reduce_motion {
            Tri::Auto => "auto",
            Tri::On => "on",
            Tri::Off => "off",
        };
        s.push_str("# Reduce motion: auto = follow Windows \"Animation effects\" | on | off\r\n");
        s.push_str(&format!("reduce_motion={rm}\r\n"));
        let lt = match self.look_theme {
            LookTheme::Keep => "keep",
            LookTheme::Light => "light",
            LookTheme::Dark => "dark",
        };
        s.push_str("# macOS look for Windows (Settings > Appearance > Apply; Restore puts Windows back):\r\n");
        s.push_str("# look_theme = keep | light | dark; the accent, Aroot's pointers and wallpaper on/off\r\n");
        s.push_str(&format!(
            "look_theme={lt}\r\nlook_accent={}\r\nlook_cursors={}\r\nlook_wallpaper={}\r\n\r\n",
            b(self.look_accent),
            b(self.look_cursors),
            b(self.look_wallpaper)
        ));
        s.push_str("# Window style for other apps' windows (Settings > Appearance > Windows): on/off, rounded corners,\r\n");
        s.push_str("# title bars following light/dark, window_border = hairline | none | default,\r\n");
        s.push_str("# window_backdrop = off | mica | acrylic. Games and full-screen windows are never touched.\r\n");
        s.push_str(&format!(
            "window_style={}\r\nwindow_corners={}\r\nwindow_titlebars={}\r\nwindow_border={}\r\nwindow_backdrop={}\r\n\r\n",
            b(self.window_style),
            b(self.window_corners),
            b(self.window_titlebars),
            self.window_border.key(),
            self.window_backdrop.key()
        ));
        s.push_str("# Traffic lights (close / minimize / zoom): macOS lights in place of each window's own\r\n# caption buttons (top right), drawn by Aroot on a patch coloured like the window's title bar;\r\n# never on games or full-screen apps. traffic_lights_selfdrawn: also on apps that draw their\r\n# own title bar (browsers, Explorer, Terminal).\r\n");
        s.push_str(&format!("traffic_lights={}\r\ntraffic_lights_selfdrawn={}\r\n\r\n", b(self.traffic_lights), b(self.traffic_lights_selfdrawn)));
        s.push_str("# Top menu bar (transparent like macOS; menubar_glass=true for a glass background;\r\n# menubar_match=true: takes the colour of a maximized or snapped window that meets it;\r\n# menubar_displays = main | all: the menu bar on the main display or on every display;\r\n# extras_order: its status items from left to right, changed by Alt + dragging one in the bar:\r\n# focus, input, battery, wifi, spotlight; empty = that order)\r\n");
        s.push_str(&format!(
            "menubar={}\r\nmenubar_height={}\r\nmenubar_glass={}\r\nmenubar_match={}\r\nmenubar_displays={}\r\nextras_order={}\r\nbattery_percent={}\r\n",
            b(self.menubar),
            self.menubar_height,
            b(self.menubar_glass),
            b(self.menubar_match),
            self.menubar_displays.key(),
            self.extras_order.join(","),
            b(self.battery_percent)
        ));
        s.push_str("# Control Center's modules in order (Edit Controls changes them); empty = as it comes, none =\r\n# no module. Names: connectivity, focus, darkmode, mirroring, display, sound, nowplaying,\r\n# nightshift, microphone, hdr, screenshot, each with :small, :wide, :large or :full if it has\r\n# that size (display:wide)\r\n");
        s.push_str(&format!("control_center={}\r\n", self.control_center.join(",")));
        s.push_str("# Top-left logo: path to your own PNG file (empty = built-in logo)\r\n");
        s.push_str(&format!("logo_image={}\r\n\r\n", self.logo_image));
        s.push_str("# Spotlight: global shortcut (default ctrl+space; alt+space, win+shift+s, ...; off = none).\r\n");
        s.push_str("# The menu bar magnifier and Help > Search... always open it.\r\n");
        s.push_str(&format!("spotlight_hotkey={}\r\n\r\n", self.spotlight_hotkey));
        s.push_str("# Mission Control: global shortcut (default ctrl+up; off = none). Window > Mission Control always opens it.\r\n");
        s.push_str(&format!("mission_hotkey={}\r\n\r\n", self.mission_hotkey));
        s.push_str("# App switcher (hold, Tab to move, let go to switch): auto = Alt+Tab where Windows lets Aroot\r\n");
        s.push_str("# have it, else Alt+` (logged); or a shortcut like alt+tab, alt+`, ctrl+alt+tab; off = none.\r\n");
        s.push_str(&format!("switcher_hotkey={}\r\n\r\n", self.switcher_hotkey));
        s.push_str("# Take over Windows: Explorer leaves Win+S, D, A, N, Q, T to Aroot (Spotlight, Show Desktop,\r\n");
        s.push_str("# Control Center, Notification Center, Dock focus). Sign out once after changing it; off puts\r\n");
        s.push_str("# Windows' own value back exactly (also: aroot --takeover off, aroot --restore-shell).\r\n");
        s.push_str(&format!("takeover={}\r\n", b(self.takeover)));
        s.push_str("# With it: Windows' Quick Settings off so Win+A opens Aroot's Control Center (policy DisableControlCenter).\r\n");
        s.push_str(&format!("takeover_quick_settings={}\r\n", b(self.takeover_quick_settings)));
        s.push_str("# With it: Windows' Notification Center off so Win+N opens Aroot's (policy DisableNotificationCenter).\r\n");
        s.push_str("# Never while notify_takeover is on.\r\n");
        s.push_str(&format!("takeover_notification_center={}\r\n", b(self.takeover_notification_center)));
        s.push_str("# Experimental: the Win key alone opens Spotlight (Start may still open too).\r\n");
        s.push_str(&format!("win_key_spotlight={}\r\n\r\n", b(self.win_key_spotlight)));
        s.push_str("# Hide the Windows taskbar (restored automatically when Aroot exits)\r\n");
        s.push_str(&format!("hide_taskbar={}\r\n", b(self.hide_taskbar)));
        s.push_str("# Tray icons (notification area) in the menu bar while the taskbar is hidden.\r\n");
        s.push_str("# tray_pin = shown in the menu bar (in order), tray_hide = kept in the overflow menu\r\n");
        s.push_str(&format!("tray_host={}\r\n", b(self.tray_host)));
        s.push_str(&format!("tray_banners={}\r\n", b(self.tray_banners)));
        s.push_str("# Tray icons as single-colour template images in the menu bar's text colour (macOS look)\r\n");
        s.push_str(&format!("tray_monochrome={}\r\n", b(self.tray_monochrome)));
        s.push_str("# A capsule in the menu bar while a timer runs, music plays or headphones connect; music in it\r\n");
        s.push_str(&format!("live_capsule={}\r\nlive_music={}\r\n", b(self.live_capsule), b(self.live_music)));
        s.push_str("# Every app's notifications as Aroot banners, Windows' own banners off (aroot --notify-takeover on|off)\r\n");
        s.push_str(&format!("notify_takeover={}\r\n", b(self.notify_takeover)));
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
        s.push_str("# Where the Dock is: follow = rest on a display's bottom edge and it moves there and stays |\r\n");
        s.push_str("# main = only on the main display | a display's id = only there (not connected = the main\r\n");
        s.push_str("# display). Pick it in Settings > Desktop & Dock; DISPLAY1 also works and becomes that display's id\r\n");
        s.push_str(&format!("dock_display={}\r\n", self.dock_display.text()));
        s.push_str("# (Written by Aroot: where a Dock that follows was last called to)\r\n");
        s.push_str(&format!("dock_last={}\r\n", self.dock_last.as_deref().unwrap_or("main")));
        s.push_str("# Pointer dwell at the bottom edge before a hidden dock slides up (ms)\r\n");
        s.push_str(&format!("reveal_delay_ms={}\r\n", self.reveal_delay_ms));
        s.push_str("# Genie effect when minimizing to / restoring from the dock\r\n");
        s.push_str(&format!("genie={}\r\n", b(self.genie)));
        s.push_str("# Live window previews when hovering a running app\r\n");
        s.push_str(&format!("window_previews={}\r\n", b(self.window_previews)));
        s.push_str("# Dock menus, stacks and window previews pour out of the Dock's glass and flow back (Liquid Glass only)\r\n");
        s.push_str(&format!("glass_pour={}\r\n", b(self.glass_pour)));
        s.push_str("# Coloured edge: the glass splits the light in its rim like a prism (Liquid Glass only)\r\n");
        s.push_str(&format!("glass_prism={}\r\n", b(self.glass_prism)));
        s.push_str("# Badges and progress bars on Dock icons, from what apps send the Windows taskbar (needs tray_host)\r\n");
        s.push_str(&format!("dock_badges={}\r\n", b(self.dock_badges)));
        s.push_str("# Experiment: Windows' compositor moves the Dock's icons (needs liquid_glass; otherwise drawn as always)\r\n");
        s.push_str(&format!("dock_compositor={}\r\n", b(self.dock_compositor)));
        s.push_str("# Liquid edge: the dock's rim refracts the wallpaper while no window is under the dock\r\n");
        s.push_str(&format!("dock_lens={}\r\n", b(self.dock_lens)));
        s.push_str("# Liquid Glass: the glass refracts a live copy of what is behind it (off = DWM blur)\r\n");
        s.push_str(&format!("liquid_glass={}\r\n", b(self.liquid_glass)));
        s.push_str("# Most frames per second the liquid glass follows moving content behind it (15-90, never more than the display's refresh;\r\n# a live wallpaper behind glass nobody touches is followed at about 20)\r\n");
        s.push_str(&format!("glass_fps={}\r\n\r\n", self.liquid_fps));
        s.push_str("# Minutes a second screen (not the primary) may go unused before it turns black; 0 = never\r\n");
        s.push_str(&format!("screen_off_min={}\r\n\r\n", self.screen_off_min));
        s.push_str("# Play games on: any = where they open | a display's id, as in dock_display. A game that fills\r\n");
        s.push_str("# another display moves there, and the other displays stay off until it is closed\r\n");
        s.push_str(&format!("game_display={}\r\n", self.game_display.as_deref().unwrap_or("any")));
        s.push_str("# A game filling one display: the menu bar and the Dock move to another display while it runs\r\n");
        s.push_str(&format!("game_other_display={}\r\n", b(self.game_other_display)));
        s.push_str("# The game stats panel there: FPS, CPU and GPU load and temperature\r\n");
        s.push_str(&format!("game_stats={}\r\n", b(self.game_stats)));
        s.push_str("# Where the panel was dragged: x,y from the display's top left (pt); empty = under the menu bar\r\n");
        s.push_str(&format!("game_stats_at={}\r\n\r\n", self.game_stats_at.map(|(x, y)| format!("{x:.0},{y:.0}")).unwrap_or_default()));
        s.push_str("# Desktop widgets (like macOS): on the desktop, under every window.\r\n");
        s.push_str("# widget = clock | calendar | month | batteries | nowplaying | weather | reminders, then monitor\r\n");
        s.push_str("# (0 = primary), column from the right edge, row from the top, size (small | medium | large | xlarge,\r\n");
        s.push_str("# as it comes in), then its own options. Drag a widget to move it, right-click it for its size and\r\n");
        s.push_str("# options; Settings > Widgets adds and removes.\r\n");
        s.push_str(&format!("widgets={}\r\n", b(self.widgets)));
        s.push_str("# Look on the desktop: default | dark | clear | tinted\r\n");
        s.push_str(&format!("widget_style={}\r\n", self.widget_style.key()));
        s.push_str("# Dimmed: auto (behind apps) | always | never\r\n");
        s.push_str(&format!("widget_dim={}\r\n", self.widget_dim.key()));
        s.push_str("# Where: main (the main display, like macOS) | all (each widget's monitor number) | a display's\r\n");
        s.push_str("# id, as in dock_display (not connected = the main display)\r\n");
        s.push_str(&format!("widgets_display={}\r\n", self.widgets_display.key()));
        for w in &self.widget_items {
            s.push_str(&format!("widget={}\r\n", w.render()));
        }
        for v in &self.widget_other {
            s.push_str(&format!("widget={v}\r\n"));
        }
        if self.widget_items.is_empty() {
            // An empty list stays empty (without any widget= line the defaults would come back).
            s.push_str("widget=\r\n");
        }
        s.push_str("# The items of your Desktop folders on Aroot's desktop, under the widgets (Explorer's icons stay hidden)\r\n");
        s.push_str(&format!("desktop_icons={}\r\n", b(self.desktop_icons)));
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

    /// Aroot ran for the first time: there was no config.ini. (An empty one, left by a write
    /// that was cut off, doesn't count.)
    pub fn is_new(&self) -> bool {
        self.new_user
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
    fn an_edit_in_the_file_survives_a_save() {
        let base = Config { pins: vec!["a.exe".into()], ..Config::default() };
        // Nothing edited: what Aroot has, whole.
        let mine = Config { icon_size: 60.0, games: vec!["x.exe".into()], ..base.clone() };
        assert_eq!(merge(&base.render(), &mine.render(), &base.render()).render(), mine.render());
        // Edited: another size and theme, a pin more, no games. Aroot meanwhile: a size, the lights.
        let theirs = Config { icon_size: 40.0, theme: Theme::Dark, pins: vec!["a.exe".into(), "b.exe".into()], games: Vec::new(), ..base.clone() };
        let mine = Config { icon_size: 60.0, traffic_lights: false, ..base.clone() };
        let got = merge(&base.render(), &mine.render(), &theirs.render());
        assert_eq!(got.render(), Config { icon_size: 60.0, traffic_lights: false, ..theirs.clone() }.render());
        // The next save, before a reload: Aroot's own view is the base, the edit is still there.
        let next = Config { max_fps: 90, ..mine.clone() };
        let again = merge(&mine.render(), &next.render(), &got.render());
        assert_eq!(again.render(), Config { max_fps: 90, ..got.clone() }.render());
        // The last pin taken out in Aroot is gone, the last one taken out in the file too.
        let none = Config { pins: Vec::new(), ..base.clone() };
        assert!(merge(&base.render(), &none.render(), &theirs.render()).pins.is_empty());
        assert!(merge(&base.render(), &mine.render(), &none.render()).pins.is_empty());
    }

    #[test]
    fn game_stats_position_round_trip() {
        let c = Config { game_stats_at: Some((640.4, 88.0)), ..Config::default() };
        assert_eq!(Config::parse(&c.render()).0.game_stats_at, Some((640.0, 88.0)));
        // Unset (and garbage) = the default place under the menu bar.
        assert_eq!(Config::parse(&Config::default().render()).0.game_stats_at, None);
        assert_eq!(Config::parse("game_stats_at=x,3\r\n").0.game_stats_at, None);
    }

    #[test]
    fn menubar_displays_round_trip() {
        assert_eq!(Config::default().menubar_displays, BarDisplays::Main);
        assert_eq!(Config::parse("menubar_match=off\r\n").0.menubar_displays, BarDisplays::Main, "an older file");
        for d in [BarDisplays::Main, BarDisplays::All] {
            let c = Config { menubar_displays: d, ..Config::default() };
            assert_eq!(Config::parse(&c.render()).0.menubar_displays, d);
        }
        assert_eq!(Config::parse("menubar_displays=ALL\r\n").0.menubar_displays, BarDisplays::All);
        assert_eq!(Config::parse("menubar_displays=both\r\n").0.menubar_displays, BarDisplays::Main);
    }

    #[test]
    fn extras_order_round_trip() {
        use crate::ui::barorder::{order, Item, DEFAULT};
        assert_eq!(order(&Config::parse("menubar=true\r\n").0.extras_order), DEFAULT, "an older file");
        assert_eq!(order(&Config::parse(&Config::default().render()).0.extras_order), DEFAULT);
        let c = Config::parse("extras_order= Spotlight, volume,,wifi\r\n").0;
        assert_eq!(c.extras_order, ["spotlight", "volume", "wifi"]);
        assert_eq!(order(&c.extras_order), [Item::Focus, Item::Input, Item::Battery, Item::Search, Item::Wifi]);
        // What isn't known here stays in the file.
        assert_eq!(Config::parse(&c.render()).0.extras_order, c.extras_order);
    }

    #[test]
    fn control_center_round_trip() {
        assert!(Config::parse("menubar=true\r\n").0.control_center.is_empty(), "an older file");
        assert!(Config::parse(&Config::default().render()).0.control_center.is_empty());
        let c = Config::parse("control_center= Focus:Small, sound:wide,,later\r\n").0;
        assert_eq!(c.control_center, ["focus:small", "sound:wide", "later"]);
        assert_eq!(Config::parse(&c.render()).0.control_center, c.control_center);
    }

    #[test]
    fn game_display_round_trip() {
        for v in ["", "game_display=\r\n", "game_display=any\r\n", "game_display=Any\r\n"] {
            assert_eq!(Config::parse(v).0.game_display, None, "{v:?}");
        }
        for d in [None, Some("AOC2402#5&2D43E12C&0&UID4352 (24B2W1G5)".to_string()), Some("DISPLAY9".into())] {
            let c = Config { game_display: d.clone(), ..Config::default() };
            assert_eq!(Config::parse(&c.render()).0.game_display, d);
        }
    }

    #[test]
    fn dock_display_round_trip() {
        assert_eq!(Config::parse("").0.dock_display, DockDisplay::Follow);
        assert_eq!(Config::parse("dock_display=\r\n").0.dock_display, DockDisplay::Follow);
        assert_eq!(Config::parse("dock_display=Main\r\n").0.dock_display, DockDisplay::Main);
        let (c, _) = Config::parse("dock_display=\\\\.\\display1\r\n");
        assert_eq!(c.dock_display, DockDisplay::Id("DISPLAY1".into()));
        let last = Config { dock_last: Some("DISPLAY1".into()), ..Config::default() };
        assert_eq!(Config::parse(&last.render()).0.dock_last, last.dock_last);
        assert_eq!(Config::parse(&Config::default().render()).0.dock_last, None);
        // By identity: the name behind it keeps its capitals.
        let id = "ACR0A3F#5&22222222&0&UID4353 (Predator XB271HU)";
        assert_eq!(Config::parse(&format!("dock_display={}\r\n", id.replace("UID", "uid"))).0.dock_display, DockDisplay::Id(id.into()));
        let last = Config { dock_last: Some(id.into()), widgets_display: WidgetsDisplay::Id(id.into()), ..Config::default() };
        let back = Config::parse(&last.render()).0;
        assert_eq!((back.dock_last.as_deref(), back.widgets_display), (Some(id), last.widgets_display));
        for d in [DockDisplay::Follow, DockDisplay::Main, c.dock_display, DockDisplay::Id(id.into())] {
            let c = Config { dock_display: d.clone(), ..Config::default() };
            assert_eq!(Config::parse(&c.render()).0.dock_display, d);
        }
    }

    #[test]
    fn widgets_display_and_migration() {
        let small = DeskSize::Small;
        // Before `widgets_display`: widgets on another display move to the main one once, cells kept.
        let old = "widget=clock,1,0,0\r\nwidget=calendar,1,1,0\r\nwidget=batteries,1,0,1,medium\r\n";
        let (c, migrated) = Config::parse(&format!("version={CONFIG_VERSION}\r\n{old}"));
        assert!(migrated);
        assert_eq!(c.widgets_display, WidgetsDisplay::Main);
        assert_eq!(c.widget_items.iter().map(|w| (w.mon, w.col, w.row)).collect::<Vec<_>>(), vec![(0, 0, 0), (0, 1, 0), (0, 0, 1)]);
        assert_eq!(c.widget_items[2].size, DeskSize::Medium);
        // Saved with the key: not moved again.
        let (back, migrated) = Config::parse(&c.render());
        assert!(!migrated);
        assert_eq!(back.widget_items, c.widget_items);
        // Already on the main display: nothing to save.
        assert!(!Config::parse(&format!("version={CONFIG_VERSION}\r\nwidget=clock,0,0,0\r\n")).1);
        // `all` keeps each widget's monitor; ids round-trip, upper case, without the \\.\ prefix.
        let (c, _) = Config::parse("widgets_display=all\r\nwidget=clock,1,0,0\r\n");
        assert_eq!(c.widget_items, vec![DeskItem::new(DeskKind::Clock, 1, 0, 0, small)]);
        assert_eq!(Config::parse(&c.render()).0.widgets_display, WidgetsDisplay::All);
        assert_eq!(WidgetsDisplay::parse(r"\\.\display2"), WidgetsDisplay::Id("DISPLAY2".into()));
        assert_eq!(WidgetsDisplay::parse("Primary"), WidgetsDisplay::Main);
        assert_eq!(WidgetsDisplay::parse(""), WidgetsDisplay::Main);
        let c = Config { widgets_display: WidgetsDisplay::Id("DISPLAY2".into()), ..Config::default() };
        assert_eq!(Config::parse(&c.render()).0.widgets_display, c.widgets_display);
    }

    #[test]
    fn widgets_round_trip_and_defaults() {
        // A file from before the widgets: on, with the default column.
        let (c, _) = Config::parse(&format!("version={CONFIG_VERSION}\r\nicon_size=50\r\n"));
        assert!(c.widgets);
        assert_eq!(c.widget_items, default_widgets());
        // Removed widgets stay removed; a moved one keeps its cell; the same line twice is two.
        let c = Config { widget_items: Vec::new(), ..Config::default() };
        assert!(Config::parse(&c.render()).0.widget_items.is_empty());
        let (c, _) = Config::parse("widgets=off\r\nwidgets_display=all\r\nwidget=month, 1, 2, 3\r\nwidget=month,1,2,3,small\r\nwidget=nonsense\r\nwidget=clock\r\n");
        assert!(!c.widgets);
        let small = DeskSize::Small;
        let month = DeskItem::new(DeskKind::Month, 1, 2, 3, small);
        assert_eq!(c.widget_items, vec![month.clone(), month, DeskItem::new(DeskKind::Clock, 0, 0, 0, small)]);
        assert_eq!(Config::parse(&c.render()).0.widget_items, c.widget_items);
        // Medium: only the kinds that come in it; it round-trips.
        let (c, _) = Config::parse("widget=batteries,0,1,2,medium\r\nwidget=clock,0,0,0,Medium\r\nwidget=calendar,0,0,1,small\r\n");
        assert_eq!(c.widget_items.iter().map(|w| w.size).collect::<Vec<_>>(), vec![DeskSize::Medium, small, small]);
        assert_eq!(Config::parse(&c.render()).0.widget_items, c.widget_items);
        // Large, and what a kind doesn't come in: the next smaller size it has.
        let (c, _) = Config::parse("widget=calendar,0,0,0,large\r\nwidget=nowplaying,0,0,2,large\r\nwidget=month,0,2,0,medium\r\nwidget=batteries,0,2,1,huge\r\n");
        assert_eq!(c.widget_items.iter().map(|w| w.size).collect::<Vec<_>>(), vec![DeskSize::Large, DeskSize::Medium, small, small]);
        // (The file keeps the size it asks for.)
        assert!(c.render().contains("widget=calendar,0,0,0,large\r\nwidget=nowplaying,0,0,2,large\r\nwidget=month,0,2,0,medium\r\nwidget=batteries,0,2,1,huge\r\n"));
        assert_eq!(Config::parse(&c.render()).0.widget_items, c.widget_items);
        for kind in DeskKind::ALL {
            assert!(kind.sizes().first() == Some(&small) && kind.sizes().windows(2).all(|w| w[0] < w[1]), "{kind:?}");
            for &size in kind.sizes() {
                let c = Config { widget_items: vec![DeskItem::new(kind, 0, 1, 2, size)], ..Config::default() };
                assert_eq!(Config::parse(&c.render()).0.widget_items, c.widget_items);
            }
        }
        // The style: default unless set, and it round-trips.
        assert_eq!(c.widget_style, WidgetStyle::Default);
        for st in WidgetStyle::ALL {
            let c = Config { widget_style: st, ..Config::default() };
            assert_eq!(Config::parse(&c.render()).0.widget_style, st);
        }
        assert_eq!(Config::parse("widget_style=Tinted\r\n").0.widget_style, WidgetStyle::Tinted);
        assert_eq!(Config::parse("widget_style=nonsense\r\n").0.widget_style, WidgetStyle::Default);
        // When they dim: while an app is in front unless said otherwise.
        assert_eq!(c.widget_dim, WidgetDim::Auto);
        for dim in WidgetDim::ALL {
            let c = Config { widget_dim: dim, ..Config::default() };
            assert_eq!(Config::parse(&c.render()).0.widget_dim, dim);
        }
        assert_eq!(Config::parse("widget_dim=sometimes\r\n").0.widget_dim, WidgetDim::Auto);
    }

    #[test]
    fn several_of_a_kind_with_options() {
        let text = "widget=clock,0,0,0\r\nwidget=clock,0,0,1,small,zone=Tokyo Standard Time|city=Tokyo\r\nwidget=weather,0,1,0,medium,city=Cupertino|at=37.32,-122.03|unit=c\r\nwidget=reminders,0,1,1,large,file=C:\\My notes, 2026\\To do.md\r\nwidget=month,0,4,0,xlarge\r\n";
        let (c, _) = Config::parse(text);
        assert_eq!(c.widget_items.len(), 5);
        assert_eq!((c.widget_items[0].opt.zone.as_str(), c.widget_items[1].opt.city.as_str()), ("", "Tokyo"));
        assert_eq!((c.widget_items[2].opt.at, c.widget_items[2].opt.unit), (Some((3732, -12203)), TempUnit::Celsius));
        assert_eq!(c.widget_items[3].opt.file, "C:\\My notes, 2026\\To do.md");
        assert_eq!(c.widget_items[4].size, DeskSize::XLarge);
        // Written as they were read.
        let out = c.render();
        assert!(text.lines().all(|l| out.contains(&format!("{l}\r\n"))), "{out}");
        assert_eq!(Config::parse(&out).0.widget_items, c.widget_items);
        // Not more windows than a desktop can take.
        let many: String = (0..100).map(|k| format!("widget=clock,0,{},{}\r\n", k % 10, k / 10)).collect();
        let (c, _) = Config::parse(&many);
        assert_eq!((c.widget_items.len(), c.widget_other.len()), (WIDGETS_MAX, 100 - WIDGETS_MAX));
        assert!(c.render().contains(&many));
    }

    #[test]
    fn widget_lines_that_are_not_understood_stay() {
        let text = "widgets_display=all\r\nwidget=clok,0,0,0\r\nwidget=clock, 0, x, 1\r\nwidget=stocks,0,3,0,large,symbol=ABC|unit=c\r\n\
                    widget=weather,0,1,0,huge,city=Cupertino|at=37.32,-122.03|unit=kelvin|wind=knots|new\r\nwidget=clock,0,0,0,,city=Tokyo\r\n";
        let (mut c, _) = Config::parse(text);
        assert_eq!((c.widget_items.len(), c.widget_other.len()), (3, 2));
        let has = |c: &Config, lines: &[&str]| {
            let out = c.render();
            lines.iter().for_each(|l| assert!(out.contains(&format!("widget={l}\r\n")), "{l}\n{out}"));
        };
        let other = ["clok,0,0,0", "stocks,0,3,0,large,symbol=ABC|unit=c"];
        has(&c, &other);
        has(&c, &["clock, 0, x, 1", "weather,0,1,0,huge,city=Cupertino|at=37.32,-122.03|unit=kelvin|wind=knots|new", "clock,0,0,0,,city=Tokyo"]);
        // Twice through the file: nothing changes.
        assert_eq!(Config::parse(&c.render()).0.render(), c.render());
        // Moved: only the cell is new. Another unit: the options it doesn't know stay.
        (c.widget_items[0].col, c.widget_items[1].row) = (4, 2);
        has(&c, &["clock, 0,4, 1", "weather,0,1,2,huge,city=Cupertino|at=37.32,-122.03|unit=kelvin|wind=knots|new"]);
        c.widget_items[1].opt.unit = TempUnit::Fahrenheit;
        c.widget_items[1].size = DeskSize::Medium;
        has(&c, &["weather,0,1,2,medium,city=Cupertino|at=37.32,-122.03|unit=f|wind=knots|new"]);
        // All known ones removed: the others are still there.
        c.widget_items.clear();
        has(&c, &other);
        assert!(Config::parse(&c.render()).0.widget_items.is_empty());
        // Each widget is told from its twin.
        let twins = Config::parse("widget=clock\r\nwidget=clock\r\n").0.widget_items;
        assert!(twins[0] == twins[1] && twins[0].id() != twins[1].id() && twins[0].clone().id() == twins[0].id());
    }

    #[test]
    fn settings_round_trip() {
        let c = Config {
            icon_size: 60.0,
            theme: Theme::Light,
            accent: Accent::Graphite,
            reduce_motion: Tri::On,
            look_theme: LookTheme::Dark,
            look_cursors: false,
            dock_mode: DockMode::AutoHide,
            spotlight_hotkey: "alt+space".into(),
            mission_hotkey: "off".into(),
            switcher_hotkey: "alt+`".into(),
            takeover: true,
            takeover_quick_settings: false,
            takeover_notification_center: true,
            win_key_spotlight: true,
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
        assert_eq!(back.mission_hotkey, "off");
        assert_eq!(back.switcher_hotkey, "alt+`");
        assert_eq!((back.accent, back.look_theme, back.look_cursors), (Accent::Graphite, LookTheme::Dark, false));
        assert!(back.takeover && back.win_key_spotlight);
        assert!(!back.takeover_quick_settings && back.takeover_notification_center);
        let d = Config::parse(&format!("version={CONFIG_VERSION}\r\n")).0;
        assert!(!d.takeover && !d.win_key_spotlight, "Take over Windows and the lone Win key stay off unless chosen");
        assert!(!d.takeover_quick_settings && !d.takeover_notification_center);
    }

    #[test]
    fn live_capsule_default_on_and_round_trip() {
        let d = Config::default();
        assert!(d.live_capsule && d.live_music);
        for (capsule, music) in [(false, true), (true, false)] {
            let c = Config { live_capsule: capsule, live_music: music, ..Config::default() };
            let back = Config::parse(&c.render()).0;
            assert_eq!((back.live_capsule, back.live_music), (capsule, music));
        }
    }

    #[test]
    fn dock_compositor_default_off_and_round_trip() {
        assert!(!Config::default().dock_compositor);
        let c = Config { dock_compositor: true, ..Config::default() };
        assert!(Config::parse(&c.render()).0.dock_compositor);
    }

    #[test]
    fn dock_badges_default_off_and_round_trip() {
        assert!(!Config::default().dock_badges);
        let c = Config { dock_badges: true, ..Config::default() };
        assert!(Config::parse(&c.render()).0.dock_badges);
    }

    #[test]
    fn glass_pour_default_on_and_round_trip() {
        assert!(Config::default().glass_pour);
        let c = Config { glass_pour: false, ..Config::default() };
        assert!(!Config::parse(&c.render()).0.glass_pour);
    }

    #[test]
    fn glass_prism_default_off_and_round_trip() {
        assert!(!Config::default().glass_prism);
        let c = Config { glass_prism: true, ..Config::default() };
        assert!(Config::parse(&c.render()).0.glass_prism);
    }

    #[test]
    fn traffic_lights_default_on_and_round_trip() {
        let d = Config::default();
        assert!(d.traffic_lights && d.traffic_lights_selfdrawn);
        let c = Config { traffic_lights: false, traffic_lights_selfdrawn: false, ..Config::default() };
        let back = Config::parse(&c.render()).0;
        assert_eq!((back.traffic_lights, back.traffic_lights_selfdrawn), (false, false));
        assert!(!c.render().contains("traffic_titlebar"), "retired");
        assert!(Config::parse("traffic_titlebar=on\r\n").0.traffic_lights, "an old file still reads");
        assert!(!Config::parse("traffic_lights=off\r\n").0.traffic_lights);
    }

    #[test]
    fn window_style_keys_round_trip_and_default_off() {
        let d = Config::parse(&format!("version={CONFIG_VERSION}\r\n")).0;
        assert!(!d.window_style, "window style must stay off unless chosen");
        assert_eq!((d.window_corners, d.window_titlebars, d.window_border, d.window_backdrop), (true, true, WinBorder::Hairline, WinBackdrop::Off));
        for border in WinBorder::ALL {
            for backdrop in WinBackdrop::ALL {
                let c = Config { window_style: true, window_corners: false, window_titlebars: false, window_border: border, window_backdrop: backdrop, ..Config::default() };
                let back = Config::parse(&c.render()).0;
                assert_eq!((back.window_style, back.window_corners, back.window_titlebars, back.window_border, back.window_backdrop), (true, false, false, border, backdrop));
            }
        }
        let c = Config::parse("window_border=NONE\r\nwindow_backdrop=Acrylic\r\nwindow_style=on\r\n").0;
        assert_eq!((c.window_style, c.window_border, c.window_backdrop), (true, WinBorder::None, WinBackdrop::Acrylic));
        let c = Config::parse("window_border=thick\r\nwindow_backdrop=glass\r\n").0;
        assert_eq!((c.window_border, c.window_backdrop), (WinBorder::Hairline, WinBackdrop::Off));
    }

    #[test]
    fn notify_takeover_defaults_off_and_round_trips() {
        let d = Config::parse(&format!("version={CONFIG_VERSION}\r\n")).0;
        assert!(!d.notify_takeover, "the takeover must stay off unless chosen");
        let c = Config { notify_takeover: true, ..Config::default() };
        assert!(Config::parse(&c.render()).0.notify_takeover);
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
