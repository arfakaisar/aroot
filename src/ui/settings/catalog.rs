//! What System Settings holds: its panes, how the sidebar groups them, their symbols and tile
//! colours, and which `ms-settings:` pages they replace.

/// One page of System Settings. The sidebar lists the top-level ones; About, Storage, Login
/// Items and Date & Time are General's sub-pages (reached by its rows, with a back button).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Pane {
    Wifi,
    Bluetooth,
    Network,
    Battery,
    General,
    Performance,
    Accessibility,
    Appearance,
    ControlCenter,
    Desktop,
    Displays,
    MenuBar,
    Spotlight,
    Wallpaper,
    Widgets,
    Notifications,
    Sound,
    Focus,
    LockScreen,
    Privacy,
    Games,
    Keyboard,
    Mouse,
    Trackpad,
    Printers,
    About,
    Storage,
    LoginItems,
    DateTime,
    Vpn,
    Users,
}

/// The sidebar: groups split by a gap (macOS order, adapted).
pub const SECTIONS: [&[Pane]; 5] = [
    &[Pane::Wifi, Pane::Bluetooth, Pane::Network, Pane::Vpn, Pane::Battery],
    &[
        Pane::General,
        Pane::Performance,
        Pane::Accessibility,
        Pane::Appearance,
        Pane::ControlCenter,
        Pane::Desktop,
        Pane::Displays,
        Pane::MenuBar,
        Pane::Spotlight,
        Pane::Wallpaper,
        Pane::Widgets,
    ],
    &[Pane::Notifications, Pane::Sound, Pane::Focus],
    &[Pane::LockScreen, Pane::Privacy, Pane::Users],
    &[Pane::Games, Pane::Keyboard, Pane::Mouse, Pane::Trackpad, Pane::Printers],
];

/// Every pane, in a fixed order (its index travels in window messages).
pub const ALL: [Pane; 31] = [
    Pane::Wifi,
    Pane::Bluetooth,
    Pane::Network,
    Pane::Battery,
    Pane::General,
    Pane::Performance,
    Pane::Accessibility,
    Pane::Appearance,
    Pane::ControlCenter,
    Pane::Desktop,
    Pane::Displays,
    Pane::MenuBar,
    Pane::Spotlight,
    Pane::Wallpaper,
    Pane::Widgets,
    Pane::Notifications,
    Pane::Sound,
    Pane::Focus,
    Pane::LockScreen,
    Pane::Privacy,
    Pane::Games,
    Pane::Keyboard,
    Pane::Mouse,
    Pane::Trackpad,
    Pane::Printers,
    Pane::About,
    Pane::Storage,
    Pane::LoginItems,
    Pane::DateTime,
    Pane::Vpn,
    Pane::Users,
];

/// macOS system colours for the symbol tiles (sRGB 0..1).
pub mod tint {
    pub type Rgb = (f32, f32, f32);
    pub const BLUE: Rgb = (0.0, 0.48, 1.0);
    pub const GREEN: Rgb = (0.20, 0.78, 0.35);
    pub const GRAY: Rgb = (0.56, 0.56, 0.58);
    pub const GRAPHITE: Rgb = (0.16, 0.16, 0.17);
    pub const RED: Rgb = (1.0, 0.23, 0.19);
    pub const PINK: Rgb = (1.0, 0.18, 0.33);
    pub const INDIGO: Rgb = (0.35, 0.34, 0.84);
    pub const CYAN: Rgb = (0.20, 0.68, 0.90);
    pub const ORANGE: Rgb = (1.0, 0.58, 0.0);
    pub const TEAL: Rgb = (0.19, 0.69, 0.78);
}

impl Pane {
    pub fn index(self) -> usize {
        ALL.iter().position(|p| *p == self).unwrap_or(0)
    }

    pub fn from_index(i: usize) -> Option<Pane> {
        ALL.get(i).copied()
    }

