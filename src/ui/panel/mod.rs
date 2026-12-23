//! macOS-style status panels under the menu bar: Battery, Wi-Fi, Control Center, and Calendar.
//! Consistent style: Liquid Glass, cards, round buttons, switches, capsule sliders.
//! Every panel also links to its native Windows UI (which `flyout.rs` moves
//! to the top right).
//!
//! Nothing slow runs on the UI thread: radios, WLAN, WMI, media sessions and power-mode writes
//! go to `controls` workers and come back through `on_async`. Toggles flip instantly with a
//! subtle "pending" look and are confirmed (or reverted) by the real result. While a panel is
//! open its state stays live via notifications (no polling); everything is unregistered on close.

use std::time::Instant;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::System::Power::{RegisterPowerSettingNotification, UnregisterPowerSettingNotification, HPOWERNOTIFY};
use windows::Win32::System::SystemServices::{GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING, GUID_POWER_SAVING_STATUS};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_LBUTTON, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RBUTTON, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Matrix3x2;

use crate::system::controls::{self, Audio, BatteryInfo, MediaCmd, MediaInfo, PowerModeWatch, RadioResult, Res, WifiNet, WifiState};
use crate::system::radio::Refusal;
use crate::system::btpair::{self, Fail, Nearby, PairResult, Prompt};
use crate::system::devices::{self, AudioOut, BtDev, BtKind, Hotspot, OutKind};
use crate::system::display::{self, Displays, Mode, NightLight};
use crate::system::shell;
use crate::ui::backdrop::GlassHost;
use crate::ui::bar;
use crate::ui::gfx::*;
use crate::ui::textsize;
use crate::ui::widgets::fx::{self, Fx};
use crate::ui::widgets::{self as wg, slider};

mod anim; // fade, bloom, view change, control micro-animations, spinner steps, placement
mod battery; // the Battery panel
mod bluetooth; // Control Center's Bluetooth view: devices, nearby, pairing, sheets
mod calendar; // the Calendar panel
mod cc; // Control Center: module grid + Hotspot / Focus / Display / Mirroring views
mod draw; // fonts, frame and element drawing
mod input; // pointer and keyboard input
pub mod modules; // Control Center's modules: which, in what order and size, and Edit Controls
mod network; // the Wi‑Fi network list
mod refused; // the note under a Wi‑Fi / Bluetooth switch Windows refused
mod notifications; // Notification Center: today's notifications in stacks by app, upcoming dates
mod playing; // the Now Playing view: artwork, position, the players to choose from
mod scroll; // lists that scroll inside a panel (networks, Bluetooth devices, sound, notifications)
mod sound; // the Sound view: outputs, microphone mute, the apps' volumes
#[cfg(aroot_dev)]
mod shots; // off-screen renders (--cc-render)
// Wi‑Fi sheets (password, enterprise, Join Other Network), the saved-network menu, details.
mod wifi;

use draw::*;
#[cfg(aroot_dev)]
pub use shots::{render_cc_over, render_cc_shots};
#[cfg(aroot_dev)]
pub use notifications::{render_nc_shot, NcShot};
#[cfg(aroot_dev)]
pub use wifi::render_wifi_shots;

pub const PANEL_RADIUS: f32 = crate::ui::radii::POPOVER;

/// Corner radius per panel (HIG concentric corners, `radii`): Wi‑Fi, Battery and the calendar are
/// popovers; Control Center = card + padding 12; Notification Center = card + 8, like the banners.
pub fn panel_radius(kind: Option<PanelKind>) -> f32 {
    match kind {
        Some(PanelKind::Wifi) | Some(PanelKind::Battery) => crate::ui::radii::POPOVER,
        Some(PanelKind::Control) => crate::ui::radii::CONTROL_CENTER,
        Some(PanelKind::Notifications) => crate::ui::radii::BANNER,
        _ => PANEL_RADIUS,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PanelKind {
    Battery,
    Wifi,
    Control,
    /// aroot's own calendar (clock click): month grid, dates from the vault, links to
    /// the Notification Center and date settings.
    Calendar,
    /// Notification Center (`ui::notify`): slides in from the right edge under the bar.
    Notifications,
}

const A_WIFI: u32 = 1;
const A_BT: u32 = 2;
const A_DARK: u32 = 3;
const A_HOT: u32 = 4;
const A_FOCUS: u32 = 5;
const A_MIRROR: u32 = 6;
const A_BRIGHT: u32 = 10;
const A_VOL: u32 = 11;
const A_MUTE: u32 = 12;
const A_PREV: u32 = 13;
const A_PLAY: u32 = 14;
const A_NEXT: u32 = 15;
/// Now Playing's artwork and title: the player comes to the front.
const A_PLAYER: u32 = 16;
const A_SETTINGS: u32 = 21;
const A_WIFI_SETTINGS: u32 = 22;
const A_WIN_NETS: u32 = 23;
const A_BATT_SETTINGS: u32 = 24;
const A_MODE: u32 = 26;
const A_DISCONNECT: u32 = 27;
/// "Try Again" under whatever the panel (or view) couldn't read.
const A_RETRY: u32 = 28;
/// The calendar without a dates note: where to set one.
const A_CAL_NOTE: u32 = 29;
const A_CAL_PREV: u32 = 30;
const A_CAL_NEXT: u32 = 31;
const A_CAL_TODAY: u32 = 32;
const A_CAL_NOTIF: u32 = 33;
const A_CAL_SETTINGS: u32 = 34;
/// `A_CAL_EVENT + i` = upcoming date row i (`cal_event_click`).
const A_CAL_EVENT: u32 = 40;
// Control Center: the label area of a module opens its detail view (as does a right-click).
const A_WIFI_MORE: u32 = 60;
const A_BT_MORE: u32 = 61;
const A_HOT_MORE: u32 = 62;
const A_FOCUS_MORE: u32 = 63;
const A_DISPLAY_MORE: u32 = 64;
const A_SOUND_MORE: u32 = 65;
/// The output button at the end of the volume slider.
const A_OUTPUT: u32 = 66;
const A_BACK: u32 = 67;
const A_BT_SETTINGS: u32 = 70;
const A_HOT_SETTINGS: u32 = 71;
const A_DISPLAY_SETTINGS: u32 = 72;
const A_SOUND_SETTINGS: u32 = 73;
const A_NIGHT: u32 = 74;
const A_NOTIF: u32 = 75;
const A_NOTIF_SETTINGS: u32 = 76;
/// Wi‑Fi list refused: open Privacy & Security > Location.
const A_WIFI_LOCATION: u32 = 80;
/// "Open Settings…" under the note about a switch Windows refused (`refused.rs`).
const A_WIFI_REFUSED: u32 = 81;
const A_BT_REFUSED: u32 = 82;
/// `A_FOCUS_FOR + i` = start Focus for `FOCUS_MINUTES[i]`.
const A_FOCUS_FOR: u32 = 77;
const FOCUS_MINUTES: [u32; 3] = [30, 60, 120];
// Display / Screen Mirroring views.
const A_HDR: u32 = 90;
/// "Connect to Wireless Display…" (the Cast flyout).
const A_CAST: u32 = 91;
/// `A_DMODE + i` = display mode `Mode::ALL[i]`.
const A_DMODE: u32 = 92;
/// `A_SINK + i` = wireless display row i (at most `MAX_SINKS`).
const A_SINK: u32 = 96;
const MAX_SINKS: usize = 4;
const A_NET: u32 = 100;
/// `A_BTDEV + i` = paired Bluetooth device row i.
const A_BTDEV: u32 = 200;
/// `A_BTNEAR + i` = nearby (unpaired) Bluetooth device row i.
const A_BTNEAR: u32 = 220;
/// Buttons of the Bluetooth sheets (pairing codes, device actions, forget confirm).
const A_BTS_PAIR_CANCEL: u32 = 240;
const A_BTS_PAIR: u32 = 241;
const A_BTS_RETRY: u32 = 242;
const A_BTS_SETTINGS: u32 = 243;
const A_BTS_CONNECT: u32 = 244;
const A_BTS_FORGET: u32 = 245;
const A_BTS_FORGET_OK: u32 = 246;
const A_BTS_SHEET_CANCEL: u32 = 247;
/// Most rows per list (their ids); a long one scrolls (`scroll.rs`).
const NET_ROWS: usize = (A_BTDEV - A_NET) as usize;
const BT_ROWS: usize = (A_BTNEAR - A_BTDEV) as usize;
const BT_NEAR_ROWS: usize = (A_BTS_PAIR_CANCEL - A_BTNEAR) as usize;
/// The "Nearby Devices" spinner turns for at most this long (HIG adaptation: bounded animation),
/// then the search goes on silently.
const BT_SPIN_SECS: f32 = 10.0;
/// Spinner step (12 spokes, one turn a second, like macOS).
const BT_SPIN_STEP_MS: u128 = 83;
/// `A_OUT + i` = audio output row i.
const A_OUT: u32 = 300;
/// One-shot timers on the panel window (spinner steps, a held-back slider move). Their callback
/// posts `WM_APP_PANEL_ASYNC`, so the app's own routing brings them to `on_async`.
const SPIN_TIMER: usize = 0x5350;
const DRAG_TIMER: usize = 0x5351;
/// "Forgetting…" waits this long for Windows' answer, then the list comes back (`FORGET_TIMER`).
const FORGET_TIMER: usize = 0x5352;
const BT_FORGET_MS: u32 = 5000;
/// A list's scroll bar fades a moment after the last move (`scroll.rs`).
const SCROLL_TIMER: usize = 0x5353;
/// A slider drag applies (audio / brightness) at most this often: a 1000 Hz mouse would
/// otherwise make hundreds of calls a second.
const DRAG_STEP_MS: u64 = 16;

// Glyph Segoe Fluent Icons / MDL2.
const G_WIFI: char = '\u{E701}';
const G_ETHERNET: char = '\u{E839}';
const G_BT: char = '\u{E702}';
const G_HOTSPOT: char = '\u{E704}';
const G_MOON: char = '\u{E708}';
const G_DARK: char = '\u{E793}';
const G_MIRROR: char = '\u{EC15}';
const G_MONITOR: char = '\u{E7F4}';
const G_SUN: char = '\u{E706}';
const G_NIGHT: char = '\u{F08C}';
const G_HEADPHONE: char = '\u{E7F6}';
const G_SPEAKERS: char = '\u{E7F5}';
const G_KEYBOARD: char = '\u{E765}';
const G_MOUSE: char = '\u{E962}';
const G_GAMEPAD: char = '\u{E7FC}';
const G_PHONE: char = '\u{E8EA}';
const G_PC: char = '\u{E7F8}';
const G_WATCH: char = '\u{E916}';
const G_CHECK: char = '\u{E73E}';
const G_MUSIC: char = '\u{EC4F}';
const G_VOL: char = '\u{E767}';
const G_MUTE: char = '\u{E74F}';
const G_PREV: char = '\u{E892}';
const G_PLAY: char = '\u{E768}';
const G_PAUSE: char = '\u{E769}';
const G_NEXT: char = '\u{E893}';
const G_LOCK: char = '\u{E72E}';
const G_OPEN: char = '\u{E8A7}';
const G_GEAR: char = '\u{E713}';
const G_LEFT: char = '\u{E76B}';
const G_RIGHT: char = '\u{E76C}';
const G_BELL: char = '\u{EA8F}';
const G_CLOCK: char = '\u{E823}';
const G_RETRY: char = '\u{E72C}';
// Display modes (Segoe Fluent): duplicate, extend, laptop / monitor only; HDR; cast.
const G_DUPLICATE: char = '\u{E8C8}';
const G_EXTEND: char = '\u{EBC6}';
const G_LAPTOP: char = '\u{E7F8}';
const G_HDR: char = '\u{E790}';
const G_CAST: char = '\u{EC15}';
const G_EQ: char = '\u{E9E9}';
/// English month names for the off-screen renders' sample dates (the calendar uses `system::locale`).
#[cfg(aroot_dev)]
const MONTH_NAMES: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// A connection attempt that hasn't reported back after this long is treated as failed.
const CONNECT_TIMEOUT_MS: u32 = 30_000;
/// A Bluetooth connect / disconnect that hasn't shown up after this long failed.
const BT_OP_TIMEOUT_MS: u32 = 15_000;
/// Control Center view change: height + cross-fade (HIG: animate size changes, <= 250 ms).
const VIEW_ANIM_SECS: f32 = 0.22;
/// Fade-out when a panel closes.
const CLOSE_SECS: f32 = 0.16;

/// What the Control Center shows: the module grid or one module's detail view (macOS).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CcView {
    Main,
    Wifi,
    Bluetooth,
    Hotspot,
    Focus,
    Display,
    Sound,
    /// Screen Mirroring: display mode (Win+P) and wireless displays.
    Mirror,
    Playing,
    /// Edit Controls: arrange, add and remove modules.
    Edit,
}

/// See [`Panel::watching`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Watching {
    pub wifi: bool,
    /// The Bluetooth radio, the brightness and Focus.
    pub controls: bool,
    /// The paired devices.
    pub bt_list: bool,
}

