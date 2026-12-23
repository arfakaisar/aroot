//! Every pane's content. Aroot's own settings sit where macOS keeps the same kind of setting;
//! Windows values come from `Live`; what has no API here opens Windows' page (rows with ↗).

use super::catalog::{tint, Pane};
use super::live::Live;
use super::model::*;
use crate::config::{Accent, Config, DockDisplay, DockMode, LookTheme, Theme, Tri, WinBackdrop, WinBorder};

thread_local! {
    /// The frame-rate permission as last read: asking costs a SAM call (a local group's
    /// members), and the pane is built on every layout (each frame of a slider drag).
    static FPS_PERMISSION: std::cell::Cell<Option<crate::system::perf::etw::Permission>> = const { std::cell::Cell::new(None) };
}

fn fps_permission() -> crate::system::perf::etw::Permission {
    FPS_PERMISSION.with(|c| {
        c.get().unwrap_or_else(|| {
            let p = crate::system::perf::etw::permission();
            c.set(Some(p));
            p
        })
    })
}

/// Read the frame-rate permission again at the next build (a pane entered, a padlock action
/// done).
pub fn forget_permission() {
    FPS_PERMISSION.with(|c| c.set(None));
}

/// What a pane is built from.
pub struct Ctx<'a> {
    pub cfg: &'a Config,
    pub live: &'a Live,
    /// The Wi‑Fi network whose password field is open.
    pub pw_for: Option<&'a str>,
    /// The adapter (LUID) whose manual DNS field is open.
    pub dns_for: Option<u64>,
}

/// Is `p` shown on this PC? (Trackpad only with a touchpad.)
pub fn applies(p: Pane, live: &Live) -> bool {
    match p {
        Pane::Trackpad => live.touchpad,
        _ => true,
    }
}

pub fn build(p: Pane, c: &Ctx) -> Page {
    let mut pg = Page::default();
    match p {
        Pane::Wifi => wifi(&mut pg, c),
        Pane::Bluetooth => bluetooth(&mut pg, c),
        Pane::Network => network(&mut pg, c),
        Pane::Battery => battery(&mut pg, c),
        Pane::General => general(&mut pg, c),
        Pane::Performance => performance(&mut pg, c),
        Pane::Accessibility => accessibility(&mut pg, c),
        Pane::Appearance => appearance(&mut pg, c),
        Pane::ControlCenter => control_center(&mut pg, c),
        Pane::Desktop => desktop(&mut pg, c),
        Pane::Displays => displays(&mut pg, c),
        Pane::MenuBar => menu_bar(&mut pg, c),
        Pane::Spotlight => spotlight(&mut pg, c),
        Pane::Wallpaper => wallpaper(&mut pg, c),
        Pane::Widgets => widgets(&mut pg, c),
        Pane::Notifications => notifications(&mut pg, c),
        Pane::Sound => sound(&mut pg, c),
        Pane::Focus => focus(&mut pg, c),
        Pane::LockScreen => lock_screen(&mut pg, c),
        Pane::Privacy => privacy(&mut pg, c),
        Pane::Games => games(&mut pg, c),
        Pane::Keyboard => keyboard(&mut pg, c),
        Pane::Mouse => mouse(&mut pg, c),
        Pane::Trackpad => trackpad(&mut pg),
        Pane::Printers => printers(&mut pg),
        Pane::About => about(&mut pg, c),
        Pane::Storage => storage(&mut pg, c),
        Pane::LoginItems => login_items(&mut pg, c),
        Pane::DateTime => date_time(&mut pg, c),
        Pane::Vpn => vpn(&mut pg, c),
        Pane::Users => users(&mut pg, c),
    }
    pg
}

/// A padlock row: a lock in front of its control; a spinner while the helper runs; its last
/// failure or result as a quiet note. While another padlock action runs, its control waits.
fn padlock(l: &Live, key: Key, row: Row) -> Row {
    let mut r = row.locked();
    match l.admin_busy {
        Some(k) if k == key => {
            let t = match key {
                Key::Update => "Installing…",
                Key::TimeSync => "Syncing…",
                _ => "",
            };
            r.ctl = Ctl::Busy(t.into());
            r.act = Act::None;
        }
        Some(_) => {
            r.ctl = match r.ctl {
                Ctl::Switch(on, _) => Ctl::Switch(on, false),
                Ctl::Button(t, _) => Ctl::Button(t, false),
                Ctl::Popup(i, s, _) => Ctl::Popup(i, s, false),
                o => o,
            };
        }
        None => {}
    }
    if let Some((k, n)) = &l.admin_note {
        if *k == key {
            r.note = n.clone();
        }
    }
    r
}

fn on_off(b: bool) -> String {
    if b { "On" } else { "Off" }.into()
}

fn loading() -> Row {
    Row::new("Loading…", Ctl::None, Act::None)
}

// ---------------------------------------------------------------- network

fn wifi(pg: &mut Page, c: &Ctx) {
    let l = c.live;
    pg.hero(Pane::Wifi, "Set up Wi‑Fi to wirelessly connect this PC to the internet. Turn on Wi‑Fi, then choose a network to join.");
    let Some(st) = &l.wifi else {
        pg.group(None, vec![loading()]);
        return;
    };
    if !st.present {
        pg.group_foot(None, vec![Row::new("Wi‑Fi", Ctl::Value("No Wi‑Fi adapter".into()), Act::None)], "This PC has no Wi‑Fi hardware, or Windows turned it off.");
        return;
    }
    let mut top = vec![Row::new("Wi‑Fi", Ctl::Switch(st.radio_on, true), Act::WifiPower).glyph('\u{E701}')];
    refused(&mut top, l.wifi_refused);
    if let Some(n) = st.connected() {
        top.push(Row::new(n.ssid.clone(), Ctl::Buttons(vec![("Details…".into(), true, false, Act::WifiDetails)]), Act::None).note("Connected").glyph(signal_glyph(n.signal)).keys("connected network"));
    }
    pg.group(None, top);
    if let Some(d) = &l.wifi_details {
        let mut rows = Vec::new();
        for (k, v) in [("IP address", &d.ip), ("Router", &d.router), ("Security", &d.security), ("BSSID", &d.bssid), ("Channel", &d.channel)] {
            if !v.is_empty() {
                rows.push(Row::new(k, Ctl::Value(v.clone()), Act::None));
            }
        }
        if d.tx_mbps > 0 {
            rows.push(Row::new("Transmit rate", Ctl::Value(format!("{} Mbps", d.tx_mbps)), Act::None));
        }
        if let Some(r) = d.rssi {
            rows.push(Row::new("Signal", Ctl::Value(format!("{r} dBm")), Act::None));
        }
        rows.push(Row::new(
            "",
            Ctl::Buttons(vec![("Disconnect".into(), true, false, Act::WifiDisconnect), ("Forget This Network…".into(), true, false, Act::WifiForget)]),
            Act::None,
        ));
        pg.group(Some("Details"), rows);
    }
    if !st.radio_on {
        return;
    }
    let mut rows = Vec::new();
    for (i, n) in st.nets.iter().enumerate().filter(|(_, n)| !n.connected) {
        let busy = l.wifi_busy.as_deref() == Some(n.ssid.as_str());
        let mut r = if busy {
            Row::new(n.ssid.clone(), Ctl::Busy("Joining…".into()), Act::None)
        } else {
            Row::new(n.ssid.clone(), Ctl::Button("Connect".into(), true), Act::WifiJoin(i))
        };
        r = r.glyph(signal_glyph(n.signal));
        if let Some((ssid, why)) = &l.wifi_error {
            if *ssid == n.ssid {
                r = r.note(why.clone());
            }
        }
        if r.note.is_empty() {
            r = r.note(if !n.profile.is_empty() { "Known network" } else if n.secure { "Secured" } else { "Open" });
        }
        rows.push(r);
        if c.pw_for == Some(n.ssid.as_str()) {
            rows.push(Row::new("Password", Ctl::Field("Password"), Act::None).keys("password"));
            rows.push(Row::new("", Ctl::Buttons(vec![("Cancel".into(), true, false, Act::WifiCancel), ("Join".into(), true, true, Act::WifiPassword)]), Act::None));
        }
    }
    if rows.is_empty() {
        if st.scanning {
            rows.push(Row::new("Searching for networks", Ctl::Busy(String::new()), Act::None));
        } else {
            pg.group_foot(
                Some("Other Networks"),
                vec![Row::new("No networks found", Ctl::None, Act::None), Row::link("Location access for desktop apps", "ms-settings:privacy-location").keys("location consent scan")],
                "Since Windows 11 24H2 a Wi‑Fi scan needs “Let desktop apps access your location”. Without it Windows lists no networks.",
            );
        }
    }
    pg.group(Some("Other Networks"), rows);
    pg.group(None, vec![Row::link("Known networks and advanced options", "ms-settings:network-wifisettings").keys("known networks hidden random hardware addresses")]);
}

