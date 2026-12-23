//! The content of a pane as data: groups of rows (label left, control right), the hero card,
//! the Liquid Glass preview and the games chips. `panes.rs` builds it, `mod.rs` lays it out,
//! draws it and searches it.

use super::catalog::{tint::Rgb, Pane};
pub use crate::system::admin::{Device, Key};

/// What a control changes. The app applies it (`App::apply_setting`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    /// Nothing (labels, read-only values).
    None,
    /// Open another pane (a row with a chevron).
    Go(Pane),
    /// Open a Windows Settings page (or another Windows tool) as it is: rows marked ↗.
    Win(&'static str),
    /// General > Windows integration (placeholders, see `App::windows_integration`).
    Integration(u8),
    /// Appearance: 0 = Light, 1 = Dark, 2 = Auto (the pictures' order).
    Theme(u8),
    /// An Appearance swatch (index in `Accent::SWATCHES`).
    Accent(u8),
    /// Highlight colour (index in `Accent::SWATCHES`; 0 = from the accent).
    Highlight(u8),
    Glass(f32),
    /// macOS look (ADR-020): Windows' appearance (0 keep, 1 light, 2 dark), the three switches,
    /// and the two buttons.
    LookTheme(u8),
    LookAccent,
    LookCursors,
    LookWallpaper,
    LookApply,
    LookRestore,
    /// Window style (ADR-021): on/off, rounded corners, title bars, the border (index in
    /// `WinBorder::ALL`) and the backdrop (index in `WinBackdrop::ALL`).
    WinStyle,
    /// Traffic lights on the front window's title bar (ADR-024).
    TrafficLights,
    /// Native title bars: one app's own switch (its index in `apptitle::CATALOG`).
    AppTitle(u8),
    /// The lights over the caption buttons of self-drawn title bars (ADR-024).
    TrafficSelfdrawn,
    WinCorners,
    WinTitlebars,
    WinBorder(u8),
    WinBackdrop(u8),
    ReduceMotion(u8),
    Autostart,
    HideTaskbar,
    TrayHost,
    TrayBanners,
    /// Tray icons as template images in the menu bar (`tray_monochrome`).
    TrayMono,
    /// The menu bar's live capsule (`live_capsule`), and music in it (`live_music`).
    LiveCapsule,
    LiveMusic,
    /// Aroot's font: 0 = Inter, 1 = Segoe UI Variable (restarts Aroot).
    Font(u8),
    IconSize(f32),
    MagOn,
    Mag(f32),
    DockMode(u8),
    Reveal(f32),
    Minimize(u8),
    Previews,
    /// Dock menus and previews pour out of the Dock's glass (`glass_pour`).
    GlassPour,
    /// The coloured edge of Liquid Glass (`glass_prism`).
    GlassPrism,
    /// Badges and progress on Dock icons (`dock_badges`).
    DockBadges,
    /// Games: the menu bar and Dock move to a free display while a game fills one (ADR-026).
    GameOtherDisplay,
    /// Games: the game stats panel there.
    GameStats,
    /// The Mission Control shortcut on (default) or off.
    Mission,
    /// The app switcher's shortcut: 0 = Alt+Tab (auto: Alt+` when Windows keeps Alt+Tab),
    /// 1 = Alt+`, 2 = off.
    Switcher(u8),
    /// Icon shape: 0 = original, 1 = uniform (squircle).
    Squircle(u8),
    MenuBar,
    BarSize(u8),
    BarGlass,
    BarMatch,
    /// Which displays have a menu bar: 0 = the main one, 1 = all (ADR-028).
    BarDisplays(u8),
    BatteryPct,
    /// Desktop widgets: all of them on or off.
    Widgets,
    /// The gallery: a widget (its index in `DeskKind::ALL`) on the desktop in a size (its index in
    /// `DeskSize::ALL`), and off it.
    WidgetAdd(u8, u8),
    WidgetRemove(u8, u8),
    /// The widgets' style (its index in `WidgetStyle::ALL`).
    WidgetStyle(u8),
    /// When the widgets dim (its index in `WidgetDim::ALL`).
    WidgetDim(u8),
    /// App icon style (its index in `WidgetStyle::ALL`).
    IconStyle(u8),
    /// The Desktop folders' items on Aroot's desktop.
    DesktopIcons,
    /// Where the widgets are: 0 = main display, 1 = all displays, 2.. = another display.
    WidgetsDisplay(u8),
    /// Where the Dock is: 0 = main display, 1.. = another display, and only there.
    DockDisplay(u8),
    /// Where games are played: 0 = where they open, 1.. = a display (ADR-051).
    GameDisplay(u8),
    RemoveGame(usize),
    AddGame,
    EditConfig,
    EditWorkflow,
    OpenFolder,
    /// About Aroot, with a check for updates (ADR-031).
    CheckUpdates,
    /// The welcome window again ("Show Welcome").
    Welcome,
    // ------------------------------------------------ Windows-backed panes
    WifiPower,
    /// Join the network at this index of the scan list.
    WifiJoin(usize),
    /// Join with the password typed into the inline field.
    WifiPassword,
    WifiCancel,
    WifiDisconnect,
    WifiDetails,
    WifiForget,
    BtPower,
    /// Connect / disconnect the paired device at this index.
    BtConnect(usize),
    Hotspot,
    /// Output volume 0..1, mute, the output device at this index.
    Volume(f32),
    Mute,
    Output(usize),
    Bright(f32),
    NightShift,
    Hdr,
    /// Win+P topology (index in `display::Mode::ALL`).
    DisplayMode(u8),
    /// 0 = Low Power (efficiency), 1 = Automatic (balanced), 2 = High Power (performance).
    PowerMode(u8),
    /// Slider values 0..1 (scaled to Windows' ranges by the app).
    KeySpeed(f32),
    KeyDelay(f32),
    MouseSpeed(f32),
    Wheel(f32),
    /// Primary mouse button: 0 = left, 1 = right.
    Swap(u8),
    Animations,
    /// Screen saver delay (index in `SCREEN_SAVER`).
    ScreenSaver(u8),
    // ------------------------------------------------ the padlock (elevated helper)
    /// A padlock row: what it changes and the value it changes to (switches; ignored by the
    /// buttons).
    Admin(Key, bool),
    /// DNS of the adapter at this index of the list: 0 = automatic, 1 = manual (opens the field).
    DnsMode(u8, u8),
    DnsApply,
    DnsCancel,
    /// VPN: connect / disconnect the phonebook entry at this index.
    VpnConnect(usize),
    /// Performance (ADR-023): one tweak on or off (its index in `tune::CATALOG`), every
    /// administrator tweak on in one elevated run, and Restore Windows Defaults.
    Tune(u8),
    TuneAdminAll,
    TuneRestore,
    /// Login Items: switch the item at this index of the list (this user's items only).
    LoginItem(usize),
}