/// `kind` = the open panel. Pure: unit tested.
fn watching(kind: Option<PanelKind>, bt_list: bool) -> Watching {
    let controls = kind == Some(PanelKind::Control);
    Watching { wifi: controls || kind == Some(PanelKind::Wifi), controls, bt_list: controls && bt_list }
}

/// What the app must do after a click.
pub enum Ext {
    /// Close the panel, then open a URI (ms-settings:, etc.).
    Uri(&'static str),
    /// Close the panel, then send a key combo.
    Keys(Vec<u16>),
    /// Close the panel, then run a workflow command (`features::CMD_*`).
    Workflow(u32),
    /// Notification Center: open it, clear, open a notification (`ui::notify::Request`).
    Notify(crate::ui::notify::Request),
    /// Close the panel and bring the player to the front (Now Playing).
    Player(MediaInfo),
}

/// Result of one focus-watch tick (see [`Panel::focus_tick`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FocusTick {
    /// Keep watching.
    Keep,
    /// The panel got activated (WM_ACTIVATE takes over): stop the timer.
    Stop,
    /// Clicked outside / another window came to the front / Esc: close the panel.
    Close,
}

#[derive(Clone, Copy)]
enum Font {
    Title,
    Body,
    BodyBold,
    Small,
    SmallBold,
    Tiny,
}

#[derive(Clone, Copy, PartialEq)]
enum Align {
    Left,
    Right,
    Center,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Bright {
    Loading,
    Value(f32),
    Unsupported,
}

/// Display + Screen Mirroring state of the Control Center.
#[derive(Default)]
struct DispUi {
    /// Night light (`None` = unreadable: the row links to Settings).
    night: Option<NightLight>,
    night_loaded: bool,
    /// Display layout (`None` = not read yet).
    displays: Option<Displays>,
    mode_pending: Option<Mode>,
    mode_failed: bool,
    hdr_pending: Option<bool>,
    hdr_failed: bool,
    /// Wireless displays: `None` = still looking, `Some(None)` = Windows can't list them.
    sinks: Option<Option<Vec<String>>>,
    sinks_watching: bool,
}

#[derive(Clone)]
enum El {
    Card(D2D_RECT_F),
    /// A card with round ends (Control Center: a wide switch).
    Pill(D2D_RECT_F),
    /// Now Playing artwork (or a placeholder note when there is none).
    Art(D2D_RECT_F),
    /// `lay` = the text laid out once (in `relayout`), drawn as is on every frame.
    Text { r: D2D_RECT_F, t: String, f: Font, dim: bool, a: Align, lay: Option<IDWriteTextLayout> },
    Glyph { r: D2D_RECT_F, ch: char, size: f32, dim: bool },
    Circle { r: D2D_RECT_F, ch: char, on: bool, flat: bool, wifi: Option<u8>, id: u32, pending: bool },
    Row { r: D2D_RECT_F, id: u32 },
    /// A card's close button (Notification Center): shown while the pointer is on the card
    /// `row` or on the button itself, at the card's top-left corner like macOS.
    Dismiss { r: D2D_RECT_F, row: u32, id: u32 },
    Switch { r: D2D_RECT_F, on: bool, id: u32, pending: bool },
    /// The position in the track, with the time gone and left under it (seconds).
    Scrub { r: D2D_RECT_F, len: f64, pos: f64, id: u32 },
    /// A soft light over the panel in the artwork's colour.
    Tint { r: D2D_RECT_F, c: (f32, f32, f32) },
    /// Edit Controls: a round button on a module's corner.
    Badge { r: D2D_RECT_F, kind: modules::Badge, id: u32 },
    /// Edit Controls: the place a dragged module goes to, and what lifts the module off the panel.
    Slot(D2D_RECT_F),
    Lift(D2D_RECT_F),
    /// `dim` = muted: the level is shown faded.
    Slider { r: D2D_RECT_F, v: Option<f32>, ch: char, id: u32, dim: bool },
    Seg { r: D2D_RECT_F, labels: [&'static str; 3], sel: Option<usize>, id: u32 },
    Sep(f32, f32, f32),
    Battery { r: D2D_RECT_F, pct: u8, power: bar::Power, saver: bool },
    /// An upcoming date's calendar-colour bar (macOS Calendar "Up Next" list).
    Mark(D2D_RECT_F),
    /// A calendar day: `today` = accent circle, `mark` = a vault date (dot), `dim` = other month.
    Day { r: D2D_RECT_F, n: u32, today: bool, mark: bool, dim: bool, sel: bool },
    /// macOS indeterminate spinner (12 spokes), turning since `t0`.
    Spinner { r: D2D_RECT_F, t0: Instant },
    /// A push button (capsule) or a PIN field (`Btn::Field`).
    Button { r: D2D_RECT_F, t: String, style: Btn, id: u32 },
    /// Wi‑Fi sheet / menu parts (`panel/wifi.rs`).
    Wifi(wifi::WEl),
    /// An app's icon in the Sound view (or a glyph tile).
    Icon { r: D2D_RECT_F, icon: crate::ui::notify::Icon },
    /// Notification Center: a card, a stack's header, small buttons (`panel/notifications/`).
    Nc(notifications::NcEl),
    /// The elements up to `ListEnd` are the rows of a list that scrolls (`scroll.rs`).
    List(scroll::Area),
    ListEnd,
}

/// Push button styles (HIG: one prominent button per view; destructive in red, never primary).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Btn {
    Prominent,
    Plain,
    Destructive,
    Disabled,
    /// A text field showing `t` (`dim` placeholder when empty), with a caret.
    Field { empty: bool },
}

/// The icon font size on an icon's glyph tile `r`.
fn icon_glyph_size(r: &D2D_RECT_F) -> f32 {
    ((r.bottom - r.top) * 0.55).max(1.0)
}

impl El {
    /// Rect of an actionable element (for the focus ring and keyboard activation).
    fn rect_id(&self) -> Option<(D2D_RECT_F, u32)> {
        match self {
            El::Circle { r, id, .. } | El::Row { r, id } | El::Dismiss { r, id, .. } | El::Switch { r, id, .. } | El::Slider { r, id, .. } | El::Seg { r, id, .. } | El::Button { r, id, .. } | El::Scrub { r, id, .. } | El::Badge { r, id, .. } if *id != 0 => Some((*r, *id)),
            El::Wifi(w) => w.rect_id(),
            El::Nc(n) => n.rect_id(),
            _ => None,
        }
    }