/// A radio switch (the last row so far) Windows refused: why under it, and a row to Windows' page.
fn refused(rows: &mut Vec<Row>, r: Option<crate::system::radio::Refusal>) {
    let Some(r) = r else { return };
    if let Some(sw) = rows.last_mut() {
        sw.note = r.text();
    }
    rows.push(Row::link("Open Settings…", r.page()).keys("airplane mode privacy radios"));
}

fn signal_glyph(q: u32) -> char {
    match q {
        0..=25 => '\u{E872}',
        26..=50 => '\u{E873}',
        51..=75 => '\u{E874}',
        _ => '\u{E701}',
    }
}

fn bluetooth(pg: &mut Page, c: &Ctx) {
    use crate::system::devices::BtKind;
    let l = c.live;
    pg.hero(Pane::Bluetooth, "Connect to accessories you can use for activities such as streaming music, typing and gaming.");
    let radio = match l.bt {
        None => Row::new("Bluetooth", Ctl::Switch(false, false), Act::BtPower).note("Checking…"),
        Some(None) => Row::new("Bluetooth", Ctl::Value("Not available".into()), Act::None).note("This PC has no Bluetooth radio, or it is turned off in Windows"),
        Some(Some(on)) => Row::new("Bluetooth", Ctl::Switch(on, true), Act::BtPower).note(if on { "This PC is discoverable as long as Bluetooth Settings in Windows is open" } else { "" }),
    };
    let mut top = vec![radio.glyph('\u{E702}')];
    refused(&mut top, l.bt_refused);
    pg.group(None, top);
    if l.bt != Some(Some(true)) {
        return;
    }
    let mut rows = Vec::new();
    match &l.bt_devs {
        None => rows.push(loading()),
        Some(None) => rows.push(Row::new("Windows couldn’t list your devices", Ctl::None, Act::None)),
        Some(Some(list)) if list.is_empty() => rows.push(Row::new("No devices", Ctl::None, Act::None)),
        Some(Some(list)) => {
            for (i, d) in list.iter().enumerate() {
                let g = match d.kind {
                    BtKind::Headphones => '\u{E7F6}',
                    BtKind::Speaker => '\u{E7F5}',
                    BtKind::Keyboard => '\u{E765}',
                    BtKind::Mouse => '\u{E962}',
                    BtKind::Gamepad => '\u{E7FC}',
                    BtKind::Phone => '\u{E8EA}',
                    BtKind::Computer => '\u{E7F8}',
                    BtKind::Watch => '\u{E916}',
                    BtKind::Other => '\u{E702}',
                };
                let state = if d.connected { "Connected" } else { "Not Connected" };
                let ctl = if d.audio { Ctl::Button(if d.connected { "Disconnect" } else { "Connect" }.into(), true) } else { Ctl::Value(state.into()) };
                let mut r = Row::new(d.name.clone(), ctl, Act::BtConnect(i)).glyph(g);
                if d.audio {
                    r = r.note(state);
                }
                rows.push(r);
            }
        }
    }
    pg.group(Some("My Devices"), rows);
    pg.group_foot(
        Some("Nearby Devices"),
        vec![Row::link("Add a device…", "ms-settings:bluetooth").keys("pair nearby new")],
        "Pairing also works from Control Center › Bluetooth.",
    );
}

fn network(pg: &mut Page, c: &Ctx) {
    let l = c.live;
    pg.hero(Pane::Network, "Your connections to the internet and to other networks, and what this PC shares with them.");
    match &l.slow {
        None => pg.group(None, vec![loading()]),
        Some(s) => {
            let mut rows = Vec::new();
            for a in &s.adapters {
                let st = if a.up { "Connected" } else { "Not Connected" };
                let mut r = Row::new(a.name.clone(), Ctl::Value(st.into()), Act::None).glyph(if a.wifi { '\u{E701}' } else { '\u{E839}' }).note(a.desc.clone());
                if a.up && !a.ipv4.is_empty() {
                    r = r.note(format!("{} · {}", a.ipv4.join(", "), a.desc));
                }
                rows.push(r);
            }
            if rows.is_empty() {
                rows.push(Row::new("No network adapters", Ctl::None, Act::None));
            }
            pg.group(None, rows);
            for a in s.adapters.iter().filter(|a| a.up) {
                let mut rows = Vec::new();
                if let Some(lk) = l.link.as_ref().filter(|lk| lk.name == a.name && !lk.speed.is_empty()) {
                    rows.push(Row::new("Link speed", Ctl::Value(lk.speed.clone()), Act::None));
                }
                rows.push(Row::new("IP address", Ctl::Value(a.ipv4.join(", ")), Act::None).keys("ipv4"));
                let idx = s.adapters.iter().position(|x| x.luid == a.luid).unwrap_or(0).min(255) as u8;
                let manual = a.dns_manual || c.dns_for == Some(a.luid);
                let servers = a.dns.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
                let dns = Row::new("DNS servers", Ctl::Popup(vec!["Automatic".into(), "Manual".into()], manual as usize, true), Act::DnsMode(idx, 0)).note(if servers.is_empty() { "None".to_string() } else { servers }).keys("dns manual automatic static resolver");
                rows.push(padlock(l, Key::Dns, dns));
                if c.dns_for == Some(a.luid) {
                    rows.push(Row::new("Servers", Ctl::Field("1.1.1.1, 8.8.8.8"), Act::DnsApply).keys("dns"));
                    rows.push(Row::new("", Ctl::Buttons(vec![("Cancel".into(), true, false, Act::DnsCancel), ("Apply".into(), true, true, Act::DnsApply)]), Act::None).locked());
                }
                if !a.mac.is_empty() {
                    rows.push(Row::new("Hardware address", Ctl::Value(a.mac.clone()), Act::None).keys("mac"));
                }
                rows.push(Row::link("Edit IP settings…", "ms-settings:network-advancedsettings").keys("static ip manual address"));
                pg.group(Some(&a.name), rows);
            }
        }
    }
    let hs = match &l.hotspot {
        None => Row::new("Mobile Hotspot", Ctl::Switch(false, false), Act::Hotspot).note("Checking…"),
        Some(h) if !h.supported => Row::new("Mobile Hotspot", Ctl::Value("Not available".into()), Act::None).note(h.note.clone()),
        Some(h) => {
            let mut note = if h.on { format!("“{}” · {} of {} devices", h.ssid, h.clients, h.max) } else { "Share this PC’s internet connection over Wi‑Fi".into() };
            if !h.note.is_empty() {
                note = h.note.clone();
            }
            Row::new("Mobile Hotspot", Ctl::Switch(h.on, true), Act::Hotspot).note(note)
        }
    };
    pg.group(Some("Sharing"), vec![hs.keys("tethering share internet")]);
    pg.group(
        Some("Other Services"),
        vec![
            Row::go("VPN", "", Pane::Vpn).keys("virtual private network"),
            Row::link("Proxy", "ms-settings:network-proxy"),
            Row::link("Firewall", "windowsdefender://network/").keys("firewall"),
            Row::link("Advanced network settings", "ms-settings:network-advancedsettings").keys("adapters reset"),
        ],
    );
}

fn battery(pg: &mut Page, c: &Ctx) {
    let l = c.live;
    pg.hero(Pane::Battery, "See your battery level and choose how this PC balances performance and battery life.");
    let mut rows = Vec::new();
    match &l.battery {
        Some(b) => {
            let state = if b.charging {
                "Charging"
            } else if b.ac {
                "On power adapter"
            } else {
                "On battery"
            };
            let mut note = state.to_string();
            if let Some(s) = b.secs_left.filter(|_| !b.ac) {
                note = format!("{state} · about {}:{:02} left", s / 3600, (s % 3600) / 60);
            }
            rows.push(Row::new("Battery level", Ctl::Value(format!("{}%", b.percent)), Act::None).note(note).glyph('\u{E83F}'));
            rows.push(Row::new("Battery saver", Ctl::Value(on_off(b.saver)), Act::None).keys("energy saver low power"));
        }
        None => rows.push(Row::new("Power", Ctl::Value("Power adapter".into()), Act::None).note("This PC has no battery").glyph('\u{E83E}')),
    }
    if let Some(m) = l.power_mode {
        let sel = m.unwrap_or(1);
        rows.push(
            Row::new("Energy mode", Ctl::Popup(vec!["Low Power".into(), "Automatic".into(), "High Power".into()], sel, true), Act::PowerMode(0))
                .note("Windows’ power mode: best efficiency, balanced or best performance")
                .keys("power mode efficiency performance balanced"),
        );
    }
    pg.group(None, rows);
    pg.group(
        Some("Options"),
        vec![
            Row::link("Screen and sleep", "ms-settings:powersleep").keys("sleep timeout turn off display lid"),
            Row::link("Energy saver", "ms-settings:batterysaver").keys("battery saver"),
            Row::link("Battery usage", "ms-settings:batterysaver-usagedetails").keys("apps usage"),
        ],
    );
}

// ---------------------------------------------------------------- General and its pages