/// Screen saver choices (seconds; 0 = never), as the Lock Screen pane offers them.
pub const SCREEN_SAVER: [(u32, &str); 8] = [(0, "Never"), (60, "1 minute"), (120, "2 minutes"), (300, "5 minutes"), (600, "10 minutes"), (1200, "20 minutes"), (1800, "30 minutes"), (3600, "1 hour")];

impl Act {
    /// The same action with a chosen index (segmented controls and pop-up menus).
    pub fn with_index(self, k: u8) -> Act {
        match self {
            Act::Theme(_) => Act::Theme(k),
            Act::Font(_) => Act::Font(k),
            Act::Accent(_) => Act::Accent(k),
            Act::Highlight(_) => Act::Highlight(k),
            Act::ReduceMotion(_) => Act::ReduceMotion(k),
            Act::DockMode(_) => Act::DockMode(k),
            Act::Minimize(_) => Act::Minimize(k),
            Act::BarSize(_) => Act::BarSize(k),
            Act::BarDisplays(_) => Act::BarDisplays(k),
            Act::Squircle(_) => Act::Squircle(k),
            Act::WidgetStyle(_) => Act::WidgetStyle(k),
            Act::WidgetDim(_) => Act::WidgetDim(k),
            Act::IconStyle(_) => Act::IconStyle(k),
            Act::WidgetsDisplay(_) => Act::WidgetsDisplay(k),
            Act::DockDisplay(_) => Act::DockDisplay(k),
            Act::GameDisplay(_) => Act::GameDisplay(k),
            Act::LookTheme(_) => Act::LookTheme(k),
            Act::WinBorder(_) => Act::WinBorder(k),
            Act::WinBackdrop(_) => Act::WinBackdrop(k),
            Act::Switcher(_) => Act::Switcher(k),
            Act::DisplayMode(_) => Act::DisplayMode(k),
            Act::PowerMode(_) => Act::PowerMode(k),
            Act::Swap(_) => Act::Swap(k),
            Act::ScreenSaver(_) => Act::ScreenSaver(k),
            Act::Output(_) => Act::Output(k as usize),
            Act::DnsMode(a, _) => Act::DnsMode(a, k),
            other => other,
        }
    }

    /// The same slider action at value `v` (0..1).
    pub fn with_value(self, v: f32) -> Act {
        match self {
            Act::Glass(_) => Act::Glass(v),
            Act::IconSize(_) => Act::IconSize(32.0 + v * 64.0),
            Act::Mag(_) => Act::Mag(1.2 + v * 1.3),
            Act::Reveal(_) => Act::Reveal((v * 2000.0 / 50.0).round() * 50.0),
            Act::Volume(_) => Act::Volume(v),
            Act::Bright(_) => Act::Bright(v),
            Act::KeySpeed(_) => Act::KeySpeed(v),
            Act::KeyDelay(_) => Act::KeyDelay(v),
            Act::MouseSpeed(_) => Act::MouseSpeed(v),
            Act::Wheel(_) => Act::Wheel(v),
            other => other,
        }
    }