    /// Move it down by `d` px (a list that scrolls).
    fn shift(&mut self, d: f32) {
        self.shift_by(0.0, d);
    }

    fn shift_by(&mut self, dx: f32, d: f32) {
        let r = match self {
            El::Card(r) | El::Pill(r) | El::Art(r) | El::Mark(r) | El::Slot(r) | El::Lift(r) => r,
            El::Scrub { r, .. } | El::Tint { r, .. } | El::Badge { r, .. } => r,
            El::Text { r, .. } | El::Glyph { r, .. } | El::Circle { r, .. } | El::Row { r, .. } | El::Dismiss { r, .. } | El::Switch { r, .. } | El::Slider { r, .. } | El::Seg { r, .. } => r,
            El::Battery { r, .. } | El::Day { r, .. } | El::Spinner { r, .. } | El::Button { r, .. } | El::Icon { r, .. } => r,
            El::Wifi(w) => w.rect_mut(),
            El::Nc(n) => return n.shift(d),
            El::Sep(l, r, y) => {
                *l += dx;
                *r += dx;
                *y += d;
                return;
            }
            El::List(_) | El::ListEnd => return,
        };
        r.left += dx;
        r.right += dx;
        r.top += d;
        r.bottom += d;
    }

    /// Only a picture of the control (Edit Controls): it takes no clicks.
    fn still(&mut self) {
        match self {
            El::Circle { id, .. } | El::Row { id, .. } | El::Dismiss { id, .. } | El::Switch { id, .. } | El::Slider { id, .. } | El::Seg { id, .. } | El::Button { id, .. } | El::Scrub { id, .. } | El::Badge { id, .. } => *id = 0,
            _ => {}
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<u32> {
        match self {
            El::Wifi(w) => return w.hit(x, y),
            El::Nc(n) => return n.hit(x, y),
            _ => {}
        }
        let (r, id) = match self {
            El::Circle { r, id, .. } | El::Row { r, id } | El::Dismiss { r, id, .. } | El::Switch { r, id, .. } | El::Slider { r, id, .. } | El::Seg { r, id, .. } | El::Button { r, id, .. } | El::Scrub { r, id, .. } | El::Badge { r, id, .. } => (r, *id),
            _ => return None,
        };
        (id != 0 && wg::inside(r, x, y)).then_some(id)
    }
}

/// Control Center width (DIP): a 4-column module grid with 10 DIP gaps, as on macOS.
const CC_W: f32 = 324.0;
/// Height of a row in a detail view (`cc_row`).
const CC_ROW: f32 = 36.0;

/// A Bluetooth pairing started from "Nearby Devices".
#[derive(Clone, Debug)]
struct BtPair {
    /// Attempt number (`btpair` events of a cancelled attempt are ignored).
    seq: u32,
    id: String,
    name: String,
    kind: BtKind,
    step: PairStep,
}

#[derive(Clone, Debug, PartialEq)]
enum PairStep {
    /// Waiting for Windows / the device ("Pairing…" on the row).
    Working,
    /// Does this code match the one on the device?
    Confirm(String),
    /// Type this code on the device.
    Display(String),
    /// The PIN typed so far.
    Pin(String),
    Failed(Fail),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum BtSheet {
    /// Connect / Disconnect (audio) and "Forget This Device…".
    Actions,
    /// "Forget “NAME”?" with Cancel / Forget.
    Forget,
    Forgetting,
    ForgetFailed,
}

fn key_down(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) < 0 }
}

/// `SPIN_TIMER` / `DRAG_TIMER` fired: once, then back to the app as `WM_APP_PANEL_ASYNC`.
unsafe extern "system" fn post_async(h: HWND, _msg: u32, id: usize, _time: u32) {
    let _ = KillTimer(Some(h), id);
    let _ = PostMessageW(Some(h), controls::WM_APP_PANEL_ASYNC, WPARAM(0), LPARAM(0));
}

pub struct Panel {
    pub host: GlassHost,
    pub bg: HWND,
    pub fg: HWND,
    surf: Surface,
    pub kind: Option<PanelKind>,
    pub open: bool,
    /// The wired link to the internet (name, speed): a row above the Wi-Fi list.
    pub wired: Option<(String, String)>,
    els: Vec<El>,
    w: f32,
    h: f32,
    margin: f32,
    sx: i32,
    sy: i32,
    /// The layout's scale: the display's (`base`) times Windows' text size (`set_scale`).
    s: f32,
    base: f32,
    /// The menu bar item it belongs to: left and right edge (screen px).
    anchor: (i32, i32),
    top: i32,
    mon: RECT,
    pub hover: Option<u32>,
    /// Keyboard focus (Tab / Shift+Tab), drawn as a focus ring.
    kbd_focus: Option<u32>,
    pressed: Option<u32>,
    drag: Option<u32>,
    /// Cursor minus knob center when the drag started (grabbing the knob never jumps).
    grab: f32,
    /// Pressed on a volume slider's speaker glyph (x at press): a click mutes, moving turns it into
    /// a drag of the slider `pressed`.
    mute_press: Option<f32>,
    /// SSID of the network row under the press (the list may re-sort before the release).
    pressed_net: Option<String>,
    /// SSID per network row id (`A_NET + i`).
    net_rows: Vec<String>,
    fonts: Vec<IDWriteTextFormat>,
    glyphs: Vec<(u32, IDWriteTextFormat)>,
    font_scale: f32,
    /// Delay (ms) until the panel should reload its status (e.g. after turning Wi-Fi on).
    pub want_refresh: Option<u32>,
    /// Brightness waiting to be sent (throttled; the worker also coalesces).
    pub pending_bright: Option<f32>,
    // ---- status
    batt: Option<BatteryInfo>,
    /// Windows couldn't read the battery (`batt` is None then; without this it means "no battery").
    batt_failed: bool,
    /// Calendar: upcoming dates (from the vault) and the shown month relative to today's.
    cal_events: Vec<crate::features::CalEvent>,
    cal_offset: i64,
    /// The upcoming date (index in `cal_events`) shown in the month (`cal_event_click`).
    cal_sel: Option<usize>,
    /// How reading the dates note went.
    cal_status: crate::features::today::Status,
    /// None = power mode not supported; Some(None) = a mode that isn't one of the three.
    mode: Option<Option<usize>>,
    wifi: WifiState,
    /// At least one Wi-Fi result arrived (the cached state is shown until then).
    wifi_loaded: bool,
    /// Wi-Fi radio switch in flight (target state).
    wifi_pending: Option<bool>,
    /// Switch confirmed, but WLAN may still report the old radio state for a moment.
    wifi_settle: Option<(bool, Instant)>,
    /// Windows refused the last switch: the note under it (until the next try, the radio
    /// following after all, or the panel closing).
    wifi_refused: Option<Refusal>,
    bt_refused: Option<Refusal>,
    bt: Option<bool>,
    bt_loaded: bool,
    bt_pending: Option<bool>,
    /// Network being joined + when.
    connecting: Option<(String, Instant)>,
    connect_failed: Option<String>,
    dark: bool,
    audio: Option<Audio>,
    vol: Option<(f32, bool)>,
    bright: Bright,
    disp: DispUi,
    media: Option<MediaInfo>,
    media_loaded: bool,
    power_regs: Vec<HPOWERNOTIFY>,
    mode_watch: Option<PowerModeWatch>,
    // ---- focus fallback (the panel couldn't be activated)
    watch: bool,
    watch_fg: HWND,
    /// Last seen state of left button, right button, Esc.
    watch_keys: [bool; 3],
    fade: Option<Instant>,
    /// The fade-in is a switch from another menu or panel of the bar (quick, no bloom).
    fade_quick: bool,
    /// The next `show` replaces another menu or panel of the bar.
    pub switching: bool,
    /// Opening: the glass grows out of its status item (0 -> 1 on a snappy spring).
    bloom: Option<crate::ui::motion::Spring>,
    /// The content drawn once at full size while it blooms (scaling text every frame would
    /// rasterise every glyph again: 5 ms a frame instead of under 1).
    bloom_bmp: Option<ID2D1Bitmap>,
    /// Closing: the panel fades out from this moment (it no longer takes input).
    closing: Option<Instant>,
    /// Micro-animations of the controls (hover, press, on/off, value), by element id.
    fx: Vec<(u32, Fx)>,
    clock: crate::ui::motion::Clock,
    // ---- Control Center views
    view: CcView,
    /// The view the next `show` of the Control Center opens on (the menu bar's Focus item).
    open_view: Option<CcView>,
    /// The view the current `els` were built for (a change cross-fades).
    built_view: Option<CcView>,
    /// Height animation: (start, height in px at the start).
    hanim: Option<(Instant, f32)>,
    /// Content cross-fade: (start, previous elements, slide direction +1 forward / -1 back).
    xfade: Option<(Instant, Vec<El>, f32)>,
    /// A view animation started: the app must run frames (`take_anim`).
    anim_kick: bool,
    bt_devs: Vec<BtDev>,
    /// None = not listed yet; Some(false) = Windows couldn't list them.
    bt_list_ok: Option<bool>,
    bt_watching: bool,
    /// Connect / disconnect requests in flight: (device id, target state, since).
    bt_ops: Vec<(String, bool, Instant)>,
    bt_failed: Option<String>,
    bt_rows: Vec<String>,
    pressed_bt: Option<String>,
    /// "Nearby Devices": unpaired devices found while the Bluetooth view is open.
    bt_near: Vec<Nearby>,
    bt_near_rows: Vec<String>,
    /// Discovery runs (since when: the spinner turns for the first `BT_SPIN_SECS`).
    bt_scan: Option<Instant>,
    /// Windows couldn't search for devices.
    bt_scan_failed: bool,
    /// Spinner steps last drawn (Wi‑Fi join, Bluetooth search; -1 = none or still).
    spin_drawn: (i64, i64),
    /// A slider move held back (`DRAG_STEP_MS`): the pointer x, applied by `on_async`.
    drag_pending: Option<f32>,
    /// When the dragged slider last applied its value.
    drag_last: Option<Instant>,
    /// The brush every frame draws with (made once for the render target).
    brush: Option<ID2D1SolidColorBrush>,
    /// `fx` of the previous step (kept to reuse its memory).
    fx_spare: Vec<(u32, Fx)>,
    /// The pairing in progress and its sheet.
    bt_pair: Option<BtPair>,
    /// Inline actions or the forget confirm under a paired device: (device id, sheet).
    bt_sheet: Option<(String, BtSheet)>,
    /// When "Forgetting…" started (it gives up after `BT_FORGET_MS`).
    bt_forget_at: Option<Instant>,
    /// A paired device that can't be connected from here was clicked: "Turn it on to connect".
    bt_hint: Option<String>,
    outputs: Vec<AudioOut>,
    outputs_loaded: bool,
    out_rows: Vec<String>,
    pressed_out: Option<String>,
    out_pending: Option<String>,
    out_failed: Option<String>,
    hotspot: Option<Hotspot>,
    hotspot_pending: Option<bool>,
    /// None = not supported; Some(on).
    focus: Option<bool>,
    focus_loaded: bool,
    focus_pending: Option<bool>,
    /// Artwork bitmap for `media.art` (keyed by its pixel buffer).
    art_bmp: Option<(usize, ID2D1Bitmap)>,
    /// Off-screen render (`--cc-render`): no windows, no workers; `shot_bg` fills the backdrop.
    offscreen: bool,
    shot_bg: Option<D2D1_COLOR_F>,
    /// Wi‑Fi sheets, the saved-network menu, join spinner, details (`panel/wifi.rs`).
    wfx: wifi::WifiUi,
    /// Notification Center: what it lists, which stacks are fanned out, where the cards are.
    nc: notifications::Nc,
    /// Notification Center: Windows' own center is linked (companion mode: the toasts).
    pub nc_windows_link: bool,
    /// Notification Center: the icons as drawn (baked once, not every frame).
    nc_icons: crate::ui::notify::IconCache,
    /// Where the lists that scroll are.
    lists: scroll::Lists,
    /// Control Center: its modules (Edit Controls), the apps' volumes and the microphone, the
    /// Now Playing view.
    grid: modules::Grid,
    mix: sound::Mix,
    np: playing::Np,
}

impl Panel {
    pub fn new(g: &Gfx, host: GlassHost, fg: HWND) -> Result<Panel> {
        controls::set_target(fg);
        Self::with_host(g, host, fg)
    }