fn general(pg: &mut Page, c: &Ctx) {
    use tint::*;
    let cfg = c.cfg;
    let l = c.live;
    pg.hero(Pane::General, "Manage your overall setup and preferences for this PC, such as software updates, storage, login items, language and more.");
    pg.group(
        None,
        vec![
            Row::go("About", "", Pane::About).tile('\u{E946}', GRAY).keys("pc name model specifications"),
            Row::link("Software Update", "ms-settings:windowsupdate").tile('\u{E895}', GRAY).keys("windows update upgrade"),
            padlock(l, Key::Update, Row::new("Install Updates", Ctl::Button("Install…".into(), true), Act::Admin(Key::Update, true)).tile('\u{E896}', GRAY).keys("windows update download install pending")),
            Row::go("Storage", "", Pane::Storage).tile('\u{EDA2}', GRAY).keys("disk space"),
        ],
    );
    pg.group(
        None,
        vec![
            Row::link("Apps", "ms-settings:appsfeatures").tile('\u{E71D}', BLUE).keys("installed apps uninstall"),
            Row::link("Default Apps", "ms-settings:defaultapps").tile('\u{E7AC}', BLUE).keys("browser file types open with"),
            Row::go("Login Items", "", Pane::LoginItems).tile('\u{E7E8}', GRAY).keys("startup apps open at login"),
            Row::link("Sharing", "ms-settings:crossdevice").tile('\u{E72D}', BLUE).keys("nearby sharing"),
        ],
    );
    pg.group(
        None,
        vec![
            Row::link("Language & Region", "ms-settings:regionlanguage").tile('\u{E775}', BLUE).keys("locale format country"),
            Row::go("Date & Time", "", Pane::DateTime).tile('\u{E787}', BLUE).keys("clock time zone"),
            Row::link("Users", "ms-settings:otherusers").tile('\u{E716}', GRAY).keys("accounts family other users"),
            Row::link("Your Info", "ms-settings:yourinfo").tile('\u{E77B}', GRAY).keys("account picture microsoft"),
        ],
    );
    pg.group_foot(Some("Windows Integration"), windows_integration_rows(cfg, l), "Aroot draws what you see; Windows keeps running underneath.");
    pg.group(
        Some("Aroot"),
        vec![
            Row::new("Version", Ctl::Button("Check for Updates…".into(), true), Act::CheckUpdates).note(format!("Aroot {}", crate::system::update::VERSION)).keys("about aroot update upgrade release"),
            Row::new("Open Aroot at login", Ctl::Switch(l.autostart, true), Act::Autostart).keys("autostart startup"),
            Row::new("Welcome to Aroot", Ctl::Button("Show…".into(), true), Act::Welcome).note("The first steps again: look, Dock, menu bar, permissions").keys("welcome setup tour getting started first run"),
            Row::new("Workflow settings", Ctl::Button("Edit…".into(), true), Act::EditWorkflow).note("Projects, dates, Quick Capture"),
            Row::new("All Aroot settings", Ctl::Button("Edit…".into(), true), Act::EditConfig).note("config.ini, for keys not shown here").keys("config ini advanced"),
            Row::new("Settings folder", Ctl::Button("Show…".into(), true), Act::OpenFolder).note("Logs and config files").keys("logs folder"),
        ],
    );
}

// ---- Windows integration (ADR-023) -------------------------------------------------------
fn windows_integration_rows(cfg: &Config, l: &Live) -> Vec<Row> {
    // The notification takeover waits for Windows' own prompts: a spinner meanwhile, and the
    // reason when it didn't come on.
    let ctl = if l.notify_busy { Ctl::Busy("Turning on…".into()) } else { Ctl::Switch(cfg.notify_takeover, true) };
    let note = match &l.notify_error {
        _ if l.notify_busy => "Answer Windows’ prompts to finish",
        Some(e) if !cfg.notify_takeover && e.contains("not granted") => "Not on: Windows needs your permission (Privacy & security › Notifications)",
        Some(_) if !cfg.notify_takeover => "Couldn’t turn it on. The log in the settings folder says why.",
        _ => "Every app’s notifications as Aroot banners. Windows asks once for permission.",
    };
    vec![
        Row::new("Hide the Windows taskbar", Ctl::Switch(cfg.hide_taskbar, true), Act::HideTaskbar).note("Restored when Aroot quits").keys("taskbar"),
        // The switch follows config.ini `takeover` (ADR-023); a sign-out finishes a change.
        Row::new("Take over Windows shortcuts", Ctl::Switch(cfg.takeover, true), Act::Integration(0)).note("Win+S, Win+D, Win+A and Win+N open Aroot’s Spotlight, desktop and panels. Takes effect after you sign out.").keys("win key hotkeys shortcuts takeover"),
        // config.ini `notify_takeover` (ADR-023); the first switch-on asks for an administrator once.
        Row::new("Show all notifications in Aroot", ctl, Act::Integration(1)).note(note).keys("toasts banners notification center"),
    ]
}

fn about(pg: &mut Page, c: &Ctx) {
    let Some(s) = &c.live.slow else {
        pg.group(None, vec![loading()]);
        return;
    };
    let a = &s.about;
    let glyph = if a.laptop { '\u{E7F8}' } else { '\u{E7F4}' };
    let title = if a.model.is_empty() { "This PC".to_string() } else { a.model.clone() };
    pg.push(Block::Hero { glyph, tint: tint::GRAY, title, text: a.subtitle.clone() });
    let mut rows = Vec::new();
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    if !name.is_empty() {
        rows.push(Row::new("Name", Ctl::Value(name), Act::None).keys("computer name pc name"));
    }
    for (k, v) in &a.rows {
        rows.push(Row::new(k.clone(), Ctl::Value(v.replace('\n', ", ")), Act::None));
    }
    pg.group(None, rows);
    pg.group(
        None,
        vec![
            Row::link("Rename this PC", "ms-settings:about").keys("rename"),
            Row::link("System Report…", "msinfo32.exe").keys("system information msinfo"),
            Row::link("Activation", "ms-settings:activation").keys("product key license"),
        ],
    );
}

fn storage(pg: &mut Page, c: &Ctx) {
    let Some(s) = &c.live.slow else {
        pg.group(None, vec![loading()]);
        return;
    };
    let mut rows = Vec::new();
    for d in &s.drives {
        let used = 1.0 - d.free as f32 / d.total.max(1) as f32;
        let text = format!("{} available of {}", crate::system::prefs::bytes_text(d.free), crate::system::prefs::bytes_text(d.total));
        rows.push(Row::new(d.name.clone(), Ctl::Meter(used), Act::None).note(text).glyph('\u{EDA2}'));
    }
    if rows.is_empty() {
        rows.push(Row::new("No drives found", Ctl::None, Act::None));
    }
    pg.group(None, rows);
    pg.group(None, vec![Row::link("Storage Sense and cleanup", "ms-settings:storagesense").keys("cleanup recommendations temporary files")]);
}

fn login_items(pg: &mut Page, c: &Ctx) {
    pg.group(None, vec![Row::new("Aroot", Ctl::Switch(c.live.autostart, true), Act::Autostart).note("Open Aroot at login").keys("autostart")]);
    let Some(s) = &c.live.slow else {
        pg.group(None, vec![loading()]);
        return;
    };
    // This user's items switch here (HKCU StartupApproved, as Task Manager does); items for all
    // users need an administrator, so they stay with Windows' Startup apps.
    let rows: Vec<Row> = s
        .login
        .iter()
        .enumerate()
        .filter(|(_, it)| !it.label.eq_ignore_ascii_case("aroot"))
        .map(|(i, it)| {
            if it.toggleable() {
                Row::new(it.label.clone(), Ctl::Switch(it.on, true), Act::LoginItem(i)).note("This user")
            } else {
                Row::new(it.label.clone(), Ctl::Value(on_off(it.on)), Act::None).note(if it.user() { "This user, runs once" } else { "All users" })
            }
        })
        .collect();
    pg.group_foot(Some("Open at Login"), rows, "Items for all users are switched in Windows’ Startup apps.");
    pg.group(None, vec![Row::link("Startup apps", "ms-settings:startupapps")]);
}

// ---- Performance (ADR-023, vault: Windows Tuning) -------------------------------------------