    /// The action carries the control's place in a list that can come back in another order.
    pub fn in_list(self) -> bool {
        matches!(self, Act::RemoveGame(_) | Act::WifiJoin(_) | Act::BtConnect(_) | Act::VpnConnect(_) | Act::LoginItem(_) | Act::Output(_) | Act::DnsMode(..))
    }

    /// Two controls are the same control (switch springs, focus) whatever their value.
    pub fn same(self, o: Act) -> bool {
        std::mem::discriminant(&self) == std::mem::discriminant(&o)
            && match (self, o) {
                (Act::WidgetAdd(a, x), Act::WidgetAdd(b, y)) => (a, x) == (b, y),
                (Act::WidgetRemove(a, x), Act::WidgetRemove(b, y)) => (a, x) == (b, y),
                (Act::RemoveGame(a), Act::RemoveGame(b)) | (Act::WifiJoin(a), Act::WifiJoin(b)) | (Act::BtConnect(a), Act::BtConnect(b)) => a == b,
                (Act::Go(a), Act::Go(b)) => a == b,
                (Act::Win(a), Act::Win(b)) => a == b,
                (Act::Admin(a, _), Act::Admin(b, _)) => a == b,
                (Act::DnsMode(a, _), Act::DnsMode(b, _)) => a == b,
                (Act::VpnConnect(a), Act::VpnConnect(b)) => a == b,
                (Act::Integration(a), Act::Integration(b)) | (Act::Tune(a), Act::Tune(b)) => a == b,
                (Act::LoginItem(a), Act::LoginItem(b)) => a == b,
                (Act::AppTitle(a), Act::AppTitle(b)) => a == b,
                _ => true,
            }
    }
}

/// The control on a row's right side.
#[derive(Clone, Debug, PartialEq)]
pub enum Ctl {
    /// A label only (or a label with a note).
    None,
    /// on, enabled
    Switch(bool, bool),
    /// labels, selected, width (DIP)
    Seg(Vec<&'static str>, usize, f32),
    /// value 0..1, enabled, width (DIP), the symbols at the ends (small, large)
    Slider(f32, bool, f32, Option<(char, char)>),
    /// A pop-up button: its choices, the selected one, enabled.
    Popup(Vec<String>, usize, bool),
    /// Secondary text on the right (read only).
    Value(String),
    /// Value + chevron: the whole row opens another pane.
    Go(String),
    /// Value + ↗: the whole row opens a Windows page.
    Link(String),
    /// A push button: label, enabled.
    Button(String, bool),
    /// Push buttons (label, enabled, prominent, action); the last one is rightmost.
    Buttons(Vec<(String, bool, bool, Act)>),
    /// The accent swatches: the selected index.
    Swatches(usize),
    /// A row of small pictures to pick from (Appearance's Light / Dark / Auto, the icon
    /// styles), each with its name under it: the selected index.
    Pictures(Pics, usize),
    /// A row of a list that can be chosen: a checkmark when it is the current one.
    Check(bool),
    /// Used / total as a capacity bar under the label (Storage).
    Meter(f32),
    /// A spinner (joining, searching) with its text.
    Busy(String),
    /// The inline password field (the text lives in the window).
    Field(&'static str),
}

/// What a `Ctl::Pictures` row shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pics {
    /// Light, Dark, Auto (a desktop with a window in each appearance).
    Appearance,
    /// Default, Dark, Clear, Tinted (an app icon in each style).
    IconStyle,
}

impl Pics {
    pub fn labels(self) -> &'static [&'static str] {
        match self {
            Pics::Appearance => &["Light", "Dark", "Auto"],
            Pics::IconStyle => &["Default", "Dark", "Clear", "Tinted"],
        }
    }
}

/// A row: label (+ note) on the left, a control on the right, optional symbol in front.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub title: String,
    pub note: String,
    /// A coloured tile with a white symbol (General's list), or a plain symbol (devices).
    pub tile: Option<(char, Rgb)>,
    pub glyph: Option<char>,
    pub ctl: Ctl,
    pub act: Act,
    /// More words a search finds this row by.
    pub keys: &'static str,
    /// A padlock row: changing it asks for an administrator (a lock in front of the control).
    pub lock: bool,
}

impl Row {
    pub fn new(title: impl Into<String>, ctl: Ctl, act: Act) -> Row {
        Row { title: title.into(), note: String::new(), tile: None, glyph: None, ctl, act, keys: "", lock: false }
    }