    fn with_host(g: &Gfx, host: GlassHost, fg: HWND) -> Result<Panel> {
        Ok(Panel {
            bg: host.hwnd,
            host,
            fg,
            surf: Surface::new(g, 1, 1)?,
            kind: None,
            open: false,
            els: Vec::new(),
            w: 0.0,
            h: 0.0,
            margin: 0.0,
            sx: 0,
            sy: 0,
            s: 1.0,
            base: 1.0,
            anchor: (0, 0),
            top: 0,
            mon: RECT::default(),
            hover: None,
            kbd_focus: None,
            pressed: None,
            drag: None,
            grab: 0.0,
            mute_press: None,
            pressed_net: None,
            net_rows: Vec::new(),
            fonts: Vec::new(),
            glyphs: Vec::new(),
            font_scale: 0.0,
            want_refresh: None,
            pending_bright: None,
            batt: None,
            cal_events: Vec::new(),
            cal_offset: 0,
            cal_sel: None,
            cal_status: Default::default(),
            batt_failed: false,
            mode: None,
            wifi: WifiState::default(),
            wired: None,
            wifi_loaded: false,
            wifi_pending: None,
            wifi_settle: None,
            wifi_refused: None,
            bt_refused: None,
            bt: None,
            bt_loaded: false,
            bt_pending: None,
            connecting: None,
            connect_failed: None,
            dark: true,
            audio: None,
            vol: None,
            bright: Bright::Loading,
            disp: DispUi::default(),
            media: None,
            media_loaded: false,
            power_regs: Vec::new(),
            mode_watch: None,
            watch: false,
            watch_fg: HWND::default(),
            watch_keys: [false; 3],
            fade: None,
            fade_quick: false,
            switching: false,
            bloom: None,
            bloom_bmp: None,
            closing: None,
            fx: Vec::new(),
            clock: crate::ui::motion::Clock::new(),
            view: CcView::Main,
            open_view: None,
            built_view: None,
            hanim: None,
            xfade: None,
            anim_kick: false,
            bt_devs: Vec::new(),
            bt_list_ok: None,
            bt_watching: false,
            bt_ops: Vec::new(),
            bt_failed: None,
            bt_rows: Vec::new(),
            pressed_bt: None,
            bt_near: Vec::new(),
            bt_near_rows: Vec::new(),
            bt_scan: None,
            bt_scan_failed: false,
            spin_drawn: (-1, -1),
            drag_pending: None,
            drag_last: None,
            brush: None,
            fx_spare: Vec::new(),
            bt_pair: None,
            bt_sheet: None,
            bt_hint: None,
            bt_forget_at: None,
            outputs: Vec::new(),
            outputs_loaded: false,
            out_rows: Vec::new(),
            pressed_out: None,
            out_pending: None,
            out_failed: None,
            hotspot: None,
            hotspot_pending: None,
            focus: None,
            focus_loaded: false,
            focus_pending: None,
            art_bmp: None,
            offscreen: false,
            shot_bg: None,
            wfx: wifi::WifiUi::default(),
            nc: Default::default(),
            nc_windows_link: false,
            nc_icons: Default::default(),
            lists: Default::default(),
            grid: Default::default(),
            mix: Default::default(),
            np: Default::default(),
        })
    }

    // ------------------------------------------------------------ open / close