fn performance(pg: &mut Page, c: &Ctx) {
    use crate::system::tune::{self, Scope, State};
    pg.hero(Pane::Performance, "Make Windows lighter under Aroot. Each switch changes a few Windows settings and saves what was there first, so Restore puts them back exactly.");
    let Some(s) = &c.live.slow else {
        pg.group(None, vec![loading()]);
        return;
    };
    let busy = tune::busy();
    let state = |i: usize| s.tune.get(i).map(|x| x.state).unwrap_or(State::Off);
    let row = |i: usize, t: &'static tune::Tweak| {
        let st = state(i);
        let blocked = t.not_on_insider && s.insider;
        let note = if blocked {
            "Not on Windows Insider builds: they need optional diagnostic data.".to_string()
        } else {
            let partly = if st == State::Partial { "Partly set now. " } else { "" };
            format!("{partly}{} {}", t.about, t.after.text()).trim_end().to_string()
        };
        let r = Row::new(t.title, Ctl::Switch(st == State::On, !busy && !blocked), Act::Tune(i as u8)).note(note).keys(t.effect);
        if t.scope == Scope::Machine { r.glyph('\u{E72E}') } else { r }
    };
    let cat = tune::catalog();
    let user: Vec<Row> = cat.iter().enumerate().filter(|(_, t)| t.scope == Scope::User).map(|(i, t)| row(i, t)).collect();
    pg.group_foot(Some("This User"), user, "No administrator needed.");
    let mut admin: Vec<Row> = cat.iter().enumerate().filter(|(_, t)| t.scope == Scope::Machine).map(|(i, t)| row(i, t)).collect();
    let any_off = cat.iter().enumerate().any(|(i, t)| t.scope == Scope::Machine && state(i) != State::On && !(t.not_on_insider && s.insider));
    admin.push(Row::new("", Ctl::Buttons(vec![("Turn On All…".into(), any_off && !busy, false, Act::TuneAdminAll)]), Act::None));
    pg.group_foot(
        Some("Requires Administrator"),
        admin,
        "Each change asks for an administrator. Nothing games rely on is touched.",
    );
    let saved = s.tune.iter().any(|x| x.saved);
    pg.group_foot(
        None,
        vec![Row::new("Restore Windows Defaults", Ctl::Button("Restore…".into(), saved && !busy), Act::TuneRestore).keys("undo reset revert")],
        "Puts back every setting changed here exactly as it was.",
    );
}

fn date_time(pg: &mut Page, c: &Ctx) {
    let Some(s) = &c.live.slow else {
        pg.group(None, vec![loading()]);
        return;
    };
    let l = c.live;
    let mut rows = Vec::new();
    if let Some(a) = s.time_auto {
        rows.push(padlock(l, Key::TimeAuto, Row::new("Set time and date automatically", Ctl::Switch(a, true), Act::Admin(Key::TimeAuto, !a)).keys("ntp internet time")));
        let server = if s.time_server.is_empty() { "time.windows.com".to_string() } else { s.time_server.clone() };
        rows.push(padlock(l, Key::TimeSync, Row::new("Source", Ctl::Button("Sync Now".into(), a), Act::Admin(Key::TimeSync, true)).note(server).keys("sync now time server ntp resync")));
    }
    pg.group(None, rows);
    let mut rows = Vec::new();
    if let Some(a) = s.tz_auto {
        rows.push(padlock(l, Key::TzAuto, Row::new("Set time zone automatically using your current location", Ctl::Switch(a, true), Act::Admin(Key::TzAuto, !a)).keys("time zone location")));
    }
    rows.push(Row::new("Time zone", Ctl::Value(s.time_zone.clone()), Act::None));
    pg.group(None, rows);
    pg.group(None, vec![Row::link("Date & time settings", "ms-settings:dateandtime").keys("clock set manually format")]);
}

// ---------------------------------------------------------------- look and behaviour

fn accessibility(pg: &mut Page, c: &Ctx) {
    let cfg = c.cfg;
    let inp = &c.live.input;
    pg.hero(Pane::Accessibility, "Personalise this PC for your individual needs: motion, contrast, text size and more.");
    let rm = match cfg.reduce_motion {
        Tri::Auto => 0,
        Tri::On => 1,
        Tri::Off => 2,
    };
    pg.group(
        Some("Display"),
        vec![
            Row::new("Reduce motion", Ctl::Seg(vec!["Auto", "On", "Off"], rm, 180.0), Act::ReduceMotion(0)).note("Aroot’s animations; Auto follows Windows").keys("animation"),
            Row::new("Animation effects in Windows", Ctl::Switch(inp.animations, true), Act::Animations).keys("animations motion"),
            Row::new("Reduce transparency", Ctl::Link(on_off(!inp.transparency)), Act::Win("ms-settings:easeofaccess-visualeffects")).keys("transparency effects"),
            Row::new("Contrast themes", Ctl::Link(on_off(inp.high_contrast)), Act::Win("ms-settings:easeofaccess-highcontrast")).keys("high contrast"),
            Row::link("Text size", "ms-settings:easeofaccess-display").keys("larger text font"),
        ],
    );
    pg.group(
        Some("Vision"),
        vec![
            Row::link("Narrator", "ms-settings:easeofaccess-narrator").keys("screen reader voiceover"),
            Row::link("Magnifier", "ms-settings:easeofaccess-magnifier").keys("zoom"),
            Row::link("Pointer and touch", "ms-settings:easeofaccess-mousepointer").keys("cursor size"),
        ],
    );
    pg.group(Some("Hearing"), vec![Row::link("Captions", "ms-settings:easeofaccess-closedcaptioning"), Row::link("Mono audio", "ms-settings:easeofaccess-audio")]);
}

fn appearance(pg: &mut Page, c: &Ctx) {
    let cfg = c.cfg;
    // macOS order: Light, Dark, Auto (the `Act::Theme` index).
    let th = match cfg.theme {
        Theme::Light => 0,
        Theme::Dark => 1,
        Theme::Auto => 2,
    };
    let sel = Accent::SWATCHES.iter().position(|a| *a == cfg.accent).unwrap_or(0);
    let hl = Accent::SWATCHES.iter().position(|a| *a == cfg.highlight).unwrap_or(0);
    let ist = crate::config::WidgetStyle::ALL.iter().position(|x| *x == cfg.icon_style).unwrap_or(0);
    let hl_names: Vec<String> = Accent::SWATCHES.iter().map(|a| if *a == Accent::Auto { "Automatic".to_string() } else { swatch_name(*a).to_string() }).collect();
    pg.group(
        None,
        vec![
            Row::new("Appearance", Ctl::Pictures(Pics::Appearance, th), Act::Theme(0)).keys("dark mode light mode theme auto"),
            Row::new("Accent colour", Ctl::Swatches(sel), Act::Accent(0)).note(swatch_name(cfg.accent)).keys("color"),
            Row::new("Highlight colour", Ctl::Popup(hl_names, hl, true), Act::Highlight(0)).note("Selected text").keys("color highlight selection"),
            Row::new("Icon style", Ctl::Pictures(Pics::IconStyle, ist), Act::IconStyle(0)).note("Dock, Spotlight, app switcher").keys("icons dark clear tinted app icons in the dock spotlight switcher"),
            Row::new("Font", Ctl::Popup(vec!["Inter".into(), "Segoe UI".into()], usize::from(!cfg.font_inter), true), Act::Font(0))
                .note("Aroot’s own text; changing it restarts Aroot")
                .keys("font typeface text inter segoe sf pro"),
        ],
    );
    pg.push(Block::Glass(cfg.glass_tint));
    pg.group(
        None,
        vec![Row::new("Coloured glass edge", Ctl::Switch(cfg.glass_prism, cfg.liquid_glass), Act::GlassPrism)
            .note("The rim splits light like a prism. Needs Liquid Glass")
            .keys("color rim rainbow prism chromatic liquid glass")],
    );
    let lt = match cfg.look_theme {
        LookTheme::Keep => 0,
        LookTheme::Light => 1,
        LookTheme::Dark => 2,
    };
    let saved = crate::system::look::has_backup();
    let any = cfg.look_theme != LookTheme::Keep || cfg.look_accent || cfg.look_cursors || cfg.look_wallpaper;
    let note = if saved { "Restore puts back what Windows had before" } else { "Windows’ current look is saved first" };
    pg.group(
        Some("macOS look"),
        vec![
            Row::new("Windows appearance", Ctl::Seg(vec!["Keep", "Light", "Dark"], lt, 180.0), Act::LookTheme(0)).note("Light or Dark in Windows and its apps").keys("dark mode"),
            Row::new("Accent colour", Ctl::Switch(cfg.look_accent, true), Act::LookAccent).note("Your accent colour in Windows; title bars stay neutral"),
            Row::new("Pointers", Ctl::Switch(cfg.look_cursors, true), Act::LookCursors).note("Aroot’s macOS-style pointer set").keys("cursor"),
            Row::new("Wallpaper", Ctl::Switch(cfg.look_wallpaper, true), Act::LookWallpaper).note("Aroot’s wave wallpaper, dark in Dark mode"),
            Row::new("Apply to Windows", Ctl::Buttons(vec![("Restore".into(), saved, false, Act::LookRestore), ("Apply".into(), any, true, Act::LookApply)]), Act::None).note(note),
        ],
    );
    let on = cfg.window_style;
    let border = WinBorder::ALL.iter().position(|x| *x == cfg.window_border).unwrap_or(0);
    let backdrop = WinBackdrop::ALL.iter().position(|x| *x == cfg.window_backdrop).unwrap_or(0);
    pg.group_foot(
        Some("Windows"),
        vec![
            Row::new("Window style", Ctl::Switch(on, true), Act::WinStyle).note("Other apps’ windows, through Windows’ own window settings"),
            Row::new("Show window buttons as traffic lights", Ctl::Switch(cfg.traffic_lights, true), Act::TrafficLights).note("Close, minimize and zoom as Mac lights, in place of Windows’ buttons").keys("traffic lights close minimize zoom window buttons caption title bar"),
            Row::new("Traffic lights on apps with their own title bar", Ctl::Switch(cfg.traffic_lights_selfdrawn, cfg.traffic_lights), Act::TrafficSelfdrawn).note("Browsers, Explorer, Terminal: the lights cover their own window buttons").keys("traffic lights browser chrome edge explorer terminal own title bar"),
            Row::new("Rounded corners", Ctl::Switch(cfg.window_corners, on), Act::WinCorners),
            Row::new("Title bars follow appearance", Ctl::Switch(cfg.window_titlebars, on), Act::WinTitlebars).note("Neutral, dark in Dark mode; never the accent"),
            Row::new("Border", Ctl::Popup(vec!["Hairline".into(), "None".into(), "Default".into()], border, on), Act::WinBorder(0)),
            Row::new("Backdrop", Ctl::Popup(vec!["Off".into(), "Mica".into(), "Acrylic".into()], backdrop, on), Act::WinBackdrop(0)).note("Shows only where an app lets it through").keys("mica acrylic"),
        ],
        "Games and full-screen windows are never touched; everything goes back when this is off or Aroot quits.",
    );
    // Native title bars: apps with their own switch for the system title bar (installed ones).
    let apps: Vec<Row> = c
        .live
        .apptitle
        .iter()
        .enumerate()
        .filter(|(_, a)| a.installed)
        .map(|(i, a)| {
            let note = if a.running { format!("Quit {} first, then turn this on or off", a.name) } else { String::new() };
            Row::new(a.name, Ctl::Switch(a.on, true), Act::AppTitle(i as u8)).note(note).keys("native title bar titlebar caption tabs app")
        })
        .collect();
    pg.group_foot(Some("Native title bars"), apps, "Lets Aroot draw the macOS title bar. Quit the app first; it takes effect next launch.");
}