    pub fn note(mut self, n: impl Into<String>) -> Row {
        self.note = n.into();
        self
    }

    pub fn tile(mut self, glyph: char, c: Rgb) -> Row {
        self.tile = Some((glyph, c));
        self
    }

    pub fn glyph(mut self, g: char) -> Row {
        self.glyph = Some(g);
        self
    }

    pub fn keys(mut self, k: &'static str) -> Row {
        self.keys = k;
        self
    }

    /// Changing this row asks for an administrator (Windows' UAC prompt).
    pub fn locked(mut self) -> Row {
        self.lock = true;
        self
    }

    /// A row that opens a Windows page: `uri` with a ↗.
    pub fn link(title: impl Into<String>, uri: &'static str) -> Row {
        Row::new(title, Ctl::Link(String::new()), Act::Win(uri))
    }

    /// A row that opens another pane.
    pub fn go(title: impl Into<String>, value: impl Into<String>, to: Pane) -> Row {
        Row::new(title, Ctl::Go(value.into()), Act::Go(to))
    }

    /// The whole row is the control (chevron, ↗, list choice).
    pub fn whole(&self) -> bool {
        matches!(self.ctl, Ctl::Go(_) | Ctl::Link(_) | Ctl::Check(_))
    }

    /// The row's text a search looks through.
    pub fn haystack(&self) -> String {
        format!("{} {} {}", self.title, self.note, self.keys).to_lowercase()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    /// The pane's header card: a large tile, the title, what the pane is for.
    Hero { glyph: char, tint: Rgb, title: String, text: String },
    /// A titled (or untitled) card of rows, with an optional note under it.
    Group { title: Option<String>, rows: Vec<Row>, foot: Option<String> },
    /// The Liquid Glass preview card with its Clear ↔ Tinted slider.
    Glass(f32),
    /// The games list as chips, then "Add Running App…".
    Chips(Vec<String>),
    /// The widget gallery: one widget's card with a preview per size. `on` = the size it has on
    /// the desktop, `key` = what its previews show (`desk::Preview::key`).
    Widget { kind: crate::config::DeskKind, note: String, on: Vec<crate::config::DeskSize>, key: u64 },
}

/// Collects a pane's blocks.
#[derive(Default)]
pub struct Page {
    pub blocks: Vec<Block>,
}

impl Page {
    pub fn hero(&mut self, p: Pane, text: &str) {
        self.blocks.push(Block::Hero { glyph: p.glyph(), tint: p.tint(), title: p.title().into(), text: text.into() });
    }

    /// A card of rows (empty ones are left out).
    pub fn group(&mut self, title: Option<&str>, rows: Vec<Row>) {
        if !rows.is_empty() {
            self.blocks.push(Block::Group { title: title.map(str::to_string), rows, foot: None });
        }
    }

    /// A card with a note under it.
    pub fn group_foot(&mut self, title: Option<&str>, rows: Vec<Row>, foot: &str) {
        if !rows.is_empty() {
            self.blocks.push(Block::Group { title: title.map(str::to_string), rows, foot: Some(foot.into()) });
        }
    }

    pub fn push(&mut self, b: Block) {
        self.blocks.push(b);
    }
}

/// Does `hay` (lower case) contain every word of `query`?
pub fn matches(hay: &str, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    !q.is_empty() && q.split_whitespace().all(|w| hay.contains(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_actions() {
        assert_eq!(Act::DockMode(0).with_index(2), Act::DockMode(2));
        assert_eq!(Act::Output(0).with_index(3), Act::Output(3));
        assert_eq!(Act::Mute.with_index(1), Act::Mute);
        assert_eq!(Act::Reveal(0.0).with_value(0.5), Act::Reveal(1000.0));
        assert!(Act::WidgetAdd(1, 0).same(Act::WidgetAdd(1, 0)));
        assert!(!Act::WidgetAdd(1, 0).same(Act::WidgetAdd(1, 2)));
        assert!(!Act::WidgetRemove(1, 0).same(Act::WidgetRemove(1, 2)));
        assert!(Act::Volume(0.2).same(Act::Volume(0.9)));
        assert!(Act::Admin(Key::TimeAuto, true).same(Act::Admin(Key::TimeAuto, false)));
        assert!(!Act::Admin(Key::Privacy(Device::Camera), true).same(Act::Admin(Key::Privacy(Device::Location), true)));
        assert_eq!(Act::DnsMode(1, 0).with_index(1), Act::DnsMode(1, 1));
    }

    #[test]
    fn search_words() {
        assert!(matches("key repeat rate keyboard", "repeat key"));
        assert!(!matches("key repeat rate", "mouse"));
        assert!(!matches("anything", "  "));
    }
}