    /// Open (or switch to) a panel. Calling it again for the panel that is already open only
    /// re-applies the geometry (use after a DPI / display change). `anchor` = the left and right
    /// screen edge of its menu bar item.
    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, g: &Gfx, pal: &Palette, kind: PanelKind, anchor: (i32, i32), top: i32, mon: RECT, s: f32) {
        // Reopened while it still fades out: that fade ends now.
        self.finish_close();
        let want = self.open_view.take();
        if self.kind != Some(kind) || !self.open {
            self.kbd_focus = None;
            // The Control Center opens on its module grid (from the Focus item: on Focus),
            // without a view animation.
            self.view = want.filter(|_| kind == PanelKind::Control).unwrap_or(CcView::Main);
            self.built_view = None;
            self.hanim = None;
            self.xfade = None;
            self.lists = Default::default();
            self.nc.reset();
            self.wifi_reset(Some(kind));
        }
        self.anchor = anchor;
        self.top = top;
        self.mon = mon;
        self.set_scale(s);
        if self.open && self.kind == Some(kind) {
            // Re-anchored after a display change: a monitor may have come or gone, and the
            // Control Center shows the display mode (Screen Mirroring, HDR).
            if kind == PanelKind::Control && !self.offscreen {
                display::displays_read(self.origin());
            }
            self.relayout(g, pal);
            return;
        }
        if self.open {
            self.end_drag();
            self.stop_watching();
            // Sliding to another panel: what only the previous one showed ends, as in hide()
            // (otherwise its timeouts keep refreshing the new panel). A Wi‑Fi attempt carries
            // over between the Wi‑Fi panel and the Control Center, which both show it.
            if kind != PanelKind::Control {
                self.bt_ops.clear();
                self.bt_failed = None;
                self.bt_pending = None;
            }
            if !matches!(kind, PanelKind::Wifi | PanelKind::Control) {
                self.connecting = None;
                self.wifi_pending = None;
                self.wifi_settle = None;
            }
        }
        self.kind = Some(kind);
        self.hover = None;
        self.pressed = None;
        self.drag = None;
        self.mute_press = None;
        self.pressed_net = None;
        self.connect_failed = None;
        self.wifi_refused = None;
        self.bt_refused = None;
        self.dark = pal.dark;
        self.refresh_fast(kind);
        self.start_watching(kind);
        // A Wi‑Fi attempt that came along keeps its timeout (the previous panel's refresh timer
        // is gone): without it a lost result would leave "Connecting…" until the panel closes.
        if let Some((_, t)) = &self.connecting {
            self.want_refresh = Some(CONNECT_TIMEOUT_MS.saturating_sub(t.elapsed().as_millis() as u32).max(200));
        }
        // Replacing another menu or panel of the bar (sliding along it): a quick fade, the same
        // for every item. Appearing from nothing: fade and bloom.
        let switching = std::mem::take(&mut self.switching) || self.open;
        self.host.pointer(None, false);
        if switching {
            self.fade = Some(Instant::now());
            self.fade_quick = true;
            self.host.set_opacity(0.0);
            self.bloom = None;
            self.bloom_bmp = None;
            self.clock.reset();
            self.fx.clear();
        } else {
            self.fade = Some(Instant::now());
            self.fade_quick = false;
            self.host.set_opacity(0.0);
            // macOS 26: the panel blooms out of its menu bar item (Reduce Motion: a fade).
            self.bloom = (!crate::ui::appearance::reduce_motion()).then(|| {
                let mut b = crate::ui::motion::Spring::at(0.0);
                b.set(1.0);
                b
            });
            self.clock.reset();
            self.fx.clear();
        }
        self.relayout(g, pal);
        unsafe {
            let _ = ShowWindow(self.bg, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(self.fg, SW_SHOW);
            let ok = SetForegroundWindow(self.fg).as_bool();
            let _ = SetFocus(Some(self.fg));
            // Activation can be refused (foreground lock, opened via --panel): then no
            // WM_ACTIVATE ever closes the panel, so the app runs a cheap focus watch instead.
            let now = GetForegroundWindow();
            self.watch = !ok || now != self.fg;
            self.watch_fg = now;
        }
        self.watch_keys = [key_down(VK_LBUTTON.0), key_down(VK_RBUTTON.0), key_down(VK_ESCAPE.0)];
        self.open = true;
        // (The layout above ran before `open`: a spinner it shows starts turning now.)
        self.arm_spin();
    }

    pub fn hide(&mut self) {
        if !self.open {
            return;
        }
        self.end_drag();
        self.stop_watching();
        self.wifi_reset(None);
        self.open = false;
        self.kind = None;
        self.fade = None;
        self.watch = false;
        self.want_refresh = None;
        self.wifi_pending = None;
        self.wifi_settle = None;
        self.bt_pending = None;
        self.wifi_refused = None;
        self.bt_refused = None;
        self.connecting = None;
        self.connect_failed = None;
        self.view = CcView::Main;
        self.built_view = None;
        self.hanim = None;
        self.xfade = None;
        self.anim_kick = false;
        self.bt_ops.clear();
        self.bt_failed = None;
        self.bt_reset();
        self.out_pending = None;
        self.out_failed = None;
        self.hotspot_pending = None;
        self.focus_pending = None;
        self.disp.mode_pending = None;
        self.disp.mode_failed = false;
        self.disp.hdr_pending = None;
        self.disp.hdr_failed = false;
        unsafe {
            // Only our own capture (a pending mute click): never steal the dock's drag.
            if GetCapture() == self.fg {
                let _ = ReleaseCapture();
            }
            self.mute_press = None;
        }
        self.bloom = None;
        self.fx.clear();
        self.kill_timers();
        if crate::ui::appearance::reduce_motion() || self.offscreen {
            unsafe {
                let _ = ShowWindow(self.fg, SW_HIDE);
                let _ = ShowWindow(self.bg, SW_HIDE);
            }
            self.release_memory();
        } else {
            // A short fade-out (HIG: what appears also leaves with motion). It ignores the
            // pointer meanwhile, so a click right after closing reaches what is behind.
            self.closing = Some(Instant::now());
            click_through(self.fg, true);
        }
    }

    /// The panel is fading out (the app runs frames for it).
    pub fn closing(&self) -> bool {
        self.closing.is_some()
    }

    /// End a fade-out now (game mode, reopening): the windows go.
    pub fn finish_close(&mut self) {
        if self.closing.take().is_some() {
            click_through(self.fg, false);
            unsafe {
                let _ = ShowWindow(self.fg, SW_HIDE);
                let _ = ShowWindow(self.bg, SW_HIDE);
            }
            self.release_memory();
        }
    }

    /// Hidden: give the pixel memory back. The next show() lays out (and so resizes the
    /// surface) before its first present.
    fn release_memory(&mut self) {
        if self.offscreen {
            return;
        }
        self.surf.release();
        self.art_bmp = None;
        self.bloom_bmp = None;
        self.nc_icons.clear();
        self.nc.release();
    }

    /// The display's scale and, on top, Windows' text size (as far as a usual panel fits `mon`).
    fn set_scale(&mut self, s: f32) {
        self.base = s;
        self.s = s * textsize::zoom(s, textsize::size(&self.mon), (340.0, 480.0));
    }

    /// Register the live updates the panel shows (only while it is open).
    fn start_watching(&mut self, kind: PanelKind) {
        match kind {
            PanelKind::Battery => unsafe {
                for guid in [&GUID_ACDC_POWER_SOURCE, &GUID_BATTERY_PERCENTAGE_REMAINING, &GUID_POWER_SAVING_STATUS] {
                    if let Ok(h) = RegisterPowerSettingNotification(HANDLE(self.fg.0), guid, DEVICE_NOTIFY_WINDOW_HANDLE) {
                        self.power_regs.push(h);
                    }
                }
                self.mode_watch = PowerModeWatch::start();
            },
            PanelKind::Wifi => {
                if self.wifi_waiting() {
                    self.wifi_spin();
                }
                controls::wifi_watch(true);
            }
            PanelKind::Control => {
                controls::wifi_watch(false);
                controls::bluetooth_watch(true);
                controls::brightness_read();
                // The keyboard's brightness keys move the slider too.
                controls::brightness_watch(true);
                controls::media_watch(controls::MediaUser::ControlCenter, true);
                devices::focus_watch(true);
                devices::hotspot_read();
                devices::outputs_read();
                // The Screen Mirroring tile shows the display mode.
                display::displays_read(self.origin());
                self.mic_sync(true);
            }
            PanelKind::Calendar | PanelKind::Notifications => {}
        }
    }

    /// Top-left of the monitor the panel is on (its HDR state is the one shown).
    fn origin(&self) -> (i32, i32) {
        (self.mon.left, self.mon.top)
    }

    /// Live data a Control Center detail view needs (started when it opens; the Bluetooth
    /// device watcher is stopped again when the view is left or the panel closes).
    fn watch_view(&mut self, v: CcView) {
        if self.offscreen {
            return;
        }
        if v != CcView::Bluetooth && self.bt_watching {
            self.bt_watching = false;
            devices::bt_watch(false);
            // Leaving the view ends discovery and any pairing (the sheets go with it).
            self.bt_reset();
        }
        self.mic_sync(true);
        self.mix_watch(v == CcView::Sound);
        self.np_watch(v == CcView::Playing);
        if v != CcView::Mirror && self.disp.sinks_watching {
            self.disp.sinks_watching = false;
            display::sinks_watch(false);
        }
        match v {
            CcView::Display => {
                self.disp.night = display::night_read();
                self.disp.night_loaded = true;
                display::displays_read(self.origin());
            }
            CcView::Mirror if !self.disp.sinks_watching => {
                self.disp.sinks_watching = true;
                self.disp.sinks = None;
                display::sinks_watch(true);
                display::displays_read(self.origin());
            }
            _ => {}
        }
        match v {
            CcView::Wifi => {
                if self.wifi_waiting() {
                    self.wifi_spin();
                }
                controls::wifi_watch(true);
            }
            CcView::Bluetooth if !self.bt_watching => {
                self.bt_watching = true;
                self.bt_list_ok = None;
                devices::bt_watch(true);
            }
            CcView::Sound => devices::outputs_read(),
            CcView::Hotspot => devices::hotspot_read(),
            CcView::Display => controls::brightness_read(),
            _ => {}
        }
    }

    /// Show a Control Center view (from a click, a right-click or Esc / back).
    fn set_view(&mut self, g: &Gfx, pal: &Palette, v: CcView) {
        if self.kind != Some(PanelKind::Control) || self.view == v {
            return;
        }
        // A drag or press of the old view ends here (Esc mid-drag): the new view's slider with
        // the same id must not take it over.
        if self.mute_press.take().is_some() {
            unsafe {
                if GetCapture() == self.fg {
                    let _ = ReleaseCapture();
                }
            }
        }
        // (A position that was only being looked for is left.)
        self.np.held = None;
        self.end_drag();
        self.view = v;
        self.kbd_focus = None;
        self.hover = None;
        self.pressed = None;
        self.pressed_net = None;
        self.pressed_bt = None;
        self.pressed_out = None;
        self.bt_failed = None;
        self.out_failed = None;
        self.edit_end();
        self.lists = Default::default();
        self.wifi_view_changed();
        self.watch_view(v);
        self.relayout(g, pal);
    }

    /// The menu bar's Focus item: the next Control Center opens on its Focus view; one that is
    /// open already goes there.
    pub fn focus_view(&mut self, g: &Gfx, pal: &Palette) {
        if self.open && self.kind == Some(PanelKind::Control) {
            self.set_view(g, pal, CcView::Focus);
        } else {
            self.open_view = Some(CcView::Focus);
        }
    }

    /// Esc: a detail view goes back to the module grid. false = nothing to go back to (close).
    pub fn back(&mut self, g: &Gfx, pal: &Palette) -> bool {
        // A Wi‑Fi menu or sheet closes first (back to the list).
        if self.wifi_back(g, pal) {
            return true;
        }
        if !self.open || self.kind != Some(PanelKind::Control) || self.view == CcView::Main {
            return false;
        }
        // Esc closes an open Bluetooth sheet first (HIG: Esc cancels).
        if self.view == CcView::Bluetooth && self.bt_dismiss() {
            self.relayout(g, pal);
            return true;
        }
        self.set_view(g, pal, CcView::Main);
        true
    }

    /// What this panel watches now and stops itself when it closes (System Settings, leaving a
    /// pane that watches the same thing, leaves that alone).
    pub fn watching(&self) -> Watching {
        watching(self.kind.filter(|_| self.open), self.bt_watching)
    }

    fn stop_watching(&mut self) {
        match self.kind {
            Some(PanelKind::Battery) => unsafe {
                for h in self.power_regs.drain(..) {
                    let _ = UnregisterPowerSettingNotification(h);
                }
                self.mode_watch = None;
            },
            Some(PanelKind::Wifi) => controls::wifi_unwatch(),
            Some(PanelKind::Control) => {
                controls::wifi_unwatch();
                controls::bluetooth_watch(false);
                controls::brightness_watch(false);
                controls::media_watch(controls::MediaUser::ControlCenter, false);
                devices::focus_watch(false);
                self.mic_sync(false);
                self.mix_watch(false);
                self.np_watch(false);
                self.edit_end();
                if self.bt_watching {
                    self.bt_watching = false;
                    devices::bt_watch(false);
                }
                if self.disp.sinks_watching {
                    self.disp.sinks_watching = false;
                    display::sinks_watch(false);
                }
                self.bt_reset();
                // Dropping it unregisters the audio callbacks; re-acquired on the next open
                // (the default device may change meanwhile).
                self.audio = None;
            }
            Some(PanelKind::Calendar) | Some(PanelKind::Notifications) | None => {}
        }
        self.flush_brightness();
    }

    /// Status that's quick to read (called before the panel appears).
    fn refresh_fast(&mut self, kind: PanelKind) {
        match kind {
            PanelKind::Battery => {
                let b = controls::battery_read();
                self.batt_failed = b.is_err();
                self.batt = b.ok().flatten();
                self.mode = controls::power_mode();
            }
            PanelKind::Wifi | PanelKind::Calendar | PanelKind::Notifications => {}
            PanelKind::Control => {
                self.dark = shell::system_dark_mode();
                if self.audio.is_none() {
                    self.audio = Audio::open();
                }
                if self.drag != Some(A_VOL) {
                    self.vol = self.audio.as_ref().and_then(|a| a.read());
                }
                if self.grid.has(modules::Module::Night) && !self.offscreen {
                    self.disp.night = display::night_read();
                    self.disp.night_loaded = true;
                }
            }
        }
    }

    /// Called just after the panel appeared (TIMER_PANEL_LOAD): live volume updates.
    pub fn load_slow(&mut self, _g: &Gfx, _pal: &Palette) {
        if self.open && self.kind == Some(PanelKind::Control) {
            if let Some(a) = &mut self.audio {
                a.watch();
            }
        }
    }

    /// "Try Again": ask again for what couldn't be read (the caller lays out again).
    fn retry(&mut self) {
        match (self.kind, self.view) {
            (Some(PanelKind::Battery), _) => self.refresh_fast(PanelKind::Battery),
            (Some(PanelKind::Calendar), _) => self.set_calendar_events(crate::features::today::retry()),
            (Some(PanelKind::Wifi), _) | (Some(PanelKind::Control), CcView::Wifi) => {
                self.wifi = WifiState::default();
                self.wifi_loaded = false;
                self.wifi_spin();
                controls::wifi_retry();
            }
            (Some(PanelKind::Control), CcView::Bluetooth) => {
                self.bt_list_ok = None;
                devices::bt_watch(true);
            }
            _ => {}
        }
    }

    /// Re-read everything (TIMER_PANEL_REFRESH, power / theme changes).
    pub fn refresh(&mut self, g: &Gfx, pal: &Palette) {
        let Some(k) = self.kind else { return };
        self.refresh_fast(k);
        if let Some((ssid, t)) = &self.connecting {
            let ms = t.elapsed().as_millis() as u32;
            if ms >= CONNECT_TIMEOUT_MS - 500 {
                self.connect_failed = Some(ssid.clone());
                self.connecting = None;
            } else {
                // Another refresh took the timer: come back when the attempt times out.
                self.want_refresh = Some(CONNECT_TIMEOUT_MS - ms);
            }
        }
        // Bluetooth requests that never showed up as a connection change failed.
        if let Some(i) = self.bt_ops.iter().position(|(_, _, t)| t.elapsed().as_millis() as u32 >= BT_OP_TIMEOUT_MS - 500) {
            let (id, target, _) = self.bt_ops.remove(i);
            if target {
                self.bt_failed = Some(id);
            }
        }
        if let Some(oldest) = self.bt_ops.iter().map(|(_, _, t)| t.elapsed().as_millis() as u32).max() {
            let left = BT_OP_TIMEOUT_MS.saturating_sub(oldest).max(200);
            self.want_refresh = Some(self.want_refresh.map_or(left, |w| w.min(left)));
        }
        match k {
            // Scan again (e.g. after the radio was switched on): also in the Control Center's
            // Wi‑Fi list, which would say "No networks found" until Windows scans by itself.
            PanelKind::Wifi => controls::wifi_watch(true),
            PanelKind::Control if self.view == CcView::Wifi => controls::wifi_watch(true),
            PanelKind::Control => controls::wifi_refresh(),
            PanelKind::Battery | PanelKind::Calendar | PanelKind::Notifications => {}
        }
        self.relayout(g, pal);
    }

    /// Results from the workers / system callbacks (`WM_APP_PANEL_ASYNC`).
    /// May return an action (e.g. open Settings after a denied radio switch).
    pub fn on_async(&mut self, g: &Gfx, pal: &Palette, results: Vec<Res>) -> Option<Ext> {
        if !self.open {
            return None;
        }
        let kind = self.kind?;
        let mut ext = None;
        // The Wi‑Fi fields changed (typing): rebuild (Join may become enabled). A caret blink
        // only draws again.
        let (typed, blink) = self.wifi_sync();
        let (mut layout, mut values) = (typed, false);
        // "Forgetting…" got no answer in time (`FORGET_TIMER`): back to the list.
        if self.bt_forget_at.is_some_and(|t| t.elapsed().as_millis() + 50 >= BT_FORGET_MS as u128) {
            self.bt_forget_at = None;
            if self.bt_sheet.as_ref().is_some_and(|(_, s)| *s == BtSheet::Forgetting) {
                self.bt_sheet = None;
                layout = true;
            }
        }
        // A slider move held back by the drag throttle.
        if let Some(x) = self.drag_pending.take() {
            if let Some(id) = self.drag {
                self.drag_last = Some(Instant::now());
                self.drag_to(id, x);
                values = true;
            }
        }
        for r in results {
            match r {
                Res::Wifi(mut st) => {
                    let settle = self.wifi_settle.filter(|(_, at)| at.elapsed().as_millis() < 4000).map(|(v, _)| v);
                    if self.wifi_pending.is_none() && settle == Some(st.radio_on) {
                        self.wifi_settle = None;
                    }
                    if let Some(t) = self.wifi_pending.or(settle) {
                        if st.radio_on != t {
                            st.radio_on = t;
                            st.nets.clear();
                            st.scanning = t;
                        }
                    }
                    if let (Some((ssid, _)), Some(c)) = (&self.connecting, st.connected()) {
                        if c.ssid == *ssid {
                            self.connecting = None;
                        }
                    }
                    if self.wifi_refused.is_some_and(|r| r.solved_by(st.radio_on)) {
                        self.wifi_refused = None;
                    }
                    // A search began: its spinner turns from here (a join's keeps its own start).
                    if st.scanning && (!self.wifi.scanning || self.wfx.spin.is_none()) && self.connecting.is_none() {
                        self.wifi_spin();
                    }
                    self.wifi = st;
                    self.wifi_loaded = true;
                    layout = true;
                }
                Res::WifiConnect { ssid, ok, .. } => {
                    if self.connecting.as_ref().map(|c| c.0 == ssid).unwrap_or(false) {
                        self.connecting = None;
                        if !ok {
                            self.connect_failed = Some(ssid);
                        }
                        layout = true;
                    }
                }
                Res::Radio { wifi: false, state } => {
                    if self.bt_pending.is_none() {
                        self.bt = state;
                        // (No adapter: the view says so itself.)
                        if self.bt_refused.is_some_and(|r| state.is_none_or(|on| r.solved_by(on))) {
                            self.bt_refused = None;
                        }
                    }
                    self.bt_loaded = true;
                    layout = true;
                }
                // WLAN is the source of truth for the Wi-Fi radio.
                Res::Radio { wifi: true, .. } => controls::wifi_refresh(),
                Res::RadioSet { wifi: true, on, result } => {
                    self.wifi_pending = None;
                    self.wifi_refused = result.refusal(true, on);
                    if result == RadioResult::Ok {
                        self.wifi_settle = Some((on, Instant::now()));
                        if on {
                            // The adapter needs a moment before it can scan.
                            self.want_refresh = Some(2500);
                        }
                        controls::wifi_refresh();
                    } else {
                        // Nothing changed: the switch goes back, the note says why, and the list
                        // a switch-off had already cleared comes back.
                        self.wifi.radio_on = !on;
                        controls::wifi_refresh();
                    }
                    layout = true;
                }
                Res::RadioSet { wifi: false, on, result } => {
                    self.bt_pending = None;
                    // (No adapter: the view says so itself.)
                    self.bt_refused = result.refusal(false, on).filter(|_| result != RadioResult::NoDevice);
                    if result == RadioResult::NoDevice {
                        self.bt = None;
                    } else if result != RadioResult::Ok {
                        self.bt = Some(!on);
                    }
                    layout = true;
                }
                Res::Bright(v) => {
                    // Not while dragging / before the dragged value was sent (the set posts the
                    // applied value afterwards; older reads are dropped by the worker).
                    if self.drag != Some(A_BRIGHT) && self.pending_bright.is_none() {
                        let was_supported = self.bright != Bright::Unsupported;
                        self.bright = v.map(Bright::Value).unwrap_or(Bright::Unsupported);
                        // "Not supported" adds a label: rebuild.
                        if was_supported != (self.bright != Bright::Unsupported) {
                            layout = true;
                        } else {
                            values = true;
                        }
                    }
                }
                Res::Display(m) => {
                    match m {
                        display::Msg::Displays(d) => self.disp.displays = Some(d),
                        display::Msg::ModeSet { ok, d } => {
                            self.disp.mode_pending = None;
                            self.disp.mode_failed = !ok;
                            self.disp.displays = Some(d);
                        }
                        display::Msg::HdrSet { ok, d } => {
                            self.disp.hdr_pending = None;
                            self.disp.hdr_failed = !ok;
                            self.disp.displays = Some(d);
                        }
                        display::Msg::Sinks(s) => {
                            if !self.disp.sinks_watching {
                                continue;
                            }
                            self.disp.sinks = Some(s);
                        }
                    }
                    layout = true;
                }
                Res::Volume(level, muted) => {
                    if self.drag != Some(A_VOL) {
                        self.vol = Some((level, muted));
                        values = true;
                    }
                }
                Res::AudioDevice => {
                    if let Some(a) = &mut self.audio {
                        a.reacquire();
                        self.vol = a.read();
                        values = true;
                    }
                    if self.view == CcView::Sound {
                        devices::outputs_read();
                        // The apps' volumes are those on the output in use.
                        self.mix_reopen();
                    }
                }
                Res::AudioList => {
                    if self.view == CcView::Sound {
                        devices::outputs_read();
                    }
                }
                Res::Outputs(list) => {
                    self.outputs = list;
                    self.outputs_loaded = true;
                    // The grid's output button shows the current output's kind too.
                    layout = true;
                }
                Res::OutputSet { id, ok } => {
                    self.out_pending = None;
                    self.out_failed = (!ok).then_some(id);
                    layout = true;
                }
                Res::BtDevices(list) => {
                    self.bt_list_ok = Some(list.is_some());
                    self.bt_devs = list.unwrap_or_default();
                    // A request is done once the device shows the state it asked for.
                    let devs = &self.bt_devs;
                    self.bt_ops.retain(|(id, target, _)| devs.iter().find(|d| d.id == *id).map(|d| d.connected != *target).unwrap_or(false));
                    // A forgotten device is gone: its sheet and hint go with it.
                    if let Some((id, _)) = &self.bt_sheet {
                        if !devs.iter().any(|d| d.id == *id) {
                            self.bt_sheet = None;
                        }
                    }
                    if self.bt_hint.as_ref().is_some_and(|h| devs.iter().any(|d| d.id == *h && d.connected)) {
                        self.bt_hint = None;
                    }
                    layout |= self.view == CcView::Bluetooth;
                }
                Res::Bt(ev) => layout |= self.bt_event(ev),
                Res::BtOp { id, ok } => {
                    if !ok {
                        // Windows refused the request: no Bluetooth audio filter for this device.
                        if let Some(i) = self.bt_ops.iter().position(|o| o.0 == id) {
                            let (_, target, _) = self.bt_ops.remove(i);
                            self.bt_failed = target.then_some(id);
                        }
                        layout = true;
                    }
                }
                Res::Hotspot(h) => {
                    if self.hotspot_pending.is_none() {
                        self.hotspot = Some(h);
                        layout = true;
                    }
                }
                Res::HotspotSet(h) => {
                    self.hotspot_pending = None;
                    self.hotspot = Some(h);
                    layout = true;
                }
                Res::Focus(v) => {
                    self.focus_loaded = true;
                    if self.focus_pending.is_none() {
                        self.focus = v;
                        layout = true;
                    }
                }
                Res::FocusSet(v) => {
                    self.focus_pending = None;
                    self.focus_loaded = true;
                    self.focus = v;
                    layout = true;
                }
                Res::Media(m) => {
                    if kind == PanelKind::Control {
                        self.media_news(m);
                        layout = true;
                    }
                }
                Res::Mix(n) => layout |= self.mix_news(n),
                Res::PowerMode(m) => {
                    if kind == PanelKind::Battery {
                        self.mode = m;
                        layout = true;
                    }
                }
                Res::Wlan(r) => {
                    if let Some(e) = self.wifi_res(r) {
                        ext = Some(e);
                    }
                    layout = true;
                }
            }
        }
        let spin = self.spin_tick(g, pal) | self.list_bar_tick() | self.np_tick();
        if layout {
            self.relayout(g, pal);
        } else if values {
            self.relayout_values(g, pal);
        } else if blink || spin {
            self.render(g, pal);
        }
        ext
    }

    // ------------------------------------------------------------ focus fallback

    /// The panel isn't the active window: the app should call [`Panel::focus_tick`] on a
    /// short timer while it stays open (GetForegroundWindow / GetAsyncKeyState, no hooks).
    pub fn needs_focus_watch(&self) -> bool {
        self.open && self.watch
    }

    /// `bar` = the menu bar's screen rect (clicks there are handled by the bar itself).
    pub fn focus_tick(&mut self, bar: Option<RECT>) -> FocusTick {
        if !self.open || !self.watch {
            return FocusTick::Stop;
        }
        let fg = unsafe { GetForegroundWindow() };
        if fg == self.fg {
            // Activated after all (e.g. the user clicked it): WM_ACTIVATE handles the rest.
            self.watch = false;
            return FocusTick::Stop;
        }
        if !fg.is_invalid() && fg != self.watch_fg && fg != self.bg {
            return FocusTick::Close;
        }
        let now = [key_down(VK_LBUTTON.0), key_down(VK_RBUTTON.0), key_down(VK_ESCAPE.0)];
        let prev = std::mem::replace(&mut self.watch_keys, now);
        if now[2] && !prev[2] {
            return FocusTick::Close;
        }
        if (now[0] && !prev[0]) || (now[1] && !prev[1]) {
            let mut p = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut p);
            }
            let in_rect = |r: &RECT| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
            if !self.contains_screen(p) && !bar.map(|b| in_rect(&b)).unwrap_or(false) {
                return FocusTick::Close;
            }
        }
        FocusTick::Keep
    }