/// What the selected swatch is called (the accent row's note).
fn swatch_name(a: Accent) -> &'static str {
    match a {
        Accent::Auto => "Multicolour: follows the Windows accent",
        Accent::System => "The Windows accent",
        Accent::Blue => "Blue",
        Accent::Purple => "Purple",
        Accent::Pink => "Pink",
        Accent::Red => "Red",
        Accent::Orange => "Orange",
        Accent::Yellow => "Yellow",
        Accent::Green => "Green",
        Accent::Graphite => "Graphite",
    }
}

fn control_center(pg: &mut Page, c: &Ctx) {
    let cfg = c.cfg;
    pg.hero(Pane::ControlCenter, "Choose what appears in the menu bar beside Control Center.");
    pg.group(Some("Battery"), vec![Row::new("Show percentage", Ctl::Switch(cfg.battery_percent, true), Act::BatteryPct).keys("battery percentage menu bar")]);
    pg.group_foot(
        Some("Menu Bar Extras"),
        vec![Row::new("Tray icons in the menu bar", Ctl::Switch(cfg.tray_host, cfg.hide_taskbar && cfg.menubar), Act::TrayHost)
            .note(if cfg.hide_taskbar { "Apps’ notification-area icons" } else { "Needs the Windows taskbar hidden (General)" })
            .keys("tray notification area icons"),
            Row::new("Single-colour icons", Ctl::Switch(cfg.tray_monochrome, cfg.tray_host), Act::TrayMono)
                .note("Tray icons in the menu bar’s text colour, like macOS")
                .keys("tray monochrome template icons colour color")],
        "Choose which icons show from the « chevron next to them in the menu bar.",
    );
    pg.group_foot(
        Some("Live Activities"),
        vec![
            Row::new("Show in the menu bar", Ctl::Switch(cfg.live_capsule, cfg.menubar), Act::LiveCapsule).note("A running timer, music, headphones that connect").keys("live activity capsule timer countdown airpods battery"),
            Row::new("Music", Ctl::Switch(cfg.live_music, cfg.menubar && cfg.live_capsule), Act::LiveMusic).note("Artwork and title of what plays").keys("now playing song spotify"),
        ],
        "Start a timer from the clock’s menu (right click), or type “timer 10 min” in Spotlight.",
    );
    pg.group(None, vec![Row::link("Windows Quick Settings", "ms-settings:taskbar").keys("taskbar corner icons")]);
}

fn desktop(pg: &mut Page, c: &Ctx) {
    let cfg = c.cfg;
    let size = ((cfg.icon_size - 32.0) / (96.0 - 32.0)).clamp(0.0, 1.0);
    let mag_on = cfg.magnification > 1.01;
    let mag = ((cfg.magnification - 1.2) / (2.5 - 1.2)).clamp(0.0, 1.0);
    let mode = match cfg.dock_mode {
        DockMode::Smart => 0,
        DockMode::Always => 1,
        DockMode::AutoHide => 2,
    };
    let rv = (cfg.reveal_delay_ms as f32 / 2000.0).clamp(0.0, 1.0);
    pg.group_foot(
        Some("Dock"),
        vec![
            Row::new("Size", Ctl::Slider(size, true, 220.0, Some(('\u{E71F}', '\u{E71E}'))), Act::IconSize(0.0)).keys("dock size icons"),
            Row::new("Magnification", Ctl::Switch(mag_on, true), Act::MagOn),
            Row::new("Magnified size", Ctl::Slider(mag, mag_on, 220.0, None), Act::Mag(0.0)),
            Row::new("Minimize windows using", Ctl::Popup(vec!["Genie Effect".into(), "Scale Effect".into()], if cfg.genie { 0 } else { 1 }, true), Act::Minimize(0)).keys("genie scale"),
            Row::new("Automatically hide and show the Dock", Ctl::Popup(vec!["When Windows Overlap".into(), "Never".into(), "Always".into()], mode, true), Act::DockMode(0)).keys("autohide smart"),
            dock_display_row(cfg),
            Row::new("Reveal delay", Ctl::Slider(rv, cfg.dock_mode != DockMode::Always, 180.0, None), Act::Reveal(0.0)).note(format!("{} ms", cfg.reveal_delay_ms)),
            Row::new("Show window previews", Ctl::Switch(cfg.window_previews, true), Act::Previews).keys("thumbnails"),
            Row::new("Pour menus out of the Dock", Ctl::Switch(cfg.glass_pour, cfg.liquid_glass), Act::GlassPour).note("Menus, folders and previews rise from its glass like a drop. Needs Liquid Glass").keys("liquid glass animation drop stack"),
            Row::new("Show badges and progress", Ctl::Switch(cfg.dock_badges, cfg.tray_host && cfg.hide_taskbar), Act::DockBadges).note("What apps show on the Windows taskbar, and their buttons in window previews").keys("unread count download play pause mute thumbnail buttons"),
            Row::new("Icon shape", Ctl::Popup(vec!["Original".into(), "Uniform".into()], cfg.squircle_icons as usize, true), Act::Squircle(0)).note("Uniform fits square icons into one shape").keys("squircle"),
        ],
        "Keep or remove apps from the Dock itself: drag them, or use Options in an icon’s menu.",
    );
    let any = !cfg.widget_items.is_empty() && cfg.widgets;
    pg.group(
        Some("Desktop & Widgets"),
        vec![
            Row::go("Widgets", if any { "On" } else { "Off" }, Pane::Widgets).keys("desktop widgets"),
            widgets_display_row(cfg, any),
            Row::new("Show desktop icons", Ctl::Switch(cfg.desktop_icons, true), Act::DesktopIcons).note("The items of your Desktop folder"),
        ],
    );
    let sw = cfg.switcher_hotkey.trim().to_lowercase();
    let sw_i = if crate::ui::switcher::hotkey_off(&sw) {
        2
    } else if sw == "alt+`" {
        1
    } else {
        0
    };
    let sw_note = match crate::ui::switcher::hotkey_note() {
        _ if sw_i == 2 => "Off: Windows’ own switcher only".to_string(),
        n if n.is_empty() => "Hold the shortcut, move with Tab, let go to switch".to_string(),
        n => n,
    };
    let mc = crate::ui::mission::hotkey_label(&cfg.mission_hotkey);
    pg.group(
        Some("Windows"),
        vec![
            Row::new("Mission Control shortcut", Ctl::Switch(mc.is_some(), true), Act::Mission).note(format!("{} shows every window on the display", mc.as_deref().unwrap_or("Ctrl+↑"))).keys("expose overview"),
            Row::new("App switcher", Ctl::Popup(vec!["Alt+Tab".into(), "Alt+`".into(), "Off".into()], sw_i, true), Act::Switcher(0)).note(sw_note).keys("alt tab switch apps"),
            Row::link("Snap and multitasking", "ms-settings:multitasking").keys("snap tile windows"),
        ],
    );
}