    pub fn title(self) -> &'static str {
        match self {
            Pane::Wifi => "Wi‑Fi",
            Pane::Bluetooth => "Bluetooth",
            Pane::Network => "Network",
            Pane::Battery => "Battery",
            Pane::General => "General",
            Pane::Performance => "Performance",
            Pane::Accessibility => "Accessibility",
            Pane::Appearance => "Appearance",
            Pane::ControlCenter => "Control Center",
            Pane::Desktop => "Desktop & Dock",
            Pane::Displays => "Displays",
            Pane::MenuBar => "Menu Bar",
            Pane::Spotlight => "Spotlight",
            Pane::Wallpaper => "Wallpaper",
            Pane::Widgets => "Widgets",
            Pane::Notifications => "Notifications",
            Pane::Sound => "Sound",
            Pane::Focus => "Focus",
            Pane::LockScreen => "Lock Screen",
            Pane::Privacy => "Privacy & Security",
            Pane::Games => "Games",
            Pane::Keyboard => "Keyboard",
            Pane::Mouse => "Mouse",
            Pane::Trackpad => "Trackpad",
            Pane::Printers => "Printers & Scanners",
            Pane::About => "About",
            Pane::Storage => "Storage",
            Pane::LoginItems => "Login Items",
            Pane::DateTime => "Date & Time",
            Pane::Vpn => "VPN",
            Pane::Users => "Users & Groups",
        }
    }

    /// Segoe Fluent Icons symbol drawn white on the tile.
    pub fn glyph(self) -> char {
        match self {
            Pane::Wifi => '\u{E701}',
            Pane::Bluetooth => '\u{E702}',
            Pane::Network => '\u{E774}',
            Pane::Battery => '\u{E83F}',
            Pane::General => '\u{E713}',
            Pane::Performance => '\u{EC4A}',
            Pane::Accessibility => '\u{E776}',
            Pane::Appearance => '\u{E790}',
            Pane::ControlCenter => '\u{E9E9}',
            Pane::Desktop => '\u{E8A9}',
            Pane::Displays => '\u{E7F4}',
            Pane::MenuBar => '\u{E700}',
            Pane::Spotlight => '\u{E721}',
            Pane::Wallpaper => '\u{E91B}',
            Pane::Widgets => '\u{ECA5}',
            Pane::Notifications => '\u{EA8F}',
            Pane::Sound => '\u{E767}',
            Pane::Focus => '\u{E708}',
            Pane::LockScreen => '\u{E72E}',
            Pane::Privacy => '\u{E8D7}',
            Pane::Games => '\u{E7FC}',
            Pane::Keyboard => '\u{E765}',
            Pane::Mouse => '\u{E962}',
            Pane::Trackpad => '\u{EFA5}',
            Pane::Printers => '\u{E749}',
            Pane::About => '\u{E946}',
            Pane::Storage => '\u{EDA2}',
            Pane::LoginItems => '\u{E7E8}',
            Pane::DateTime => '\u{E787}',
            Pane::Vpn => '\u{E705}',
            Pane::Users => '\u{E716}',
        }
    }

    pub fn tint(self) -> tint::Rgb {
        use tint::*;
        match self {
            Pane::Wifi | Pane::Bluetooth | Pane::Network | Pane::Vpn | Pane::Users | Pane::Accessibility | Pane::Displays | Pane::Privacy => BLUE,
            Pane::Battery | Pane::Games => GREEN,
            Pane::Appearance | Pane::Desktop | Pane::MenuBar | Pane::LockScreen => GRAPHITE,
            Pane::Wallpaper => CYAN,
            Pane::Widgets => TEAL,
            Pane::Notifications => RED,
            Pane::Sound => PINK,
            Pane::Focus => INDIGO,
            Pane::DateTime => BLUE,
            _ => GRAY,
        }
    }

    /// The page this one belongs to (sub-pages show a back button).
    pub fn parent(self) -> Option<Pane> {
        match self {
            Pane::About | Pane::Storage | Pane::LoginItems | Pane::DateTime => Some(Pane::General),
            _ => None,
        }
    }

    /// Words a search finds this pane by, besides its title and its rows.
    pub fn keywords(self) -> &'static str {
        match self {
            Pane::Wifi => "wifi wireless wlan network internet join password",
            Pane::Bluetooth => "bluetooth devices headphones earbuds speaker keyboard mouse controller pair",
            Pane::Network => "network ethernet ip address dns router hotspot vpn proxy firewall internet",
            Pane::Battery => "battery power energy mode saver low power charging sleep",
            Pane::General => "general about update storage apps login startup language region date time",
            Pane::Performance => "performance optimize optimise windows lighter faster tweaks telemetry diagnostic ads tips suggestions widgets background apps game recording dvr startup delay restore defaults",
            Pane::Accessibility => "accessibility motion animation contrast text size narrator magnifier zoom",
            Pane::Appearance => "appearance dark light mode accent colour color liquid glass tint highlight windows look",
            Pane::ControlCenter => "control center tray notification area menu bar extras banners",
            Pane::Desktop => "desktop dock size magnification hide minimize genie mission control switcher alt tab",
            Pane::Displays => "displays screen monitor resolution refresh brightness night shift light hdr mirror",
            Pane::MenuBar => "menu bar size glass battery percentage blend",
            Pane::Spotlight => "spotlight search find shortcut",
            Pane::Wallpaper => "wallpaper background desktop picture",
            Pane::Widgets => "widgets clock calendar month batteries weather reminders tasks desktop",
            Pane::Notifications => "notifications banners alerts apps",
            Pane::Sound => "sound volume output speakers headphones mute audio microphone input",
            Pane::Focus => "focus do not disturb quiet hours",
            Pane::LockScreen => "lock screen screen saver sign in password",
            Pane::Privacy => "privacy security location camera microphone firewall virus defender",
            Pane::Games => "games game mode anti-cheat full screen",
            Pane::Keyboard => "keyboard key repeat delay typing layout input",
            Pane::Mouse => "mouse pointer cursor speed tracking scroll wheel primary button",
            Pane::Trackpad => "trackpad touchpad gestures tap",
            Pane::Printers => "printers scanners print",
            Pane::About => "about this pc name model chip memory serial windows version",
            Pane::Storage => "storage disk drive space free",
            Pane::LoginItems => "login items startup apps autostart open at login",
            Pane::DateTime => "date time clock time zone sync server automatically",
            Pane::Vpn => "vpn virtual private network connect disconnect remote access",
            Pane::Users => "users groups accounts administrator admin password add user family",
        }
    }
}