    /// Is this screen point on the visible panel?
    pub fn contains_screen(&self, p: POINT) -> bool {
        self.open && self.inside((p.x - self.sx) as f32, (p.y - self.sy) as f32)
    }

    // ------------------------------------------------------------ layout

    fn relayout(&mut self, g: &Gfx, pal: &Palette) {
        self.bloom_bmp = None;
        let Some(kind) = self.kind else { return };
        let (old_h, old_view) = (self.cur_h(), self.built_view);
        let was = self.edit_was();
        let prev = std::mem::take(&mut self.els);
        self.lists.untrim();
        let (w, h) = loop {
            self.els.clear();
            // (Also when it is laid out twice.)
            let _ = self.edit_was();
            self.lists.clear_laid();
            self.wifi_prepare(g);
            self.net_rows.clear();
            self.bt_rows.clear();
            self.out_rows.clear();
            let (w, h) = match kind {
                PanelKind::Battery => self.build_battery(),
                PanelKind::Wifi => self.build_wifi(),
                PanelKind::Control => self.build_control(),
                PanelKind::Calendar => self.build_calendar(),
                PanelKind::Notifications => self.build_notifications(g),
            };
            // Enlarged by Windows' text size and now taller than the display: as large as fits
            // (and it stays so until the panel closes: going back to a shorter view must not
            // change its width).
            let room = (self.mon.bottom - self.top) as f32 - 12.0 * self.base;
            // (A list that scrolls gives way first.)
            if h > room && self.trim_lists(h - room) {
                continue;
            }
            // (Many modules or apps on a small display: a little smaller than usual, or
            // the last ones and "Done" would be out of reach.)
            let least = if kind == PanelKind::Control { self.base * 0.8 } else { self.base };
            if self.s <= least || h <= room {
                break (w, h);
            }
            self.s = (self.s * (room / h).min(0.98)).max(least);
        };
        let s = self.s;
        self.list_follow_sheet();
        self.wifi_overlay(w, h);
        self.built_view = (kind == PanelKind::Control).then_some(self.view);
        self.w = (w * s).round();
        self.h = h.round();
        self.margin = (30.0 * s).ceil();
        // Control Center: a new view cross-fades (and slides) in while the panel grows or shrinks
        // to it; a height change inside a view (devices arriving) animates the height only.
        let animate = self.open && !self.offscreen && kind == PanelKind::Control && old_view.is_some() && old_h > 0.0;
        if animate && old_view != self.built_view {
            let reduce = crate::ui::appearance::reduce_motion();
            let fwd = old_view == Some(CcView::Main);
            self.xfade = Some((Instant::now(), prev, if reduce { 0.0 } else if fwd { 1.0 } else { -1.0 }));
            self.hanim = (!reduce && (old_h - self.h).abs() > 0.5).then(|| (Instant::now(), old_h));
            self.anim_kick = true;
        } else if animate && (old_h - self.h).abs() > 0.5 && !crate::ui::appearance::reduce_motion() {
            self.hanim = Some((Instant::now(), old_h));
            self.anim_kick = true;
        } else if !animate {
            self.hanim = None;
            self.xfade = None;
        }
        self.prepare_text(g);
        self.edit_from(&was);
        self.place();
        self.render(g, pal);
        self.arm_spin();
        self.np_arm();
    }