fn displays(pg: &mut Page, c: &Ctx) {
    use crate::system::display::Mode;
    let l = c.live;
    pg.hero(Pane::Displays, "Brightness, Night Shift and how your displays work together.");
    let mut rows = Vec::new();
    match l.bright {
        None => {}
        Some(Some(v)) => rows.push(Row::new("Brightness", Ctl::Slider(v, true, 220.0, Some(('\u{E706}', '\u{E706}'))), Act::Bright(0.0))),
        Some(None) => rows.push(Row::new("Brightness", Ctl::Value("Set on the display".into()), Act::None).note("This display has no brightness control Windows can reach")),
    }
    match &l.night {
        Some(n) => {
            let note = crate::system::display::night_subtitle(n);
            rows.push(Row::new("Night Shift", Ctl::Switch(n.on, true), Act::NightShift).note(note).keys("night light warm blue light"));
        }
        None => rows.push(Row::link("Night Shift", "ms-settings:nightlight").keys("night light")),
    }
    if let Some(h) = l.displays.as_ref().and_then(|d| d.hdr.as_ref()) {
        rows.push(Row::new("High Dynamic Range", Ctl::Switch(h.on, true), Act::Hdr).note(h.name.clone()).keys("hdr"));
    }
    pg.group(None, rows);
    if let Some(d) = l.displays.as_ref().filter(|d| d.count > 1) {
        let names: Vec<String> = Mode::ALL
            .iter()
            .map(|m| {
                match m {
                    Mode::Mirror => "Mirror",
                    Mode::Extend => "Extend",
                    Mode::BuiltIn => {
                        if d.internal {
                            "Built-in Display Only"
                        } else {
                            "Main Display Only"
                        }
                    }
                    Mode::External => "Second Display Only",
                }
                .to_string()
            })
            .collect();
        let sel = d.mode.and_then(|m| Mode::ALL.iter().position(|x| *x == m));
        let row = match sel {
            Some(i) => Row::new("Use as", Ctl::Popup(names, i, true), Act::DisplayMode(0)),
            None => Row::new("Use as", Ctl::Value("Arranged by hand".into()), Act::None),
        };
        pg.group(None, vec![row.keys("mirror extend project duplicate win+p")]);
    }
    let rows: Vec<Row> = l
        .screens
        .iter()
        .map(|s| Row::new(s.name.clone(), Ctl::Value(format!("{} × {} · {} Hz", s.width, s.height, s.hz)), Act::None).glyph('\u{E7F4}').note(if s.primary { "Main display" } else { "" }).keys("resolution refresh rate"))
        .collect();
    pg.group(Some("Displays"), rows);
    pg.group(
        None,
        vec![
            Row::link("Scale, resolution and arrangement", "ms-settings:display").keys("scaling resolution arrange"),
            Row::link("Refresh rate and colour", "ms-settings:display-advanced").keys("refresh rate hz"),
            Row::link("Graphics", "ms-settings:display-advancedgraphics").keys("gpu preference"),
        ],
    );
}

fn menu_bar(pg: &mut Page, c: &Ctx) {
    let cfg = c.cfg;
    let sz = if cfg.menubar_height < 23.0 {
        0
    } else if cfg.menubar_height < 26.5 {
        1
    } else {
        2
    };
    pg.group(
        None,
        vec![
            Row::new("Show the menu bar", Ctl::Switch(cfg.menubar, true), Act::MenuBar).note("Aroot restarts to apply this"),
            Row::new("Menu bar size", Ctl::Popup(vec!["Small".into(), "Medium".into(), "Large".into()], sz, true), Act::BarSize(0)),
            Row::new(
                "Show the menu bar on",
                Ctl::Popup(vec!["Main Display".into(), "All Displays".into()], (cfg.menubar_displays == crate::config::BarDisplays::All) as usize, cfg.menubar),
                Act::BarDisplays(0),
            )
            .keys("second display monitor screens"),
            Row::new("Glass background", Ctl::Switch(cfg.menubar_glass, true), Act::BarGlass).keys("transparent"),
            Row::new("Blend with full-size windows", Ctl::Switch(cfg.menubar_match, true), Act::BarMatch).note("Joins maximized or snapped windows that match Dark or Light mode").keys("unibody colour"),
        ],
    );
    pg.group(Some("Menu Bar Controls"), vec![Row::go("Control Center and tray icons", "", Pane::ControlCenter).keys("battery percentage tray")]);
}

fn spotlight(pg: &mut Page, c: &Ctx) {
    pg.hero(Pane::Spotlight, "Spotlight finds apps, windows, files, settings and answers as you type.");
    let hk = c.cfg.spotlight_hotkey.trim();
    let label = if hk.is_empty() || hk.eq_ignore_ascii_case("off") { "Off".to_string() } else { pretty_keys(hk) };
    pg.group_foot(
        None,
        vec![Row::new("Keyboard shortcut", Ctl::Value(label), Act::None).keys("hotkey ctrl space")],
        "Change the shortcut in config.ini (spotlight_hotkey). Results come from apps, open windows, System Settings, files in the Windows Search index, calculations and clipboard history.",
    );
    pg.group(None, vec![Row::link("Windows Search and indexing", "ms-settings:cortana-windowssearch").keys("index locations")]);
}

