//! What the Windows-backed panes show: read when a pane opens (cheap reads at once, slow ones on
//! a worker), kept current only by the notifications the open pane asked for, and dropped with
//! the window. Nothing here runs while System Settings is closed.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use crate::system::controls::{Audio, BatteryInfo, Res, WifiState};
use crate::system::{about, admin, devices, display, prefs, radio, users, vpn, wlan};

/// Values read on a worker (tens of milliseconds: SMBIOS, drives, adapters, registry lists).
#[derive(Clone, Debug, Default)]
pub struct Slow {
    pub about: about::Info,
    pub drives: Vec<prefs::Drive>,
    pub adapters: Vec<prefs::Adapter>,
    pub login: Vec<crate::shell::startup::LoginItem>,
    /// Performance: each tweak's state, and whether this PC takes Insider builds.
    pub tune: Vec<crate::system::tune::Status>,
    pub insider: bool,
    pub notify_all: bool,
    pub notify_apps: Vec<prefs::NotifyApp>,
    pub security: Vec<(&'static str, prefs::Health)>,
    pub time_zone: String,
    pub tz_auto: Option<bool>,
    /// Padlock values: set time automatically, the time server, device-wide access, natural
    /// scrolling (None = no HID mouse).
    pub time_auto: Option<bool>,
    pub time_server: String,
    pub access: Vec<(admin::Device, bool)>,
    pub natural: Option<bool>,
    pub users: Vec<users::User>,
}

impl Slow {
    pub fn read() -> Slow {
        let (notify_all, notify_apps) = prefs::notification_apps();
        let login = crate::shell::startup::login_items();
        Slow {
            about: about::read(),
            drives: prefs::drives(),
            adapters: prefs::adapters(),
            login,
            tune: crate::system::tune::statuses(),
            insider: crate::system::tune::insider(),
            notify_all,
            notify_apps,
            security: prefs::security(),
            time_zone: prefs::time_zone(),
            tz_auto: prefs::time_zone_auto(),
            time_auto: prefs::time_auto(),
            time_server: prefs::time_server(),
            access: admin::Device::ALL.iter().map(|d| (*d, prefs::device_access(*d))).collect(),
            natural: prefs::natural_scroll(),
            users: users::list(),
        }
    }
}

/// The slow values travel from the worker to the window through here.
static SLOW: std::sync::Mutex<Option<Slow>> = std::sync::Mutex::new(None);

/// Posted to the app's main window when `take_slow` has something (a padlock action or VPN news too).
pub const WM_APP_SETTINGS_DATA: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 180;

/// A worker reads the slow values now; another read was asked for meanwhile (it reads again
/// once more, instead of a worker per request: holding ↑/↓ through the panes).
static SLOW_RUNNING: AtomicBool = AtomicBool::new(false);
static SLOW_AGAIN: AtomicBool = AtomicBool::new(false);
/// Where the latest request wants the news.
static SLOW_TO: AtomicIsize = AtomicIsize::new(0);

/// Read the slow values on a worker; `to` gets `WM_APP_SETTINGS_DATA` when they are in.
pub fn spawn_slow(to: windows::Win32::Foundation::HWND) {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
    SLOW_TO.store(to.0 as isize, Ordering::SeqCst);
    SLOW_AGAIN.store(true, Ordering::SeqCst);
    if SLOW_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let r = crate::system::spawn_com("aroot-settings", true, move || loop {
        SLOW_AGAIN.store(false, Ordering::SeqCst);
        let s = Slow::read();
        *SLOW.lock().unwrap_or_else(|e| e.into_inner()) = Some(s);
        let to = SLOW_TO.load(Ordering::SeqCst);
        unsafe {
            let _ = PostMessageW(Some(HWND(to as *mut _)), WM_APP_SETTINGS_DATA, WPARAM(0), LPARAM(0));
        }
        if SLOW_AGAIN.load(Ordering::SeqCst) {
            continue;
        }
        SLOW_RUNNING.store(false, Ordering::SeqCst);
        // A request that came in just now: read for it, unless a new worker already does.
        if SLOW_AGAIN.load(Ordering::SeqCst) && !SLOW_RUNNING.swap(true, Ordering::SeqCst) {
            continue;
        }
        break;
    });
    if r.is_err() {
        SLOW_RUNNING.store(false, Ordering::SeqCst);
        crate::util::log("settings: no worker for the slow values");
    }
}

pub fn take_slow() -> Option<Slow> {
    SLOW.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Live Windows state for the panes.
#[derive(Default)]
pub struct Live {
    pub autostart: bool,
    /// The notification takeover is being turned on (Windows asks meanwhile), and why the last
    /// try failed.
    pub notify_busy: bool,
    pub notify_error: Option<String>,
    pub input: prefs::Input,
    pub touchpad: bool,
    pub battery: Option<BatteryInfo>,
    /// None = not supported; Some(None) = a mode that is none of the three.
    pub power_mode: Option<Option<usize>>,
    pub link: Option<crate::system::netlink::Link>,
    /// The Sound pane's endpoint (its change callback lives as long as it does).
    pub audio: Option<Audio>,
    pub volume: Option<(f32, bool)>,
    /// None = not read yet; Some(None) = not supported.
    pub bright: Option<Option<f32>>,
    pub wifi: Option<WifiState>,
    /// The network being joined, and the last join's failure (ssid, why).
    pub wifi_busy: Option<String>,
    pub wifi_error: Option<(String, String)>,
    pub wifi_details: Option<wlan::Details>,
    /// Windows refused the last switch: the note under it.
    pub wifi_refused: Option<radio::Refusal>,
    pub bt_refused: Option<radio::Refusal>,
    /// Bluetooth radio: None = not read yet; Some(None) = no radio.
    pub bt: Option<Option<bool>>,
    /// Paired devices: None = not read yet; Some(None) = Windows couldn't list them.
    pub bt_devs: Option<Option<Vec<devices::BtDev>>>,
    pub outputs: Option<Vec<devices::AudioOut>>,
    pub hotspot: Option<devices::Hotspot>,
    pub focus: Option<Option<bool>>,
    pub night: Option<display::NightLight>,
    pub displays: Option<display::Displays>,
    pub screens: Vec<prefs::Screen>,
    pub wallpaper: String,
    /// The widget gallery's previews, and the widget there was no room for on the desktop.
    pub desk: crate::ui::desk::Preview,
    pub desk_full: Option<crate::config::DeskKind>,
    /// Native title bars (Appearance): each app's state, read when the pane opens or on a click.
    pub apptitle: Vec<crate::system::apptitle::Status>,
    pub slow: Option<Slow>,
    /// The padlock action running now, and the last one's quiet note.
    pub admin_busy: Option<admin::Key>,
    pub admin_note: Option<(admin::Key, String)>,
    /// VPN entries (None = not read yet), the one connecting / disconnecting, the last failure.
    pub vpn: Option<Vec<vpn::Entry>>,
    pub vpn_busy: Option<String>,
    pub vpn_error: Option<(String, String)>,
}

impl Live {
    /// Take in what the workers and system callbacks found. true = something shown changed.
    pub fn absorb(&mut self, results: &[Res]) -> bool {
        let mut changed = false;
        for r in results {
            changed |= match r {
                Res::Wifi(st) => {
                    if let (Some(busy), Some(c)) = (&self.wifi_busy, st.connected()) {
                        if c.ssid == *busy {
                            self.wifi_busy = None;
                        }
                    }
                    if self.wifi_refused.is_some_and(|r| r.solved_by(st.radio_on)) {
                        self.wifi_refused = None;
                    }
                    self.wifi = Some(st.clone());
                    true
                }
                Res::WifiConnect { ssid, ok } => {
                    if self.wifi_busy.as_deref() == Some(ssid.as_str()) {
                        self.wifi_busy = None;
                        if !ok {
                            self.wifi_error = Some((ssid.clone(), "Couldn’t join this network".into()));
                        }
                    }
                    true
                }
                Res::Wlan(w) => match w {
                    wlan::WlanRes::JoinFailed { ssid, err } => {
                        self.wifi_busy = None;
                        let why = if err.bad_key() { "Incorrect password" } else { "Couldn’t join this network" };
                        self.wifi_error = Some((ssid.clone(), why.into()));
                        true
                    }
                    wlan::WlanRes::Joined { ssid } => {
                        if self.wifi_busy.as_deref() == Some(ssid.as_str()) {
                            self.wifi_busy = None;
                        }
                        true
                    }
                    wlan::WlanRes::Details(d) => {
                        self.wifi_details = d.clone();
                        true
                    }
                    wlan::WlanRes::Forgot { .. } => {
                        self.wifi_details = None;
                        crate::system::controls::wifi_refresh();
                        true
                    }
                    wlan::WlanRes::Profile { .. } => false,
                },
                Res::Radio { wifi: false, state } => {
                    self.bt = Some(*state);
                    if self.bt_refused.is_some_and(|r| state.is_none_or(|on| r.solved_by(on))) {
                        self.bt_refused = None;
                    }
                    true
                }
                Res::RadioSet { wifi: false, on, result } => {
                    self.bt_refused = result.refusal(false, *on);
                    if self.bt_refused.is_some() {
                        self.bt = Some(Some(!on));
                    }
                    true
                }
                Res::RadioSet { wifi: true, on, result } => {
                    self.wifi_refused = result.refusal(true, *on);
                    if let (Some(_), Some(w)) = (self.wifi_refused, &mut self.wifi) {
                        w.radio_on = !on;
                    }
                    crate::system::controls::wifi_refresh();
                    self.wifi_refused.is_some()
                }
                Res::Radio { wifi: true, .. } => {
                    crate::system::controls::wifi_refresh();
                    false
                }
                Res::Bright(v) => {
                    self.bright = Some(*v);
                    true
                }
                Res::Display(m) => {
                    match m {
                        display::Msg::Displays(d) | display::Msg::ModeSet { d, .. } | display::Msg::HdrSet { d, .. } => self.displays = Some(d.clone()),
                        display::Msg::Sinks(_) => {}
                    }
                    true
                }
                Res::Volume(level, muted) => {
                    self.volume = Some((*level, *muted));
                    true
                }
                Res::AudioDevice => {
                    if let Some(a) = &mut self.audio {
                        a.reacquire();
                        self.volume = a.read();
                    }
                    if self.outputs.is_some() {
                        devices::outputs_read();
                    }
                    true
                }
                Res::AudioList | Res::OutputSet { .. } => {
                    if self.outputs.is_some() {
                        devices::outputs_read();
                    }
                    false
                }
                Res::Outputs(list) => {
                    self.outputs = Some(list.clone());
                    true
                }
                Res::PowerMode(m) => {
                    self.power_mode = *m;
                    true
                }
                Res::BtDevices(list) => {
                    self.bt_devs = Some(list.clone());
                    true
                }
                Res::Hotspot(h) | Res::HotspotSet(h) => {
                    self.hotspot = Some(h.clone());
                    true
                }
                Res::Focus(f) | Res::FocusSet(f) => {
                    self.focus = Some(*f);
                    true
                }
                Res::BtOp { .. } | Res::Bt(_) | Res::Media(_) | Res::Mix(_) => false,
            };
        }
        changed
    }

    /// Made-up but plausible values for the off-screen renders (no Windows state is read for
    /// the lists, so every pane shows its full layout).
    #[cfg(aroot_dev)]
    pub fn sample() -> Live {
        use crate::system::controls::WifiNet;
        let net = |ssid: &str, signal: u32, secure: bool, connected: bool| WifiNet { ssid: ssid.into(), raw: ssid.as_bytes().to_vec(), signal, secure, connected, profile: if connected { ssid.into() } else { String::new() }, auth: 7, cipher: 4 };
        let bt = |name: &str, kind: devices::BtKind, connected: bool, audio: bool| devices::BtDev { id: name.into(), name: name.into(), connected, kind, audio };
        let out = |name: &str, kind: devices::OutKind, default: bool| devices::AudioOut { id: name.into(), name: name.into(), default, kind };
        Live {
            notify_busy: false,
            notify_error: None,
            autostart: true,
            input: prefs::Input::default(),
            touchpad: true,
            battery: Some(BatteryInfo { percent: 82, ac: true, charging: true, secs_left: None, saver: false }),
            power_mode: Some(Some(1)),
            link: Some(crate::system::netlink::Link { kind: crate::system::netlink::Kind::Wired, name: "Ethernet".into(), speed: "1 Gbps".into() }),
            audio: None,
            volume: Some((0.62, false)),
            bright: Some(Some(0.7)),
            wifi: Some(WifiState {
                present: true,
                radio_on: true,
                nets: vec![net("Studio 5G", 92, true, true), net("Kopi Kenangan", 70, true, false), net("Guest", 55, false, false), net("HP-Print-3A", 30, true, false)],
                scanning: false,
                denied: false,
                failed: false,
            }),
            wifi_busy: None,
            wifi_error: None,
            wifi_details: None,
            wifi_refused: None,
            bt_refused: Some(radio::Refusal { wifi: false, on: false, why: radio::Why::Policy }),
            bt: Some(Some(true)),
            bt_devs: Some(Some(vec![bt("WH-1000XM5", devices::BtKind::Headphones, true, true), bt("MX Master 3S", devices::BtKind::Mouse, true, false), bt("Xbox Wireless Controller", devices::BtKind::Gamepad, false, false)])),
            outputs: Some(vec![out("Speakers (Realtek Audio)", devices::OutKind::Speakers, true), out("WH-1000XM5", devices::OutKind::Headphones, false), out("AOC Q27G2 (NVIDIA High Definition Audio)", devices::OutKind::Display, false)]),
            hotspot: Some(devices::Hotspot { supported: true, on: false, ssid: "AROOT-PC 1234".into(), clients: 0, max: 8, note: String::new() }),
            focus: Some(Some(false)),
            night: Some(display::NightLight { on: false, schedule: None }),
            displays: Some(display::Displays { mode: Some(display::Mode::Extend), count: 2, internal: true, hdr: Some(display::Hdr::sample(false, "Built-in Display")) }),
            screens: vec![
                prefs::Screen { name: "AOC Q27G2".into(), width: 2560, height: 1440, hz: 75, primary: true },
                prefs::Screen { name: "Built-in Display".into(), width: 2560, height: 1600, hz: 165, primary: false },
            ],
            wallpaper: "Aroot Waves (Dark).png".into(),
            desk: crate::ui::desk::Preview::sample(crate::config::WidgetStyle::Default),
            desk_full: None,
            apptitle: crate::system::apptitle::CATALOG
                .iter()
                .enumerate()
                .map(|(i, a)| crate::system::apptitle::Status { id: a.id, name: a.name, installed: i != 2 && i != 3, on: i == 1, saved: i == 1, running: i == 5 })
                .collect(),
            slow: Some(Slow {
                about: about::Info {
                    model: "Legion 5 15IRX10".into(),
                    subtitle: "15-inch, 2025 · Lenovo".into(),
                    laptop: true,
                    rows: vec![
                        ("Chip".into(), "Intel Core i7-14650HX".into()),
                        ("Graphics".into(), "NVIDIA GeForce RTX 5060 Laptop GPU 8 GB".into()),
                        ("Memory".into(), "32 GB DDR5".into()),
                        ("Startup disk".into(), "Windows (C:)".into()),
                        ("Windows".into(), "Windows 11 Home 25H2 (26300)".into()),
                    ],
                },
                drives: vec![prefs::Drive { name: "Windows (C:)".into(), free: 212_000_000_000, total: 1_000_000_000_000 }, prefs::Drive { name: "Data (D:)".into(), free: 640_000_000_000, total: 1_000_000_000_000 }],
                adapters: vec![
                    prefs::Adapter { name: "Ethernet".into(), desc: "Realtek PCIe GbE Family Controller".into(), wifi: false, up: true, ipv4: vec!["192.168.1.24".into()], dns: vec!["192.168.1.1".into()], mac: "8C:16:45:2A:9B:10".into(), luid: 1, dns_manual: false },
                    prefs::Adapter { name: "Wi-Fi".into(), desc: "Intel Wi-Fi 6E AX211 160MHz".into(), wifi: true, up: false, ipv4: vec![], dns: vec![], mac: "4C:79:6E:11:20:7F".into(), luid: 2, dns_manual: false },
                ],
                login: {
                    use crate::shell::startup::{LoginItem, Source};
                    let it = |n: &str, source, on| LoginItem { label: n.into(), name: n.into(), source, on };
                    vec![it("Discord", Source::HkcuRun, true), it("Steam", Source::HkcuRun, false), it("OneDrive", Source::UserStartup, true), it("SecurityHealth", Source::HklmRun, true)]
                },
                tune: crate::system::tune::CATALOG
                    .iter()
                    .enumerate()
                    .map(|(i, t)| crate::system::tune::Status { id: t.id, state: if i % 3 == 0 { crate::system::tune::State::On } else { crate::system::tune::State::Off }, saved: i % 3 == 0 })
                    .collect(),
                insider: false,
                notify_all: true,
                notify_apps: vec![prefs::NotifyApp { name: "Discord".into(), on: true }, prefs::NotifyApp { name: "Outlook".into(), on: true }, prefs::NotifyApp { name: "Windows Store".into(), on: false }],
                security: vec![("Firewall", prefs::Health::Good), ("Virus protection", prefs::Health::Good), ("Windows Update", prefs::Health::Good), ("User Account Control", prefs::Health::Good)],
                time_zone: "(UTC+07:00) Bangkok, Hanoi, Jakarta".into(),
                tz_auto: Some(true),
                time_auto: Some(true),
                time_server: "time.windows.com".into(),
                access: vec![(admin::Device::Camera, true), (admin::Device::Microphone, true), (admin::Device::Location, false)],
                natural: Some(false),
                users: vec![
                    users::User { name: "alex".into(), full: "Alex Morgan".into(), admin: true, me: true },
                    users::User { name: "guest2".into(), full: String::new(), admin: false, me: false },
                    users::User { name: "studio".into(), full: "Studio".into(), admin: true, me: false },
                ],
            }),
            admin_busy: Some(admin::Key::TimeSync),
            admin_note: Some((admin::Key::Privacy(admin::Device::Camera), admin::Done::Cancelled.note().unwrap_or_default())),
            vpn: Some(vec![vpn::Entry { name: "Office".into(), connected: true }, vpn::Entry { name: "Home NAS".into(), connected: false }]),
            vpn_busy: None,
            vpn_error: Some(("Home NAS".into(), "Couldn’t connect (error 691)".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::controls::RadioResult;

    #[test]
    fn a_refused_bluetooth_switch_goes_back_with_a_note() {
        let mut l = Live { bt: Some(Some(true)), ..Default::default() };
        let why = radio::Why::Airplane;
        // The click showed "on" already; Windows says no, then what the radio really is.
        assert!(l.absorb(&[Res::RadioSet { wifi: false, on: true, result: RadioResult::Refused(why) }, Res::Radio { wifi: false, state: Some(false) }]));
        assert_eq!(l.bt, Some(Some(false)));
        assert_eq!(l.bt_refused, Some(radio::Refusal { wifi: false, on: true, why }));
        // Turned on elsewhere later: the note has nothing left to say.
        l.absorb(&[Res::Radio { wifi: false, state: Some(true) }]);
        assert_eq!((l.bt, l.bt_refused), (Some(Some(true)), None));
        // No answer in time: the same, without a reason.
        l.absorb(&[Res::RadioSet { wifi: false, on: false, result: RadioResult::TimedOut }]);
        assert_eq!((l.bt, l.bt_refused.map(|r| r.why)), (Some(Some(true)), Some(radio::Why::Unknown)));
        // The adapter is gone: the pane says so itself.
        l.absorb(&[Res::RadioSet { wifi: false, on: false, result: RadioResult::NoDevice }, Res::Radio { wifi: false, state: None }]);
        assert_eq!((l.bt, l.bt_refused), (Some(None), None));
    }
}