    /// Lay out the new elements' texts once (frames only draw them) and make the glyph formats
    /// they need.
    fn prepare_text(&mut self, g: &Gfx) {
        self.ensure_fonts(g);
        let mut els = std::mem::take(&mut self.els);
        for e in els.iter_mut() {
            if let El::Text { r, t, f, a, lay, .. } = e {
                if let Some(fmt) = self.font(*f, *a) {
                    let w: Vec<u16> = t.encode_utf16().collect();
                    *lay = unsafe { g.dw.CreateTextLayout(&w, fmt, (r.right - r.left).max(0.0), (r.bottom - r.top).max(0.0)) }.ok();
                }
            }
        }
        self.els = els;
        self.ensure_glyphs(g);
    }

    /// The icon-font sizes the elements (and a view fading out) draw with.
    fn ensure_glyphs(&mut self, g: &Gfx) {
        let s = self.s;
        let size = |e: &El| match e {
            El::Glyph { size, .. } => Some(*size),
            El::Circle { r, .. } => Some((r.bottom - r.top) * 0.46),
            El::Slider { r, .. } => Some((r.bottom - r.top) * 0.56),
            El::Art(r) => Some((r.bottom - r.top) * 0.42),
            El::Nc(n) => n.glyph_size(s),
            El::Icon { r, .. } => Some(icon_glyph_size(r)),
            El::Wifi(w) => w.glyph_size(),
            _ => None,
        };
        let n = self.els.len();
        let m = self.xfade.as_ref().map(|x| x.1.len()).unwrap_or(0);
        for i in 0..n + m {
            let sz = if i < n { size(&self.els[i]) } else { self.xfade.as_ref().and_then(|x| size(&x.1[i - n])) };
            if let Some(sz) = sz {
                let key = (sz * 10.0) as u32;
                if !self.glyphs.iter().any(|(k, _)| *k == key) {
                    let _ = self.glyph_font(g, sz);
                }
            }
        }
    }