fn pretty_keys(k: &str) -> String {
    k.split('+')
        .map(|p| {
            let p = p.trim();
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn wallpaper(pg: &mut Page, c: &Ctx) {
    pg.hero(Pane::Wallpaper, "The picture behind your desktop.");
    let name = if c.live.wallpaper.is_empty() { "Solid colour".to_string() } else { c.live.wallpaper.clone() };
    pg.group(
        None,
        vec![
            Row::new("Current wallpaper", Ctl::Value(name), Act::None).keys("background picture"),
            Row::link("Choose a wallpaper…", "ms-settings:personalization-background").keys("change picture slideshow"),
            Row::go("Aroot’s wave wallpaper", if c.cfg.look_wallpaper { "On" } else { "Off" }, Pane::Appearance).note("Part of the macOS look in Appearance").keys("macos look"),
        ],
    );
}

fn widgets(pg: &mut Page, c: &Ctx) {
    use crate::config::DeskKind;
    let cfg = c.cfg;
    pg.hero(Pane::Widgets, "Click a widget to add it to the desktop, then right-click it there to edit it.");
    let st = crate::config::WidgetStyle::ALL.iter().position(|x| *x == cfg.widget_style).unwrap_or(0);
    let dim = crate::config::WidgetDim::ALL.iter().position(|x| *x == cfg.widget_dim).unwrap_or(0);
    pg.group(
        None,
        vec![
            Row::new("Show widgets on the desktop", Ctl::Switch(cfg.widgets, true), Act::Widgets),
            Row::new("Widget style", Ctl::Popup(vec!["Default".into(), "Dark".into(), "Clear".into(), "Tinted".into()], st, true), Act::WidgetStyle(0)),
            Row::new("Dim widgets on desktop", Ctl::Popup(vec!["Automatically".into(), "Always".into(), "Never".into()], dim, true), Act::WidgetDim(0))
                .note("Automatically: while an app is in front")
                .keys("fade colour"),
        ],
    );
    for kind in DeskKind::ALL {
        let note = match kind {
            _ if c.live.desk_full == Some(kind) => "There is no room for that size on the desktop.",
            DeskKind::Clock => "The time on an analog face, here or in another city.",
            DeskKind::Calendar => "Today and your next dates.",
            DeskKind::Month => "This month at a glance.",
            DeskKind::Batteries => "This PC’s battery and those of connected Bluetooth devices.",
            DeskKind::NowPlaying => "What is playing, with playback controls.",
            DeskKind::Weather => "Once you choose a city, its weather from Open-Meteo.com.",
            DeskKind::Reminders => "The open tasks of a Markdown note, to tick off.",
        };
        let on = cfg.widget_items.iter().filter(|w| w.kind == kind).map(|w| w.size).collect();
        pg.push(Block::Widget { kind, note: note.into(), on, key: c.live.desk.key(kind) });
    }
}

// ---------------------------------------------------------------- notifications, sound, focus

fn notifications(pg: &mut Page, c: &Ctx) {
    let cfg = c.cfg;
    pg.hero(Pane::Notifications, "Choose how notifications appear, and which apps may send them.");
    let shell = crate::ui::notify::shell_mode();
    let mut top = vec![Row::new("Show tray notifications as banners", Ctl::Switch(cfg.tray_banners || shell, !shell && cfg.tray_host && cfg.hide_taskbar && cfg.menubar), Act::TrayBanners)
        .note(if shell { "Always on without Explorer" } else { "Aroot banners instead of Windows notifications, for apps in the menu bar" })
        .keys("balloons tray")];
    if let Some(s) = &c.live.slow {
        top.push(Row::new("Allow notifications", Ctl::Link(on_off(s.notify_all)), Act::Win("ms-settings:notifications")).keys("toasts all apps"));
    }
    pg.group(None, top);
    let Some(s) = &c.live.slow else {
        pg.group(Some("Application Notifications"), vec![loading()]);
        return;
    };
    let rows: Vec<Row> = s.notify_apps.iter().map(|a| Row::new(a.name.clone(), Ctl::Link(on_off(a.on)), Act::Win("ms-settings:notifications"))).collect();
    pg.group_foot(Some("Application Notifications"), rows, "Each app’s notifications are switched in Windows’ Notifications settings.");
}

fn sound(pg: &mut Page, c: &Ctx) {
    use crate::system::devices::OutKind;
    let l = c.live;
    pg.hero(Pane::Sound, "Choose where sound plays and how loud it is.");
    let mut rows = Vec::new();
    match l.volume {
        Some((v, muted)) => {
            rows.push(Row::new("Output volume", Ctl::Slider(v, true, 220.0, Some(('\u{E993}', '\u{E995}'))), Act::Volume(0.0)).keys("loud"));
            rows.push(Row::new("Mute", Ctl::Switch(muted, true), Act::Mute).keys("silent"));
        }
        None => rows.push(Row::new("Output volume", Ctl::Value("No output device".into()), Act::None)),
    }
    pg.group(None, rows);
    let mut outs = Vec::new();
    match &l.outputs {
        None => outs.push(loading()),
        Some(list) if list.is_empty() => outs.push(Row::new("No output devices", Ctl::None, Act::None)),
        Some(list) => {
            for (i, o) in list.iter().enumerate() {
                let (g, kind) = match o.kind {
                    OutKind::Speakers => ('\u{E7F5}', "Speakers"),
                    OutKind::Headphones => ('\u{E7F6}', "Headphones"),
                    OutKind::Display => ('\u{E7F4}', "Display audio"),
                    OutKind::Other => ('\u{E767}', "Output"),
                };
                outs.push(Row::new(o.name.clone(), Ctl::Check(o.default), Act::Output(i)).glyph(g).note(kind));
            }
        }
    }
    pg.group(Some("Output"), outs);
    pg.group(
        None,
        vec![
            Row::link("Input", "ms-settings:sound").keys("microphone input level"),
            Row::link("Volume mixer", "ms-settings:apps-volume").keys("app volume per app"),
            Row::link("Sound effects", "mmsys.cpl").keys("alert sounds system sounds"),
        ],
    );
}

fn focus(pg: &mut Page, c: &Ctx) {
    pg.hero(Pane::Focus, "Focus cuts down on distractions: notifications are silenced while it is on.");
    let state = match c.live.focus {
        None => "…".to_string(),
        Some(None) => "Not supported".into(),
        Some(Some(on)) => on_off(on),
    };
    pg.group_foot(
        None,
        vec![Row::new("Focus", Ctl::Link(state), Act::Win("ms-settings:quiethours")).glyph('\u{E708}').keys("do not disturb"), Row::link("Do not disturb", "ms-settings:notifications").keys("quiet")],
        "Windows lets only its own apps switch Focus on and off: change it in Windows’ Focus settings.",
    );
}

// ---------------------------------------------------------------- security

fn lock_screen(pg: &mut Page, c: &Ctx) {
    let inp = &c.live.input;
    pg.hero(Pane::LockScreen, "What happens when you step away, and what shows when you come back.");
    let secs = if inp.ss_active { inp.ss_timeout } else { 0 };
    let sel = SCREEN_SAVER.iter().position(|(s, _)| *s == secs).unwrap_or_else(|| SCREEN_SAVER.iter().rposition(|(s, _)| *s <= secs).unwrap_or(0));
    pg.group(
        None,
        vec![
            Row::new("Start screen saver when inactive", Ctl::Popup(SCREEN_SAVER.iter().map(|(_, n)| n.to_string()).collect(), sel, true), Act::ScreenSaver(0)).keys("screensaver idle"),
            Row::link("Turn display off when inactive", "ms-settings:powersleep").keys("screen timeout sleep"),
        ],
    );
    pg.group(None, vec![Row::link("Lock screen picture and status", "ms-settings:lockscreen"), Row::link("Sign-in options", "ms-settings:signinoptions").keys("password pin windows hello")]);
}

fn privacy(pg: &mut Page, c: &Ctx) {
    pg.hero(Pane::Privacy, "Control which apps can use your location, camera and microphone, and see how Windows Security protects this PC.");
    if let Some(s) = &c.live.slow {
        let rows = s
            .access
            .iter()
            .map(|(d, on)| {
                let (title, glyph, tint, keys) = match d {
                    Device::Camera => ("Camera", '\u{E722}', tint::GRAY, "webcam device wide"),
                    Device::Microphone => ("Microphone", '\u{E720}', tint::ORANGE, "mic device wide"),
                    Device::Location => ("Location Services", '\u{E81D}', tint::BLUE, "gps device wide"),
                };
                padlock(c.live, Key::Privacy(*d), Row::new(title, Ctl::Switch(*on, true), Act::Admin(Key::Privacy(*d), !*on)).tile(glyph, tint).keys(keys))
            })
            .collect();
        pg.group_foot(Some("This PC"), rows, "Turned off here, no app and no user on this PC can use it.");
    }
    pg.group(
        Some("App Permissions"),
        vec![
            Row::link("Location Services", "ms-settings:privacy-location").tile('\u{E81D}', tint::BLUE).keys("gps location wifi scan"),
            Row::link("Camera", "ms-settings:privacy-webcam").tile('\u{E722}', tint::GRAY).keys("webcam"),
            Row::link("Microphone", "ms-settings:privacy-microphone").tile('\u{E720}', tint::ORANGE),
            Row::link("All permissions", "ms-settings:privacy").tile('\u{E8D7}', tint::GRAY),
        ],
    );
    let rows = match &c.live.slow {
        None => vec![loading()],
        Some(s) => s.security.iter().map(|(n, h)| Row::new(*n, Ctl::Value(h.text().into()), Act::None)).collect(),
    };
    pg.group(Some("Security"), rows);
    pg.group(None, vec![Row::link("Windows Security", "windowsdefender:").keys("defender antivirus")]);
}

// ---------------------------------------------------------------- games and input

fn games(pg: &mut Page, c: &Ctx) {
    pg.hero(Pane::Games, "While a listed game is in front, Aroot hides completely and never opens its process. Other full-screen games are detected on their own.");
    pg.group(None, vec![game_display_row(c.cfg)]);
    pg.push(Block::Chips(c.cfg.games.clone()));
    pg.group(None, vec![Row::link("Game Mode", "ms-settings:gaming-gamemode").keys("performance"), Row::link("Game Bar and captures", "ms-settings:gaming-gamebar").keys("xbox")]);
    // A game filling one display (ADR-026): the bar and Dock on another, with the stats panel.
    let cfg = c.cfg;
    let on = cfg.game_other_display;
    use crate::system::perf::etw::Permission;
    let fps = match fps_permission() {
        Permission::Granted => Row::new("Show FPS", Ctl::Value("On".into()), Act::None),
        Permission::AfterSignOut => Row::new("Show FPS", Ctl::Value("After signing out".into()), Act::None).note("Allowed. Sign out and in again for the frame rate to show."),
        Permission::Missing => padlock(
            c.live,
            Key::PerfUsers,
            Row::new("Show FPS", Ctl::Button("Allow…".into(), on && cfg.game_stats), Act::Admin(Key::PerfUsers, true)).note("Needs a one-time permission: your account joins Performance Log Users. Works after you sign out and in again."),
        ),
    };
    pg.group_foot(
        Some("Game on Another Display"),
        vec![
            Row::new("Move the menu bar and Dock to a free display", Ctl::Switch(on, true), Act::GameOtherDisplay).keys("second monitor laptop fullscreen game"),
            Row::new("Show game stats", Ctl::Switch(cfg.game_stats, on), Act::GameStats).note("FPS, CPU and GPU load and temperature").keys("fps performance overlay temperature frame rate"),
            fps.keys("fps frame rate permission performance log users etw"),
        ],
        "Nothing of Aroot appears on the game’s display, and the game’s process is never opened.",
    );
}

fn keyboard(pg: &mut Page, c: &Ctx) {
    let inp = &c.live.input;
    pg.hero(Pane::Keyboard, "How keys repeat, and where to change layouts and text input.");
    pg.group(
        None,
        vec![
            Row::new("Key repeat rate", Ctl::Slider(inp.key_speed as f32 / 31.0, true, 220.0, None), Act::KeySpeed(0.0)).note(if inp.key_speed > 25 { "Fast" } else if inp.key_speed > 10 { "Medium" } else { "Slow" }).keys("repeat speed"),
            Row::new("Delay until repeat", Ctl::Slider(1.0 - inp.key_delay as f32 / 3.0, true, 220.0, None), Act::KeyDelay(0.0)).note(["Short", "Medium", "Long", "Very long"][inp.key_delay.min(3) as usize]).keys("repeat delay"),
        ],
    );
    pg.group(
        Some("Text Input"),
        vec![
            Row::link("Input sources", "ms-settings:regionlanguage").keys("layout language keyboard layout"),
            Row::link("Typing", "ms-settings:typing").keys("autocorrect spelling suggestions"),
            Row::link("Keyboard settings", "ms-settings:keyboard").keys("sticky keys"),
        ],
    );
}

fn mouse(pg: &mut Page, c: &Ctx) {
    let inp = &c.live.input;
    pg.hero(Pane::Mouse, "Tracking speed, the primary button and how far the wheel scrolls.");
    let wheel = if inp.wheel == u32::MAX { 1.0 } else { ((inp.wheel.clamp(1, 10) - 1) as f32 / 9.0).clamp(0.0, 1.0) };
    pg.group(
        None,
        vec![
            Row::new("Tracking speed", Ctl::Slider((inp.mouse_speed as f32 - 1.0) / 19.0, true, 220.0, None), Act::MouseSpeed(0.0)).keys("pointer speed cursor"),
            Row::new("Scrolling speed", Ctl::Slider(wheel, true, 220.0, None), Act::Wheel(0.0)).note(format!("{} lines per notch", if inp.wheel == u32::MAX { "A screen".to_string() } else { inp.wheel.to_string() })).keys("wheel lines"),
            Row::new("Primary mouse button", Ctl::Popup(vec!["Left".into(), "Right".into()], inp.swap as usize, true), Act::Swap(0)).keys("swap left handed"),
        ],
    );
    if let Some(on) = c.live.slow.as_ref().and_then(|s| s.natural) {
        let row = Row::new("Natural scrolling", Ctl::Switch(on, true), Act::Admin(Key::NaturalScroll, !on)).note("Content tracks the wheel. Takes effect when the mouse is reconnected.").keys("scroll direction reverse invert wheel");
        pg.group(None, vec![padlock(c.live, Key::NaturalScroll, row)]);
    }
    pg.group(None, vec![Row::link("More mouse options", "ms-settings:mousetouchpad").keys("pointer trails acceleration")]);
}

// ---------------------------------------------------------------- VPN, users

fn vpn(pg: &mut Page, c: &Ctx) {
    let l = c.live;
    pg.hero(Pane::Vpn, "Connect to private networks through the VPN configurations on this PC.");
    match &l.vpn {
        None => pg.group(None, vec![loading()]),
        Some(list) if list.is_empty() => pg.group(None, vec![Row::new("No VPN configurations", Ctl::None, Act::None)]),
        Some(list) => {
            let rows = list
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    let busy = l.vpn_busy.as_deref() == Some(e.name.as_str());
                    let mut r = if busy {
                        Row::new(e.name.clone(), Ctl::Busy(if e.connected { "Disconnecting…" } else { "Connecting…" }.into()), Act::None)
                    } else {
                        Row::new(e.name.clone(), Ctl::Button(if e.connected { "Disconnect" } else { "Connect" }.into(), l.vpn_busy.is_none()), Act::VpnConnect(i))
                    };
                    r = r.glyph('\u{E705}').note(if e.connected { "Connected" } else { "Not Connected" });
                    if let Some((n, why)) = &l.vpn_error {
                        if *n == e.name {
                            r = r.note(why.clone());
                        }
                    }
                    r.keys("vpn connection")
                })
                .collect();
            pg.group(None, rows);
        }
    }
    pg.group(None, vec![Row::link("Add VPN Configuration…", "ms-settings:network-vpn").keys("add new vpn")]);
}

fn users(pg: &mut Page, c: &Ctx) {
    let Some(s) = &c.live.slow else {
        pg.hero(Pane::Users, "The people who use this PC and what they may change.");
        pg.group(None, vec![loading()]);
        return;
    };
    let me = s.users.iter().find(|u| u.me);
    let title = me.map(|u| u.shown().to_string()).unwrap_or_else(|| std::env::var("USERNAME").unwrap_or_default());
    let text = if me.is_some_and(|u| u.admin) { "Admin" } else { "Standard" };
    pg.push(Block::Hero { glyph: '\u{E77B}', tint: tint::GRAY, title, text: text.into() });
    pg.group(None, vec![Row::link("Picture and account info", "ms-settings:yourinfo").keys("account picture photo name microsoft"), Row::link("Change Password…", "ms-settings:signinoptions").keys("password pin sign in windows hello")]);
    let rows: Vec<Row> = s.users.iter().filter(|u| !u.me).map(|u| Row::new(u.shown().to_string(), Ctl::Value(if u.admin { "Admin" } else { "Standard" }.into()), Act::None).glyph('\u{E77B}').keys("user account")).collect();
    let rows = if rows.is_empty() { vec![Row::new("No other users", Ctl::None, Act::None)] } else { rows };
    pg.group(Some("Other Users"), rows);
    pg.group(None, vec![Row::link("Add User…", "ms-settings:otherusers").keys("add account family new user")]);
}

fn trackpad(pg: &mut Page) {
    pg.hero(Pane::Trackpad, "Gestures, taps and scrolling on this PC’s touchpad.");
    pg.group(
        None,
        vec![
            Row::link("Taps and scrolling", "ms-settings:devices-touchpad").keys("tap to click scroll direction natural"),
            Row::link("Gestures", "ms-settings:devices-touchpad").keys("three finger swipe"),
        ],
    );
}

fn printers(pg: &mut Page) {
    pg.hero(Pane::Printers, "Printers and scanners this PC can use.");
    pg.group(None, vec![Row::link("Printers & scanners", "ms-settings:printers").keys("add printer default"), Row::link("Add a printer…", "ms-settings:printers").keys("add")]);
}

/// Desktop & Dock: "Show widgets on" (macOS: the main display): Main Display, All Displays, then
/// each other display by its name.
fn widgets_display_row(cfg: &Config, any: bool) -> Row {
    use crate::config::WidgetsDisplay;
    let (labels, sel) = match &cfg.widgets_display {
        WidgetsDisplay::Main => display_choices(["Main Display", "All Displays"], Ok(0)),
        WidgetsDisplay::All => display_choices(["Main Display", "All Displays"], Ok(1)),
        WidgetsDisplay::Id(id) => display_choices(["Main Display", "All Displays"], Err(id)),
    };
    let row = Row::new("Show widgets on", Ctl::Popup(labels, sel, any), Act::WidgetsDisplay(0)).keys("widgets display monitor");
    match &cfg.widgets_display {
        WidgetsDisplay::Id(id) if crate::system::topology::find(id).is_none() => row.note(DISPLAY_AWAY),
        _ => row,
    }
}

/// Under a pop-up whose chosen display is unplugged: why things are elsewhere now.
const DISPLAY_AWAY: &str = "Not connected. On the main display until it is back";

/// Desktop & Dock: "Show the Dock on": the display it is called to (macOS), Main Display, then each
/// other display by its name.
fn dock_display_row(cfg: &Config) -> Row {
    let (labels, sel) = match &cfg.dock_display {
        DockDisplay::Follow => display_choices(["Display in Use", "Main Display"], Ok(0)),
        DockDisplay::Main => display_choices(["Display in Use", "Main Display"], Ok(1)),
        DockDisplay::Id(id) => display_choices(["Display in Use", "Main Display"], Err(id)),
    };
    let row = Row::new("Show the Dock on", Ctl::Popup(labels, sel, true), Act::DockDisplay(0)).keys("dock display monitor screen laptop follow move");
    match &cfg.dock_display {
        DockDisplay::Follow => row.note("Rest the pointer on a display’s bottom edge to move the Dock there"),
        DockDisplay::Id(id) if crate::system::topology::find(id).is_none() => row.note(DISPLAY_AWAY),
        _ => row,
    }
}

/// Games: "Play games on": where they open, then each display by its name (ADR-051).
fn game_display_row(cfg: &Config) -> Row {
    use crate::system::topology;
    let all = topology::displays();
    let mut labels = vec!["Where They Open".to_string()];
    labels.extend(topology::labels(&all));
    let (sel, note) = match &cfg.game_display {
        None => (0, "Pick a display if a game keeps opening on the wrong one"),
        Some(id) => match topology::position(id, &all) {
            Some(i) => (i + 1, "If a game opens on another display, it moves here and the other displays turn off until you quit it"),
            None => {
                labels.push(topology::label(id));
                (labels.len() - 1, "Not connected. Games stay where they open until it is back")
            }
        },
    };
    Row::new("Play games on", Ctl::Popup(labels, sel, true), Act::GameDisplay(0)).note(note).keys("game display monitor screen open launch wrong second fullscreen")
}

/// A display pop-up: `fixed` choices, then every display but the main one. `now` = the choice it
/// has: one of the fixed ones, or a saved display.
fn display_choices(fixed: [&str; 2], now: Result<usize, &String>) -> (Vec<String>, usize) {
    use crate::system::topology;
    let others = topology::others();
    let mut labels: Vec<String> = fixed.map(String::from).into();
    labels.extend(topology::labels(&others));
    let sel = match now {
        Ok(i) => i,
        Err(id) => {
            let here = topology::find(id);
            match others.iter().position(|o| here.as_ref() == Some(o)) {
                Some(i) => i + fixed.len(),
                None => {
                    // Not connected now, or the main display itself: shown as it is (Aroot uses the
                    // main display meanwhile).
                    labels.push(topology::label(id));
                    labels.len() - 1
                }
            }
        }
    };
    (labels, sel)
}