/// The pane that replaces a `ms-settings:` page (links inside Aroot open these instead of the
/// Settings app). None = Windows' page stays.
pub fn pane_for_uri(uri: &str) -> Option<Pane> {
    let lower = uri.trim().to_lowercase();
    let page = lower.strip_prefix("ms-settings:")?;
    let page = page.split(['?', '#']).next().unwrap_or("");
    Some(match page {
        "" => Pane::General,
        "network-wifi" | "network-wifisettings" | "network-availablenetworks" => Pane::Wifi,
        "bluetooth" | "connecteddevices" | "devices" => Pane::Bluetooth,
        "network" | "network-status" | "network-ethernet" | "network-mobilehotspot" => Pane::Network,
        "batterysaver" | "batterysaver-settings" | "powersleep" => Pane::Battery,
        "about" => Pane::About,
        "storagesense" => Pane::Storage,
        "startupapps" => Pane::LoginItems,
        "dateandtime" => Pane::DateTime,
        "easeofaccess" => Pane::Accessibility,
        "colors" | "personalization" => Pane::Appearance,
        "personalization-background" => Pane::Wallpaper,
        "taskbar" => Pane::ControlCenter,
        "display" | "nightlight" => Pane::Displays,
        "sound" | "sound-devices" => Pane::Sound,
        "notifications" => Pane::Notifications,
        "quiethours" => Pane::Focus,
        "lockscreen" => Pane::LockScreen,
        "network-vpn" => Pane::Vpn,
        "otherusers" => Pane::Users,
        "privacy" => Pane::Privacy,
        "gaming-gamemode" => Pane::Games,
        "keyboard" => Pane::Keyboard,
        "mousetouchpad" => Pane::Mouse,
        "devices-touchpad" => Pane::Trackpad,
        "printers" => Pane::Printers,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pane_once() {
        for (i, p) in ALL.iter().enumerate() {
            assert_eq!(p.index(), i);
            assert_eq!(Pane::from_index(i), Some(*p));
        }
        let listed: usize = SECTIONS.iter().map(|s| s.len()).sum();
        assert_eq!(listed + ALL.iter().filter(|p| p.parent().is_some()).count(), ALL.len());
    }

    #[test]
    fn uris() {
        assert_eq!(pane_for_uri("ms-settings:network-wifi"), Some(Pane::Wifi));
        assert_eq!(pane_for_uri("MS-SETTINGS:Bluetooth"), Some(Pane::Bluetooth));
        assert_eq!(pane_for_uri("ms-settings:"), Some(Pane::General));
        assert_eq!(pane_for_uri("ms-settings:windowsupdate"), None);
        assert_eq!(pane_for_uri("https://example.com"), None);
    }
}