    fn text(&mut self, r: D2D_RECT_F, t: impl Into<String>, f: Font, dim: bool, a: Align) {
        self.els.push(El::Text { r, t: t.into(), f, dim, a, lay: None });
    }

    fn glyph(&mut self, r: D2D_RECT_F, ch: char, size: f32, dim: bool) {
        self.els.push(El::Glyph { r, ch, size, dim });
    }

    fn row(&mut self, y: f32, w: f32, ch: char, label: &str, id: u32) -> f32 {
        let s = self.s;
        let h = 30.0 * s;
        let (p, wr) = (14.0 * s, w * s - 14.0 * s);
        self.els.push(El::Row { r: rf(6.0 * s, y, w * s - 6.0 * s, y + h), id });
        self.glyph(rf(p, y, p + 18.0 * s, y + h), ch, 14.0 * s, true);
        self.text(rf(p + 26.0 * s, y, wr, y + h), label, Font::Body, false, Align::Left);
        y + h
    }
}

/// Let the pointer pass through a layered window (while it fades out) or not.
fn click_through(h: HWND, on: bool) {
    if h.is_invalid() {
        return;
    }
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let t = WS_EX_TRANSPARENT.0 as isize;
        let want = if on { ex | t } else { ex & !t };
        if want != ex {
            SetWindowLongPtrW(h, GWL_EXSTYLE, want);
        }
    }
}

#[cfg(test)]
mod watch_tests {
    use super::*;

    #[test]
    fn only_the_panel_that_watches_it_stops_it() {
        let none = Watching::default();
        assert_eq!(watching(None, false), none);
        // These watch nothing System Settings watches: its panes stop their own.
        for k in [PanelKind::Battery, PanelKind::Calendar, PanelKind::Notifications] {
            assert_eq!(watching(Some(k), false), none);
        }
        assert_eq!(watching(Some(PanelKind::Wifi), false), Watching { wifi: true, ..none });
        assert_eq!(watching(Some(PanelKind::Control), false), Watching { wifi: true, controls: true, bt_list: false });
        assert!(watching(Some(PanelKind::Control), true).bt_list);
    }
}
