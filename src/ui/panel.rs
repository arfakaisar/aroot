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
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_LBUTTON, VK_LEFT, VK_RBUTTON, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Matrix3x2;

use crate::system::controls::{self, Audio, BatteryInfo, MediaCmd, MediaInfo, PowerModeWatch, RadioResult, Res, WifiNet, WifiState};
use crate::system::btpair::{self, Fail, Nearby, PairResult, Prompt};
use crate::system::devices::{self, AudioOut, BtDev, BtKind, Hotspot, OutKind};
use crate::system::display::{self, Displays, Mode, NightLight};
use crate::system::shell;
use crate::ui::backdrop::GlassHost;
use crate::ui::bar;
use crate::ui::gfx::*;

// Wi‑Fi sheets (password, enterprise, Join Other Network), the saved-network menu, details.
mod wifi;
pub use wifi::render_wifi_shots;

pub const PANEL_RADIUS: f32 = 18.0;

/// Corner radius per panel (HIG concentric corners): Wi‑Fi and Battery are status *menus*
/// (menu radius 12, rows 6); Control Center = card 14 + padding 12; the calendar keeps 18.
pub fn panel_radius(kind: Option<PanelKind>) -> f32 {
    match kind {
        Some(PanelKind::Wifi) | Some(PanelKind::Battery) => crate::ui::menu::MENU_RADIUS,
        Some(PanelKind::Control) => 26.0,
        _ => PANEL_RADIUS,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PanelKind {
    Battery,
    Wifi,
    Control,
    /// aroot's own calendar (clock click): month grid, dates from the vault, links to
    /// Windows notifications and date settings.
    Calendar,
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
const A_SETTINGS: u32 = 21;
const A_WIFI_SETTINGS: u32 = 22;
const A_WIN_NETS: u32 = 23;
const A_BATT_SETTINGS: u32 = 24;
const A_MODE: u32 = 26;
const A_DISCONNECT: u32 = 27;
const A_CAL_PREV: u32 = 30;
const A_CAL_NEXT: u32 = 31;
const A_CAL_TODAY: u32 = 32;
const A_CAL_NOTIF: u32 = 33;
const A_CAL_SETTINGS: u32 = 34;
/// `A_CAL_EVENT + i` = upcoming date row i (opens the note).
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
/// Rows shown per Bluetooth list.
const BT_ROWS: usize = 10;
const BT_NEAR_ROWS: usize = 6;
/// The "Nearby Devices" spinner turns for at most this long (HIG adaptation: bounded animation),
/// then the search goes on silently.
const BT_SPIN_SECS: f32 = 10.0;
/// Spinner step (12 spokes, one turn a second, like macOS).
const BT_SPIN_STEP_MS: u128 = 83;
/// `A_OUT + i` = audio output row i.
const A_OUT: u32 = 300;

// Glyph Segoe Fluent Icons / MDL2.
const G_WIFI: char = '\u{E701}';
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
// Display modes (Segoe Fluent): duplicate, extend, laptop / monitor only; HDR; cast.
const G_DUPLICATE: char = '\u{E8C8}';
const G_EXTEND: char = '\u{EBC6}';
const G_LAPTOP: char = '\u{E7F8}';
const G_HDR: char = '\u{E790}';
const G_CAST: char = '\u{EC15}';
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
}

/// What the app must do after a click.
pub enum Ext {
    /// Close the panel, then open a URI (ms-settings:, etc.).
    Uri(&'static str),
    /// Close the panel, then send a key combo.
    Keys(Vec<u16>),
    /// Close the panel, then run a workflow command (`features::CMD_*`).
    Workflow(u32),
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
    /// Now Playing artwork (or a placeholder note when there is none).
    Art(D2D_RECT_F),
    Text { r: D2D_RECT_F, t: String, f: Font, dim: bool, a: Align },
    Glyph { r: D2D_RECT_F, ch: char, size: f32, dim: bool },
    Circle { r: D2D_RECT_F, ch: char, on: bool, flat: bool, wifi: Option<u8>, id: u32, pending: bool },
    Row { r: D2D_RECT_F, id: u32 },
    Switch { r: D2D_RECT_F, on: bool, id: u32, pending: bool },
    /// `dim` = muted: the level is shown faded.
    Slider { r: D2D_RECT_F, v: Option<f32>, ch: char, id: u32, dim: bool },
    Seg { r: D2D_RECT_F, labels: [&'static str; 3], sel: Option<usize>, id: u32 },
    Sep(f32, f32, f32),
    Battery { r: D2D_RECT_F, pct: u8, power: bar::Power },
    /// A calendar day: `today` = accent circle, `mark` = a vault date (dot), `dim` = other month.
    Day { r: D2D_RECT_F, n: u32, today: bool, mark: bool, dim: bool },
    /// macOS indeterminate spinner (12 spokes), turning since `t0`.
    Spinner { r: D2D_RECT_F, t0: Instant },
    /// A push button (capsule) or a PIN field (`Btn::Field`).
    Button { r: D2D_RECT_F, t: String, style: Btn, id: u32 },
    /// Wi‑Fi sheet / menu parts (`panel/wifi.rs`).
    Wifi(wifi::WEl),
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

impl El {
    /// Rect of an actionable element (for the focus ring and keyboard activation).
    fn rect_id(&self) -> Option<(D2D_RECT_F, u32)> {
        match self {
            El::Circle { r, id, .. } | El::Row { r, id } | El::Switch { r, id, .. } | El::Slider { r, id, .. } | El::Seg { r, id, .. } | El::Button { r, id, .. } if *id != 0 => Some((*r, *id)),
            El::Wifi(w) => w.rect_id(),
            _ => None,
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<u32> {
        if let El::Wifi(w) = self {
            return w.hit(x, y);
        }
        let (r, id) = match self {
            El::Circle { r, id, .. } | El::Row { r, id } | El::Switch { r, id, .. } | El::Slider { r, id, .. } | El::Seg { r, id, .. } | El::Button { r, id, .. } => (r, *id),
            _ => return None,
        };
        (id != 0 && x >= r.left && x <= r.right && y >= r.top && y <= r.bottom).then_some(id)
    }
}

/// Control Center width (DIP): a 4-column module grid with 10 DIP gaps, as on macOS.
const CC_W: f32 = 324.0;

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

fn bt_glyph(k: BtKind) -> char {
    match k {
        BtKind::Headphones => G_HEADPHONE,
        BtKind::Speaker => G_SPEAKERS,
        BtKind::Keyboard => G_KEYBOARD,
        BtKind::Mouse => G_MOUSE,
        BtKind::Gamepad => G_GAMEPAD,
        BtKind::Phone => G_PHONE,
        BtKind::Computer => G_PC,
        BtKind::Watch => G_WATCH,
        BtKind::Other => G_BT,
    }
}

/// A pairing code as people read it: digits spaced out, in two groups of three.
fn group_code(code: &str) -> String {
    let spaced = |t: &str| t.chars().map(String::from).collect::<Vec<_>>().join("\u{2009}");
    if code.len() == 6 && code.chars().all(|c| c.is_ascii_digit()) {
        format!("{}\u{2002}\u{2002}{}", spaced(&code[..3]), spaced(&code[3..]))
    } else {
        spaced(code)
    }
}

/// Greedy word wrap by an estimated line length (text is laid out without measuring; each
/// line still ends in "…" if the estimate was short).
fn wrap_words(t: &str, max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for w in t.split(' ') {
        if !cur.is_empty() && cur.chars().count() + 1 + w.chars().count() > max {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(w);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn out_glyph(k: OutKind) -> char {
    match k {
        OutKind::Headphones => G_HEADPHONE,
        OutKind::Display => G_MONITOR,
        OutKind::Speakers | OutKind::Other => G_SPEAKERS,
    }
}

/// Knob center of a capsule slider (the fill ends at the knob's right edge).
/// Micro-animation state of one control (by element id): springs for the hover highlight,
/// the press, the on/off state and the shown value (slider level, segment). Each keeps its
/// velocity when the target flips mid-way (a quick double toggle never jumps).
#[derive(Clone, Copy, Debug)]
struct Fx {
    hover: f32,
    hv: f32,
    press: f32,
    pv: f32,
    on: f32,
    ov: f32,
    val: f32,
    vv: f32,
}

/// Targets of one control: (id, hover, press, on, value, dragging it now).
type FxTarget = (u32, f32, f32, f32, f32, bool);

impl Fx {
    fn rest(t: &FxTarget) -> Fx {
        Fx { hover: t.1, hv: 0.0, press: t.2, pv: 0.0, on: t.3, ov: 0.0, val: t.4, vv: 0.0 }
    }

    fn at_rest_on(&self, t: &FxTarget) -> bool {
        self.hover == t.1 && self.press == t.2 && self.on == t.3 && self.val == t.4 && self.hv == 0.0 && self.pv == 0.0 && self.ov == 0.0 && self.vv == 0.0
    }
}

/// The rim of a small Liquid Glass capsule (a held knob): bright on top, fainter below,
/// faded in with `p`.
unsafe fn glass_rim_capsule(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: D2D1_ROUNDED_RECT, s: f32, p: f32) {
    let w = (1.1 * s).max(1.0);
    let i = w / 2.0;
    let inner = rr(r.rect.left + i, r.rect.top + i, r.rect.right - i, r.rect.bottom - i, (r.radiusX - i).max(0.0));
    match linear(rt, pt(0.0, r.rect.top), pt(0.0, r.rect.bottom), &[(0.0, col(1.0, 1.0, 1.0, 0.95 * p)), (0.5, col(1.0, 1.0, 1.0, 0.35 * p)), (1.0, col(1.0, 1.0, 1.0, 0.7 * p))]) {
        Some(b) => rt.DrawRoundedRectangle(&inner, &b, w, None),
        None => {
            brush.SetColor(&col(1.0, 1.0, 1.0, 0.8 * p));
            rt.DrawRoundedRectangle(&inner, brush, w, None);
        }
    }
    // A faint dark contour outside keeps it readable on light tracks.
    brush.SetColor(&col(0.0, 0.0, 0.0, 0.10 * p));
    rt.DrawRoundedRectangle(&rr(r.rect.left - 0.5, r.rect.top - 0.5, r.rect.right + 0.5, r.rect.bottom + 0.5, r.radiusX + 0.5), brush, 1.0, None);
}

/// `m` scaled by `k` around (cx, cy) in the space `m` maps from (press feedback).
fn scaled_at(m: &Matrix3x2, k: f32, cx: f32, cy: f32) -> Matrix3x2 {
    Matrix3x2::scale_around(k, k, pt(cx, cy)) * *m
}

fn mix(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    let t = t.clamp(0.0, 1.0);
    col(a.r + (b.r - a.r) * t, a.g + (b.g - a.g) * t, a.b + (b.b - a.b) * t, a.a + (b.a - a.a) * t)
}

fn knob_x(r: &D2D_RECT_F, v: f32) -> f32 {
    let h = r.bottom - r.top;
    r.left + h / 2.0 + (r.right - r.left - h).max(1.0) * v.clamp(0.0, 1.0)
}

/// Inverse of [`knob_x`]: the value whose knob center is at `x`.
fn value_at(r: &D2D_RECT_F, x: f32) -> f32 {
    let h = r.bottom - r.top;
    ((x - r.left - h / 2.0) / (r.right - r.left - h).max(1.0)).clamp(0.0, 1.0)
}

fn key_down(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) < 0 }
}

pub struct Panel {
    pub host: GlassHost,
    pub bg: HWND,
    pub fg: HWND,
    surf: Surface,
    pub kind: Option<PanelKind>,
    pub open: bool,
    els: Vec<El>,
    w: f32,
    h: f32,
    margin: f32,
    sx: i32,
    sy: i32,
    s: f32,
    anchor_right: i32,
    top: i32,
    mon: RECT,
    pub hover: Option<u32>,
    /// Keyboard focus (Tab / Shift+Tab), drawn as a focus ring.
    kbd_focus: Option<u32>,
    pressed: Option<u32>,
    drag: Option<u32>,
    /// Cursor minus knob center when the drag started (grabbing the knob never jumps).
    grab: f32,
    /// Pressed on the speaker glyph (x at press): a click mutes, moving turns it into a drag.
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
    /// Calendar: upcoming dates (from the vault) and the shown month relative to today's.
    cal_events: Vec<crate::features::CalEvent>,
    cal_offset: i64,
    /// None = power mode not supported; Some(None) = a mode that isn't one of the three.
    mode: Option<Option<usize>>,
    wifi: WifiState,
    /// At least one Wi-Fi result arrived (the cached state is shown until then).
    wifi_loaded: bool,
    /// Wi-Fi radio switch in flight (target state).
    wifi_pending: Option<bool>,
    /// Switch confirmed, but WLAN may still report the old radio state for a moment.
    wifi_settle: Option<(bool, Instant)>,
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
    /// Spinner step last drawn.
    bt_spin: u128,
    /// The pairing in progress and its sheet.
    bt_pair: Option<BtPair>,
    /// Inline actions or the forget confirm under a paired device: (device id, sheet).
    bt_sheet: Option<(String, BtSheet)>,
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
}

impl Panel {
    /// One animation step: the fade-in and the Control Center's view change (height +
    /// cross-fade). true = still running.
    pub fn fade_step(&mut self, g: &Gfx, pal: &Palette) -> bool {
        if let Some(t0) = self.closing {
            let t = t0.elapsed().as_secs_f32() / CLOSE_SECS;
            if t >= 1.0 {
                self.finish_close();
                return false;
            }
            let a = 1.0 - ease_out(t);
            self.host.set_opacity(a);
            self.surf.present(self.fg, self.sx, self.sy, (a * 255.0) as u8);
            return true;
        }
        if !self.open {
            return false;
        }
        let dt = self.clock.dt();
        let mut running = false;
        let mut fade_a = None;
        // Bloom: the glass and its content grow out of the status item.
        let mut bloom_frame = false;
        if let Some(b) = &mut self.bloom {
            bloom_frame = true;
            if !b.step(crate::ui::motion::snappy(0.42), dt, 0.0005) {
                self.bloom = None;
                self.bloom_bmp = None;
            }
        }
        let fx_moving = self.fx_step(dt);
        running |= self.bloom.is_some() || fx_moving;
        let drawn = self.hanim.is_some() || self.xfade.is_some() || bloom_frame || fx_moving;
        running |= self.bt_spin_frame(g, pal, drawn);
        if self.fade.is_some() {
            let (a, r) = self.fade_now();
            self.host.set_opacity(a);
            fade_a = Some(a);
            running |= r;
            if !r {
                self.fade = None;
            }
        }
        if self.hanim.is_some() || self.xfade.is_some() || bloom_frame {
            let done_h = self.hanim.map(|(t, _)| t.elapsed().as_secs_f32() >= VIEW_ANIM_SECS).unwrap_or(true);
            let done_x = self.xfade.as_ref().map(|(t, _, _)| t.elapsed().as_secs_f32() >= VIEW_ANIM_SECS).unwrap_or(true);
            if done_h {
                self.hanim = None;
            }
            if done_x {
                self.xfade = None;
            }
            running |= !(done_h && done_x);
            // Every frame moves the glass; the last one also shrinks the window to its final size.
            self.place();
            self.render(g, pal);
        } else if self.wifi_animating() || fx_moving {
            // The Wi‑Fi join spinner / wrong-password shake, control micro-animations (bounded).
            running |= self.wifi_animating();
            self.render(g, pal);
        } else if let Some(a) = fade_a {
            self.surf.present(self.fg, self.sx, self.sy, (a * 255.0) as u8);
        }
        if !running {
            self.clock.reset();
        }
        running
    }

    /// What every control's micro-animation heads for now.
    fn fx_targets(&self) -> Vec<FxTarget> {
        let held = |id: u32| self.pressed == Some(id) && self.drag.is_none();
        self.els
            .iter()
            .filter_map(|e| {
                let (id, on, val) = match e {
                    El::Circle { id, on, .. } => (*id, *on as u8 as f32, 0.0),
                    El::Switch { id, on, .. } => (*id, *on as u8 as f32, 0.0),
                    El::Slider { id, v, .. } => (*id, 0.0, v.unwrap_or(0.0)),
                    El::Seg { id, sel, .. } => (*id, 0.0, sel.map(|i| i as f32).unwrap_or(-1.0)),
                    El::Row { id, .. } | El::Button { id, .. } => (*id, 0.0, 0.0),
                    _ => return None,
                };
                if id == 0 {
                    return None;
                }
                let dragging = self.drag == Some(id) || (matches!(e, El::Slider { .. }) && self.mute_press.is_some() && self.pressed == Some(id));
                let press = if dragging || held(id) { 1.0 } else { 0.0 };
                Some((id, (self.hover == Some(id)) as u8 as f32, press, on, val, dragging))
            })
            .collect()
    }

    /// Advance the micro-animations. true = some still move. New controls start at rest.
    fn fx_step(&mut self, dt: f32) -> bool {
        use crate::ui::motion::{step, Curve};
        let hover_in = crate::ui::motion::smooth(0.12);
        let hover_out = crate::ui::motion::smooth(0.28);
        // Press: in fast, out with a little spring (the control pops back).
        let press_in = crate::ui::motion::smooth(0.1);
        let press_out = Curve::new(0.42, 0.32).tamed();
        let flip = Curve::new(0.36, 0.22).tamed();
        let glide = crate::ui::motion::smooth(0.26);
        let mut moving = false;
        let mut next = Vec::new();
        for t in self.fx_targets() {
            let mut f = self.fx.iter().find(|(i, _)| *i == t.0).map(|(_, f)| *f).unwrap_or_else(|| Fx::rest(&t));
            let (hc, pc) = (if t.1 > f.hover { hover_in } else { hover_out }, if t.2 > f.press { press_in } else { press_out });
            moving |= step(&mut f.hover, &mut f.hv, t.1, hc, dt, 0.003);
            moving |= step(&mut f.press, &mut f.pv, t.2, pc, dt, 0.003);
            moving |= step(&mut f.on, &mut f.ov, t.3, flip, dt, 0.002);
            if t.5 || t.4 < 0.0 || f.val < 0.0 {
                // Dragging: the knob is the pointer (no lag). No selection: nothing glides.
                f.val = t.4;
                f.vv = 0.0;
            } else {
                moving |= step(&mut f.val, &mut f.vv, t.4, glide, dt, 0.001);
            }
            next.push((t.0, f));
        }
        self.fx = next;
        moving
    }

    /// Some control isn't where its state says (a hover, press or state change just came in).
    fn fx_pending(&self) -> bool {
        self.fx_targets().iter().any(|t| self.fx.iter().find(|(i, _)| *i == t.0).is_some_and(|(_, f)| !f.at_rest_on(t)))
    }

    fn fx(&self, id: u32) -> Option<&Fx> {
        if id == 0 {
            return None;
        }
        self.fx.iter().find(|(i, _)| *i == id).map(|(_, f)| f)
    }

    /// A view animation was started by the last call: the app runs frames (`fade_step`).
    pub fn take_anim(&mut self) -> bool {
        std::mem::take(&mut self.anim_kick)
    }

    pub fn new(g: &Gfx, host: GlassHost, fg: HWND) -> Result<Panel> {
        controls::set_target(fg);
        Self::with_host(g, host, fg)
    }

    /// A panel that never shows a window (`--cc-render`): renders into its surface only.
    pub fn offscreen(g: &Gfx, dark: bool) -> Result<Panel> {
        let mut p = Self::with_host(g, GlassHost::new(None, HWND::default(), dark), HWND::default())?;
        p.offscreen = true;
        Ok(p)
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
            anchor_right: 0,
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
            mode: None,
            wifi: WifiState::default(),
            wifi_loaded: false,
            wifi_pending: None,
            wifi_settle: None,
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
            bt_spin: 0,
            bt_pair: None,
            bt_sheet: None,
            bt_hint: None,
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
        })
    }

    // ------------------------------------------------------------ open / close

    /// Open (or switch to) a panel. Calling it again for the panel that is already open only
    /// re-applies the geometry (use after a DPI / display change).
    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, g: &Gfx, pal: &Palette, kind: PanelKind, anchor_right: i32, top: i32, mon: RECT, s: f32) {
        // Reopened while it still fades out: that fade ends now.
        self.finish_close();
        if self.kind != Some(kind) || !self.open {
            self.kbd_focus = None;
            // The Control Center always opens on its module grid, without a view animation.
            self.view = CcView::Main;
            self.built_view = None;
            self.hanim = None;
            self.xfade = None;
            self.wifi_reset(Some(kind));
        }
        self.anchor_right = anchor_right;
        self.top = top;
        self.mon = mon;
        self.s = s;
        if self.open && self.kind == Some(kind) {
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
        self.dark = pal.dark;
        self.refresh_fast(kind);
        self.start_watching(kind);
        // Replacing another menu or panel of the bar (sliding along it): a quick fade, the same
        // for every item. Appearing from nothing: fade and bloom.
        let switching = std::mem::take(&mut self.switching) || self.open;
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
    }

    /// The fade-in right now: (alpha, still running).
    fn fade_now(&self) -> (f32, bool) {
        match (self.fade, self.fade_quick) {
            (Some(t0), true) => {
                let t = t0.elapsed().as_secs_f32() / crate::ui::menu::SWITCH_FADE;
                (ease_out(t), t < 1.0)
            }
            (f, _) => fade_alpha(f),
        }
    }

    /// Bloom: (scale, origin x, origin y in surface pixels) while the panel grows open.
    fn bloom_k(&self) -> Option<(f32, f32, f32)> {
        let b = self.bloom?;
        let k = 0.86 + 0.14 * b.x;
        let m = self.margin;
        // From the status item: about where its icon sits (the panel's right edge follows it).
        let ox = (self.anchor_right as f32 - self.sx as f32 - 14.0 * self.s).clamp(m, m + self.w);
        Some((k, ox, m))
    }

    /// The glass rect in surface pixels right now (height animation and bloom applied).
    fn glass_now(&self) -> D2D_RECT_F {
        let m = self.margin;
        let g = rf(m, m, m + self.w, m + self.cur_h());
        match self.bloom_k() {
            Some((k, ox, oy)) => rf(ox + (g.left - ox) * k, oy + (g.top - oy) * k, ox + (g.right - ox) * k, oy + (g.bottom - oy) * k),
            None => g,
        }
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
            PanelKind::Wifi => controls::wifi_watch(true),
            PanelKind::Control => {
                controls::wifi_watch(false);
                controls::bluetooth_watch(true);
                controls::brightness_read();
                controls::media_watch(true);
                devices::focus_watch(true);
                devices::hotspot_read();
                devices::outputs_read();
                // The Screen Mirroring tile shows the display mode.
                display::displays_read(self.origin());
            }
            PanelKind::Calendar => {}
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
            CcView::Wifi => controls::wifi_watch(true),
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
        self.view = v;
        self.kbd_focus = None;
        self.hover = None;
        self.pressed = None;
        self.bt_failed = None;
        self.out_failed = None;
        self.wifi_view_changed();
        self.watch_view(v);
        self.relayout(g, pal);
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
                controls::media_watch(false);
                devices::focus_watch(false);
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
            Some(PanelKind::Calendar) | None => {}
        }
        self.flush_brightness();
    }

    /// Status that's quick to read (called before the panel appears).
    fn refresh_fast(&mut self, kind: PanelKind) {
        match kind {
            PanelKind::Battery => {
                self.batt = controls::battery();
                self.mode = controls::power_mode();
            }
            PanelKind::Wifi | PanelKind::Calendar => {}
            PanelKind::Control => {
                self.dark = shell::system_dark_mode();
                if self.audio.is_none() {
                    self.audio = Audio::open();
                }
                if self.drag != Some(A_VOL) {
                    self.vol = self.audio.as_ref().and_then(|a| a.read());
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
            // Scan again (e.g. after the radio was switched on).
            PanelKind::Wifi => controls::wifi_watch(true),
            PanelKind::Control => controls::wifi_refresh(),
            PanelKind::Battery | PanelKind::Calendar => {}
        }
        self.relayout(g, pal);
    }

    /// Results from the workers / system callbacks (`WM_APP_PANEL_ASYNC`).
    /// May return an action (e.g. open Settings after a denied radio switch).
    pub fn on_async(&mut self, g: &Gfx, pal: &Palette) -> Option<Ext> {
        let results = controls::take_results();
        if !self.open {
            return None;
        }
        let kind = self.kind?;
        let mut ext = None;
        // The Wi‑Fi fields changed (typing): rebuild (Join may become enabled). A caret blink
        // only draws again.
        let (typed, blink) = self.wifi_sync();
        let (mut layout, mut values) = (typed, false);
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
                    }
                    self.bt_loaded = true;
                    layout = true;
                }
                // WLAN is the source of truth for the Wi-Fi radio.
                Res::Radio { wifi: true, .. } => controls::wifi_refresh(),
                Res::RadioSet { wifi: true, on, result } => {
                    self.wifi_pending = None;
                    if result == RadioResult::TimedOut {
                        // Windows didn't answer: nothing changed. Show the real state, no Settings.
                        self.wifi.radio_on = !on;
                        controls::wifi_refresh();
                    } else if result == RadioResult::Ok {
                        self.wifi_settle = Some((on, Instant::now()));
                        if on {
                            // The adapter needs a moment before it can scan.
                            self.want_refresh = Some(2500);
                        }
                        controls::wifi_refresh();
                    } else {
                        self.wifi.radio_on = !on;
                        ext = Some(Ext::Uri("ms-settings:network-wifi"));
                    }
                    layout = true;
                }
                Res::RadioSet { wifi: false, on, result } => {
                    self.bt_pending = None;
                    if result == RadioResult::TimedOut {
                        // Windows didn't answer: keep the previous state, no Settings.
                        self.bt = Some(!on);
                    } else if result != RadioResult::Ok {
                        self.bt = if result == RadioResult::NoDevice { None } else { Some(!on) };
                        ext = Some(Ext::Uri("ms-settings:bluetooth"));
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
                        self.media = m;
                        self.media_loaded = true;
                        layout = true;
                    }
                }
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
        if layout {
            self.relayout(g, pal);
        } else if values {
            self.relayout_values(g, pal);
        } else if blink {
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
        let s = self.s;
        let (old_h, old_view) = (self.cur_h(), self.built_view);
        let prev = std::mem::take(&mut self.els);
        self.wifi_prepare(g);
        self.net_rows.clear();
        self.bt_rows.clear();
        self.out_rows.clear();
        let (w, h) = match kind {
            PanelKind::Battery => self.build_battery(),
            PanelKind::Wifi => self.build_wifi(),
            PanelKind::Control => self.build_control(),
            PanelKind::Calendar => self.build_calendar(),
        };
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
        self.place();
        self.render(g, pal);
    }

    /// 0..1 progress (eased) of an animation that started at `t`.
    fn anim_t(t: Instant) -> f32 {
        ease_out(t.elapsed().as_secs_f32() / VIEW_ANIM_SECS)
    }

    /// Height of the glass right now (animated between views).
    fn cur_h(&self) -> f32 {
        match self.hanim {
            Some((t, from)) => from + (self.h - from) * Self::anim_t(t),
            None => self.h,
        }
    }

    /// Position the windows: the glass at its current height, the content window big enough for
    /// the whole animation (its extra rows are transparent, so clicks go through them).
    fn place(&mut self) {
        let s = self.s;
        let x = (self.anchor_right as f32 - self.w + 6.0 * s)
            .min(self.mon.right as f32 - self.w - 8.0 * s)
            .max(self.mon.left as f32 + 8.0 * s)
            .round() as i32;
        let y = self.top;
        self.sx = x - self.margin as i32;
        self.sy = y - self.margin as i32;
        let tall = self.hanim.map(|(_, from)| from.max(self.h)).unwrap_or(self.h);
        let sw = (self.w + self.margin * 2.0) as i32;
        let sh = (tall + self.margin * 2.0).ceil() as i32;
        let _ = self.surf.resize(sw, sh);
        if self.offscreen {
            return;
        }
        // The glass face: the same (snapped) rect the chrome is drawn at, bloom included.
        let gl = self.glass_now();
        let (gx, gy) = ((self.sx as f32 + gl.left).round() as i32, (self.sy as f32 + gl.top).round() as i32);
        let (gr, gb) = ((self.sx as f32 + gl.right).round() as i32, (self.sy as f32 + gl.bottom).round() as i32);
        let _ = (x, y);
        self.host.place(gx, gy, gr - gx, gb - gy, panel_radius(self.kind) * s, true);
        unsafe {
            crate::ui::motion::prof_phase(crate::ui::motion::PH_PLACE, || {
                let _ = SetWindowPos(self.fg, Some(HWND_TOPMOST), self.sx, self.sy, sw, sh, SWP_NOACTIVATE);
            });
        }
    }

    fn text(&mut self, r: D2D_RECT_F, t: impl Into<String>, f: Font, dim: bool, a: Align) {
        self.els.push(El::Text { r, t: t.into(), f, dim, a });
    }

    fn glyph(&mut self, r: D2D_RECT_F, ch: char, size: f32, dim: bool) {
        self.els.push(El::Glyph { r, ch, size, dim });
    }

    fn circle(&mut self, r: D2D_RECT_F, ch: char, on: bool, pending: bool) {
        self.els.push(El::Circle { r, ch, on, flat: false, wifi: None, id: 0, pending });
    }

    fn build_battery(&mut self) -> (f32, f32) {
        let s = self.s;
        let w = 292.0;
        let (p, wr) = (14.0 * s, w * s - 14.0 * s);
        let mut y = 10.0 * s;
        self.text(rf(p, y, wr, y + 26.0 * s), "Battery", Font::Title, false, Align::Left);
        match &self.batt {
            Some(b) => {
                let (pct, charging, ac, saver, left) = (b.percent, b.charging, b.ac, b.saver, b.secs_left);
                let power = if charging { bar::Power::Charging } else if ac { bar::Power::Plugged } else { bar::Power::Battery };
                self.els.push(El::Battery { r: rf(wr - 30.0 * s, y, wr, y + 26.0 * s), pct, power });
                self.text(rf(p, y, wr - 36.0 * s, y + 26.0 * s), format!("{pct}%"), Font::BodyBold, true, Align::Right);
                y += 30.0 * s;
                let src = if ac { "Power Source: Power Adapter" } else { "Power Source: Battery" };
                self.text(rf(p, y, wr, y + 17.0 * s), src, Font::Small, true, Align::Left);
                y += 18.0 * s;
                let status = if ac && pct >= 100 {
                    "Fully charged".to_string()
                } else if ac {
                    if charging { "Charging".to_string() } else { "Plugged in, not charging".to_string() }
                } else {
                    match left {
                        Some(sec) => format!("About {} h {} min remaining", sec / 3600, (sec % 3600) / 60),
                        None => "Estimating time remaining…".to_string(),
                    }
                };
                self.text(rf(p, y, wr, y + 17.0 * s), status, Font::Small, true, Align::Left);
                y += 18.0 * s;
                if saver {
                    self.text(rf(p, y, wr, y + 17.0 * s), "Battery saver is on", Font::Small, true, Align::Left);
                    y += 18.0 * s;
                }
            }
            None => {
                y += 30.0 * s;
                self.text(rf(p, y, wr, y + 17.0 * s), "No battery", Font::Small, true, Align::Left);
                y += 18.0 * s;
            }
        }
        y += 8.0 * s;
        self.els.push(El::Sep(p, wr, y));
        y += 10.0 * s;
        if let Some(sel) = self.mode {
            self.text(rf(p, y, wr, y + 16.0 * s), "Power Mode", Font::SmallBold, true, Align::Left);
            if sel.is_none() {
                self.text(rf(p, y, wr, y + 16.0 * s), "Custom", Font::Tiny, true, Align::Right);
            }
            y += 21.0 * s;
            self.els.push(El::Seg { r: rf(p, y, wr, y + 28.0 * s), labels: ["Low Power", "Automatic", "High Power"], sel, id: A_MODE });
            y += 38.0 * s;
            self.els.push(El::Sep(p, wr, y));
            y += 6.0 * s;
        }
        // No "Show Percentage" here: it is Settings > Menu Bar's switch (one place for it).
        y = self.row(y, w, G_GEAR, "Battery Settings…", A_BATT_SETTINGS);
        (w, y + 8.0 * s)
    }

    fn build_wifi(&mut self) -> (f32, f32) {
        let s = self.s;
        let w = 300.0;
        let (p, wr) = (14.0 * s, w * s - 14.0 * s);
        let mut y = 10.0 * s;
        self.text(rf(p, y, wr, y + 30.0 * s), "Wi‑Fi", Font::Title, false, Align::Left);
        if self.wifi.present {
            let sh = 22.0 * s;
            let cy = y + 15.0 * s;
            let pending = self.wifi_pending.is_some();
            self.els.push(El::Switch { r: rf(wr - 38.0 * s, cy - sh / 2.0, wr, cy + sh / 2.0), on: self.wifi.radio_on, id: A_WIFI, pending });
        }
        y += 34.0 * s;
        // A password / Join Other Network sheet takes the list's place (macOS).
        if self.wfx.sheet.is_some() {
            return (w, self.sheet_layout(y, w));
        }
        y = self.wifi_list(y, w);
        y += 4.0 * s;
        self.els.push(El::Sep(p, wr, y));
        y += 6.0 * s;
        y = self.row(y, w, G_GEAR, "Wi‑Fi Settings…", A_WIFI_SETTINGS);
        (w, y + 8.0 * s)
    }

    /// The network list (Wi‑Fi panel and the Control Center's Wi‑Fi view).
    fn wifi_list(&mut self, mut y: f32, w: f32) -> f32 {
        let s = self.s;
        let (p, wr) = (14.0 * s, w * s - 14.0 * s);
        if !self.wifi.present {
            let msg = if self.wifi_loaded { "No Wi‑Fi adapter" } else { "Loading…" };
            self.text(rf(p, y, wr, y + 18.0 * s), msg, Font::Small, true, Align::Left);
            y += 22.0 * s;
        } else if self.wifi.radio_on {
            let nets = self.wifi.nets.clone();
            if let Some(c) = nets.iter().find(|n| n.connected) {
                self.text(rf(p, y, wr, y + 16.0 * s), "Connected Network", Font::SmallBold, true, Align::Left);
                y += 19.0 * s;
                y = self.net_row(y, w, c, true, 0);
                // Opened with Alt (Option-click): the connection details.
                y = self.wifi_details(y, w);
            }
            let others: Vec<&WifiNet> = nets.iter().filter(|n| !n.connected).take(8).collect();
            if !others.is_empty() {
                y += 4.0 * s;
                self.text(rf(p, y, wr, y + 16.0 * s), "Other Networks", Font::SmallBold, true, Align::Left);
                y += 19.0 * s;
                for n in others {
                    let id = A_NET + self.net_rows.len() as u32;
                    self.net_rows.push(n.ssid.clone());
                    y = self.net_row(y, w, n, false, id);
                }
            } else if nets.is_empty() {
                let msg = if self.wifi.scanning || !self.wifi_loaded { "Searching for networks…" } else { "No networks found" };
                self.text(rf(p, y, wr, y + 18.0 * s), msg, Font::Small, true, Align::Left);
                y += 22.0 * s;
            }
            // Join Other Network (hidden networks), in aroot's own sheet.
            y = self.wifi_other_row(y, w, A_WIN_NETS);
        } else {
            self.text(rf(p, y, wr, y + 18.0 * s), "Wi‑Fi is off", Font::Small, true, Align::Left);
            y += 22.0 * s;
        }
        y
    }

    /// `on` = the connected network (gets a Disconnect button; the row itself does nothing,
    /// like macOS). Other rows connect on click (`id`).
    fn net_row(&mut self, y: f32, w: f32, n: &WifiNet, on: bool, id: u32) -> f32 {
        let s = self.s;
        let (p, wr) = (14.0 * s, w * s - 14.0 * s);
        let h = 34.0 * s;
        let bw = 78.0 * s;
        // Right-click on a saved network: Auto-Join / Forget This Network.
        self.wfx.rows.push((rf(6.0 * s, y, w * s - 6.0 * s, y + h), n.profile.clone()));
        if on {
            self.els.push(El::Row { r: rf(wr - bw, y + 5.0 * s, wr + 6.0 * s, y + h - 5.0 * s), id: A_DISCONNECT });
            self.text(rf(wr - bw, y, wr + 6.0 * s, y + h), "Disconnect", Font::Small, true, Align::Center);
        } else {
            self.els.push(El::Row { r: rf(6.0 * s, y, w * s - 6.0 * s, y + h), id });
        }
        let d = 26.0 * s;
        let bars = if n.signal >= 67 { 3 } else if n.signal >= 34 { 2 } else { 1 };
        self.els.push(El::Circle { r: rf(p, y + (h - d) / 2.0, p + d, y + (h + d) / 2.0), ch: G_WIFI, on, flat: false, wifi: Some(bars), id: 0, pending: false });
        let f = if on { Font::BodyBold } else { Font::Body };
        let status = match (&self.connecting, &self.connect_failed) {
            (Some((c, _)), _) if *c == n.ssid => Some("Connecting…"),
            (_, Some(c)) if *c == n.ssid => Some("Couldn’t connect"),
            _ => None,
        };
        let tx = p + d + 10.0 * s;
        let right = if on { wr - bw - 6.0 * s } else { wr - 22.0 * s };
        match status {
            Some(st) => {
                self.text(rf(tx, y + 2.0 * s, right, y + h / 2.0 + 3.0 * s), n.ssid.clone(), f, false, Align::Left);
                self.text(rf(tx, y + h / 2.0 + 1.0 * s, right, y + h - 2.0 * s), st, Font::Tiny, true, Align::Left);
            }
            None => self.text(rf(tx, y, right, y + h), n.ssid.clone(), f, false, Align::Left),
        }
        if status == Some("Connecting…") {
            self.els.push(El::Wifi(wifi::WEl::Spinner { r: rf(wr - 16.0 * s, y, wr, y + h) }));
        } else if n.secure && !on {
            self.glyph(rf(wr - 16.0 * s, y, wr, y + h), G_LOCK, 12.0 * s, true);
        }
        y + h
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

    /// A row with a label and a switch (none in use since Show Percentage moved to Settings).
    #[allow(dead_code)]
    fn row_switch(&mut self, y: f32, w: f32, label: &str, on: bool, id: u32) -> f32 {
        let s = self.s;
        let h = 32.0 * s;
        let (p, wr) = (14.0 * s, w * s - 14.0 * s);
        self.els.push(El::Row { r: rf(6.0 * s, y, w * s - 6.0 * s, y + h), id });
        self.text(rf(p, y, wr - 44.0 * s, y + h), label, Font::Body, false, Align::Left);
        let sh = 20.0 * s;
        let cy = y + h / 2.0;
        self.els.push(El::Switch { r: rf(wr - 34.0 * s, cy - sh / 2.0, wr, cy + sh / 2.0), on, id, pending: false });
        y + h
    }

    /// New dates for the calendar; the panel shows the current month again.
    pub fn set_calendar_events(&mut self, events: Vec<crate::features::CalEvent>) {
        self.cal_events = events;
        self.cal_offset = 0;
    }

    fn build_calendar(&mut self) -> (f32, f32) {
        use crate::features::today::{civil_from_days, days_from_civil, today_number};
        let s = self.s;
        let w = 300.0;
        let (p, wr) = (14.0 * s, w * s - 14.0 * s);
        let today = today_number();
        let (ty, tm, _) = civil_from_days(today);
        let mi = ty * 12 + tm as i64 - 1 + self.cal_offset;
        let (y, m) = (mi.div_euclid(12), (mi.rem_euclid(12) + 1) as u32);

        // ---- header: "December 2026"  [Today]  ‹ ›
        let mut yy = 10.0 * s;
        let hh = 28.0 * s;
        self.text(rf(p, yy, wr - 70.0 * s, yy + hh), format!("{} {y}", MONTH_NAMES[(m - 1) as usize]), Font::Title, false, Align::Left);
        let d = 26.0 * s;
        let cy = yy + (hh - d) / 2.0;
        self.els.push(El::Circle { r: rf(wr - d * 2.0 - 4.0 * s, cy, wr - d - 4.0 * s, cy + d), ch: G_LEFT, on: false, flat: true, wifi: None, id: A_CAL_PREV, pending: false });
        self.els.push(El::Circle { r: rf(wr - d, cy, wr, cy + d), ch: G_RIGHT, on: false, flat: true, wifi: None, id: A_CAL_NEXT, pending: false });
        if self.cal_offset != 0 {
            let tr = rf(wr - d * 2.0 - 56.0 * s, cy + 2.0 * s, wr - d * 2.0 - 8.0 * s, cy + d - 2.0 * s);
            self.els.push(El::Row { r: tr, id: A_CAL_TODAY });
            self.text(tr, "Today", Font::SmallBold, false, Align::Center);
        }
        yy += hh + 6.0 * s;

        // ---- weekday header, Monday first
        let cw = (wr - p) / 7.0;
        for (k, wd) in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"].iter().enumerate() {
            let x = p + cw * k as f32;
            self.text(rf(x, yy, x + cw, yy + 16.0 * s), *wd, Font::Tiny, true, Align::Center);
        }
        yy += 20.0 * s;

        // ---- month grid (as many weeks as the month needs)
        let first = days_from_civil(y, m, 1);
        let lead = (first + 3).rem_euclid(7); // 1970-01-01 was a Thursday; 0 = Monday
        let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
        let len = days_from_civil(ny, nm, 1) - first;
        let weeks = ((lead + len) as f32 / 7.0).ceil() as i64;
        let ch = 30.0 * s;
        let marked: Vec<i64> = self.cal_events.iter().filter(|e| !e.approx).map(|e| e.day).collect();
        for k in 0..weeks * 7 {
            let day = first - lead + k;
            let (_, dm, dd) = civil_from_days(day);
            let (row, colm) = ((k / 7) as f32, (k % 7) as f32);
            let r = rf(p + cw * colm, yy + ch * row, p + cw * (colm + 1.0), yy + ch * (row + 1.0));
            self.els.push(El::Day { r, n: dd, today: day == today, mark: marked.contains(&day), dim: dm != m });
        }
        yy += ch * weeks as f32 + 8.0 * s;

        // ---- upcoming dates (vault)
        self.els.push(El::Sep(p, wr, yy));
        yy += 8.0 * s;
        self.text(rf(p, yy, wr, yy + 16.0 * s), "Upcoming", Font::SmallBold, true, Align::Left);
        yy += 20.0 * s;
        let events: Vec<crate::features::CalEvent> = self.cal_events.iter().take(5).cloned().collect();
        if events.is_empty() {
            self.text(rf(p, yy, wr, yy + 18.0 * s), "No upcoming dates", Font::Small, true, Align::Left);
            yy += 24.0 * s;
        }
        for (i, e) in events.iter().enumerate() {
            let rh = 34.0 * s;
            self.els.push(El::Row { r: rf(6.0 * s, yy, w * s - 6.0 * s, yy + rh), id: A_CAL_EVENT + i as u32 });
            let soon = !e.approx && e.days <= 2;
            // 72 DIP date column: fits "next month" / "in 11 days" at the 12/11 DIP caption sizes.
            self.text(rf(p, yy + 2.0 * s, p + 72.0 * s, yy + 17.0 * s), e.label.clone(), Font::SmallBold, !soon, Align::Left);
            let when = if e.approx {
                // Month-only date: `day` is the 1st of that month.
                match e.days {
                    d if d <= 0 => "this month".to_string(),
                    d if d < 32 => "next month".to_string(),
                    d => format!("in {} months", (d + 15) / 30),
                }
            } else {
                match e.days {
                    0 => "today".into(),
                    1 => "tomorrow".into(),
                    n => format!("in {n} days"),
                }
            };
            self.text(rf(p, yy + 17.0 * s, p + 72.0 * s, yy + 31.0 * s), when, Font::Tiny, true, Align::Left);
            self.text(rf(p + 78.0 * s, yy, wr, yy + rh), e.what.clone(), Font::Body, false, Align::Left);
            yy += rh;
        }
        yy += 4.0 * s;
        self.els.push(El::Sep(p, wr, yy));
        yy += 6.0 * s;
        yy = self.row(yy, w, G_BELL, "Notifications…", A_CAL_NOTIF);
        yy = self.row(yy, w, G_CLOCK, "Date & Time Settings…", A_CAL_SETTINGS);
        (w, yy + 8.0 * s)
    }

    // ------------------------------------------------------------ Control Center

    fn build_control(&mut self) -> (f32, f32) {
        match self.view {
            CcView::Main => self.cc_main(),
            CcView::Wifi => self.cc_wifi(),
            CcView::Bluetooth => self.cc_bluetooth(),
            CcView::Hotspot => self.cc_hotspot(),
            CcView::Focus => self.cc_focus(),
            CcView::Display => self.cc_display(),
            CcView::Sound => self.cc_sound(),
            CcView::Mirror => self.cc_mirror(),
        }
    }

    fn wifi_sub(&self) -> String {
        if !self.wifi_loaded {
            String::new()
        } else if !self.wifi.present {
            "Unavailable".into()
        } else if !self.wifi.radio_on {
            "Off".into()
        } else if let Some((c, _)) = &self.connecting {
            format!("Connecting to {c}…")
        } else {
            self.wifi.connected().map(|n| n.ssid.clone()).unwrap_or_else(|| "Not Connected".into())
        }
    }

    fn bt_sub(&self) -> String {
        match (self.bt, self.bt_loaded) {
            (Some(true), _) => match self.bt_devs.iter().filter(|d| d.connected).count() {
                0 => "On".into(),
                1 => self.bt_devs.iter().find(|d| d.connected).map(|d| d.name.clone()).unwrap_or_default(),
                n => format!("{n} Devices"),
            },
            (Some(false), _) => "Off".into(),
            (None, false) => String::new(),
            (None, true) => "Unavailable".into(),
        }
    }

    fn hot_sub(&self) -> String {
        match &self.hotspot {
            None => String::new(),
            Some(h) if !h.supported => "Unavailable".into(),
            Some(h) if h.on && h.clients > 0 => format!("{} Connected", h.clients),
            Some(h) if h.on => "On".into(),
            Some(_) => "Off".into(),
        }
    }

    /// One module item: a round toggle (`toggle`), title and subtitle. The rest of the row
    /// opens the module's detail view (`more`).
    #[allow(clippy::too_many_arguments)]
    fn cc_item(&mut self, r: D2D_RECT_F, ch: char, title: &str, sub: String, on: bool, pending: bool, toggle: u32, more: u32) {
        let s = self.s;
        let d = 30.0 * s;
        let cy = (r.top + r.bottom) / 2.0;
        self.els.push(El::Row { r, id: more });
        let cx = r.left + 4.0 * s;
        self.els.push(El::Circle { r: rf(cx, cy - d / 2.0, cx + d, cy + d / 2.0), ch, on, flat: false, wifi: None, id: toggle, pending });
        let tx = cx + d + 8.0 * s;
        if sub.is_empty() {
            self.text(rf(tx, cy - 9.0 * s, r.right - 4.0 * s, cy + 9.0 * s), title, Font::SmallBold, false, Align::Left);
        } else {
            self.text(rf(tx, cy - 15.0 * s, r.right - 4.0 * s, cy + 1.0 * s), title, Font::SmallBold, false, Align::Left);
            self.text(rf(tx, cy - 1.0 * s, r.right - 4.0 * s, cy + 14.0 * s), sub, Font::Tiny, true, Align::Left);
        }
    }

    /// The module grid (macOS Control Center): connectivity + Focus + two small tiles, then
    /// Display, Sound and Now Playing at full width.
    fn cc_main(&mut self) -> (f32, f32) {
        let s = self.s;
        let w = CC_W;
        let p = 12.0 * s;
        let gap = 10.0 * s;
        let cw = (w * s - p * 2.0 - gap) / 2.0;
        let u = (cw - gap) / 2.0;
        let mut y = p;

        // ---- connectivity (left, 2 units tall): Wi‑Fi, Bluetooth, Mobile Hotspot
        let hc = 2.0 * u + gap;
        self.els.push(El::Card(rf(p, y, p + cw, y + hc)));
        let (wifi_sub, bt_sub, hot_sub) = (self.wifi_sub(), self.bt_sub(), self.hot_sub());
        let hot_on = self.hotspot.as_ref().map(|h| h.on).unwrap_or(false);
        let items: [(char, &str, String, bool, bool, u32, u32); 3] = [
            (G_WIFI, "Wi‑Fi", wifi_sub, self.wifi.present && self.wifi.radio_on, self.wifi_pending.is_some(), A_WIFI, A_WIFI_MORE),
            (G_BT, "Bluetooth", bt_sub, self.bt == Some(true), self.bt_pending.is_some(), A_BT, A_BT_MORE),
            (G_HOTSPOT, "Mobile Hotspot", hot_sub, hot_on, self.hotspot_pending.is_some(), A_HOT, A_HOT_MORE),
        ];
        let rh = (hc - 12.0 * s) / 3.0;
        for (i, (ch, title, sub, on, pending, toggle, more)) in items.into_iter().enumerate() {
            let ry = y + 6.0 * s + i as f32 * rh;
            self.cc_item(rf(p + 4.0 * s, ry, p + cw - 4.0 * s, ry + rh), ch, title, sub, on, pending, toggle, more);
        }

        // ---- right: Focus (wide), Dark Mode + Screen Mirroring (small)
        let x0 = p + cw + gap;
        self.els.push(El::Card(rf(x0, y, x0 + cw, y + u)));
        let focus_sub = match (self.focus, self.focus_loaded) {
            (Some(true), _) => "On",
            (Some(false), _) => "Off",
            (None, true) => "Notifications…",
            (None, false) => "",
        };
        let fr = rf(x0 + 4.0 * s, y + 4.0 * s, x0 + cw - 4.0 * s, y + u - 4.0 * s);
        self.cc_item(fr, G_MOON, "Focus", focus_sub.into(), self.focus == Some(true), self.focus_pending.is_some(), A_FOCUS, A_FOCUS_MORE);
        let ys = y + u + gap;
        let (mirror_on, mirror_sub) = self.mirror_sub();
        let dark_sub = if self.dark { "On" } else { "Off" };
        let tiles: [(char, [&str; 2], bool, u32, String); 2] = [(G_DARK, ["Dark", "Mode"], self.dark, A_DARK, dark_sub.into()), (G_MIRROR, ["Screen", "Mirroring"], mirror_on, A_MIRROR, mirror_sub)];
        for (k, (ch, label, on, id, sub)) in tiles.into_iter().enumerate() {
            let bx = x0 + k as f32 * (u + gap);
            self.els.push(El::Card(rf(bx, ys, bx + u, ys + u)));
            self.els.push(El::Row { r: rf(bx + 3.0 * s, ys + 3.0 * s, bx + u - 3.0 * s, ys + u - 3.0 * s), id });
            // Icon, a two-line caption and a status line (the boxes overlap so descenders are
            // never clipped). Screen Mirroring's status is the display mode.
            let d = 22.0 * s;
            let cx = bx + (u - d) / 2.0;
            self.circle(rf(cx, ys + 5.0 * s, cx + d, ys + 5.0 * s + d), ch, on, false);
            for (k, (t, dim)) in [(label[0], false), (label[1], false), (sub.as_str(), true)].into_iter().enumerate() {
                let ty = ys + 27.0 * s + k as f32 * 12.0 * s;
                self.text(rf(bx, ty, bx + u, ty + 15.0 * s), t, Font::Tiny, dim, Align::Center);
            }
        }
        y += hc + gap;

        // ---- Display, Sound
        let bright = match self.bright {
            Bright::Value(v) => Some(v),
            _ => None,
        };
        let bnote = (self.bright == Bright::Unsupported).then_some("Not Supported");
        y = self.cc_slider_card(y, "Display", A_DISPLAY_MORE, A_BRIGHT, bright, G_SUN, false, bnote, None);
        let muted = self.vol.map(|v| v.1).unwrap_or(false);
        let vnote = self.vol.is_none().then_some("No Output Device");
        let out = self.outputs.iter().find(|o| o.default).map(|o| out_glyph(o.kind)).unwrap_or(G_SPEAKERS);
        y = self.cc_slider_card(y, "Sound", A_SOUND_MORE, A_VOL, self.vol.map(|v| v.0), if muted { G_MUTE } else { G_VOL }, muted, vnote, Some(out));

        // ---- Now Playing
        y = self.cc_media(y);
        (w, y - gap + p)
    }

    /// Display / Sound module: title (opens the detail, with a chevron) and a slider; Sound gets
    /// an output button at the slider's end (macOS: the AirPlay audio button).
    #[allow(clippy::too_many_arguments)]
    fn cc_slider_card(&mut self, y: f32, title: &str, more: u32, id: u32, v: Option<f32>, ch: char, dim: bool, note: Option<&str>, output: Option<char>) -> f32 {
        let s = self.s;
        let p = 12.0 * s;
        let full = CC_W * s - p;
        let hs = 62.0 * s;
        self.els.push(El::Card(rf(p, y, full, y + hs)));
        self.els.push(El::Row { r: rf(p + 4.0 * s, y + 4.0 * s, full - 4.0 * s, y + 26.0 * s), id: more });
        self.text(rf(p + 12.0 * s, y + 5.0 * s, full - 30.0 * s, y + 25.0 * s), title, Font::SmallBold, false, Align::Left);
        if let Some(n) = note {
            self.text(rf(p + 12.0 * s, y + 5.0 * s, full - 28.0 * s, y + 25.0 * s), n, Font::Tiny, true, Align::Right);
        }
        self.glyph(rf(full - 26.0 * s, y + 5.0 * s, full - 10.0 * s, y + 25.0 * s), G_RIGHT, 10.0 * s, true);
        let sr = if output.is_some() { full - 42.0 * s } else { full - 10.0 * s };
        self.els.push(El::Slider { r: rf(p + 10.0 * s, y + 31.0 * s, sr, y + 53.0 * s), v, ch, id, dim });
        if let Some(g) = output {
            let d = 26.0 * s;
            let cx = full - 8.0 * s - d;
            self.els.push(El::Circle { r: rf(cx, y + 42.0 * s - d / 2.0, cx + d, y + 42.0 * s + d / 2.0), ch: g, on: false, flat: true, wifi: None, id: A_OUTPUT, pending: false });
        }
        y + hs + 10.0 * s
    }

    fn cc_media(&mut self, y: f32) -> f32 {
        let s = self.s;
        let p = 12.0 * s;
        let full = CC_W * s - p;
        let hm = 64.0 * s;
        let d = 30.0 * s;
        self.els.push(El::Card(rf(p, y, full, y + hm)));
        self.els.push(El::Art(rf(p + 10.0 * s, y + 10.0 * s, p + 54.0 * s, y + 54.0 * s)));
        let tx = p + 64.0 * s;
        let tr = full - 10.0 * s - 3.0 * (d + 2.0 * s) - 6.0 * s;
        match self.media.clone() {
            Some(m) => {
                let title = if m.title.is_empty() { m.app.clone() } else { m.title.clone() };
                let sub = match (m.artist.is_empty(), m.app.is_empty()) {
                    (false, false) => format!("{} · {}", m.artist, m.app),
                    (false, true) => m.artist.clone(),
                    (true, _) => m.app.clone(),
                };
                self.text(rf(tx, y + 13.0 * s, tr, y + 31.0 * s), title, Font::BodyBold, false, Align::Left);
                self.text(rf(tx, y + 31.0 * s, tr, y + 48.0 * s), sub, Font::Small, true, Align::Left);
            }
            None if self.media_loaded => self.text(rf(tx, y, tr, y + hm), "Not Playing", Font::BodyBold, true, Align::Left),
            None => {}
        }
        let playing = self.media.as_ref().map(|m| m.playing).unwrap_or(false);
        let play = if playing { G_PAUSE } else { G_PLAY };
        // Nothing playing: the transport buttons are dimmed and do nothing (HIG: disabled
        // controls look disabled instead of silently failing).
        let live = self.media.is_some();
        for (k, (ch, id)) in [(G_PREV, A_PREV), (play, A_PLAY), (G_NEXT, A_NEXT)].into_iter().enumerate() {
            let cx = full - 8.0 * s - (3 - k) as f32 * (d + 2.0 * s);
            let cy = y + (hm - d) / 2.0;
            self.els.push(El::Circle { r: rf(cx, cy, cx + d, cy + d), ch, on: false, flat: true, wifi: None, id: if live { id } else { 0 }, pending: !live });
        }
        y + hm + 10.0 * s
    }

    /// Detail header: back button, title and (optionally) the module's switch.
    fn cc_header(&mut self, title: &str, switch: Option<(bool, bool, u32)>) -> f32 {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let y = 10.0 * s;
        let hh = 30.0 * s;
        let cy = y + hh / 2.0;
        let d = 26.0 * s;
        let bx = p - 6.0 * s;
        self.els.push(El::Circle { r: rf(bx, cy - d / 2.0, bx + d, cy + d / 2.0), ch: G_LEFT, on: false, flat: true, wifi: None, id: A_BACK, pending: false });
        self.text(rf(bx + d + 2.0 * s, y, wr - 46.0 * s, y + hh), title, Font::Title, false, Align::Left);
        if let Some((on, pending, id)) = switch {
            let sh = 22.0 * s;
            self.els.push(El::Switch { r: rf(wr - 38.0 * s, cy - sh / 2.0, wr, cy + sh / 2.0), on, id, pending });
        }
        let y = y + hh + 8.0 * s;
        self.els.push(El::Sep(p, wr, y));
        y + 6.0 * s
    }

    /// Bottom of a detail view: separator + the "… Settings…" row.
    fn cc_footer(&mut self, y: f32, ch: char, label: &str, id: u32) -> (f32, f32) {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let y = y + 4.0 * s;
        self.els.push(El::Sep(p, wr, y));
        let y = self.row(y + 6.0 * s, CC_W, ch, label, id);
        (CC_W, y + 8.0 * s)
    }

    fn cc_label(&mut self, y: f32, t: &str) -> f32 {
        let s = self.s;
        self.text(rf(14.0 * s, y, CC_W * s - 14.0 * s, y + 16.0 * s), t, Font::SmallBold, true, Align::Left);
        y + 19.0 * s
    }

    fn cc_note(&mut self, y: f32, t: &str) -> f32 {
        let s = self.s;
        self.text(rf(14.0 * s, y, CC_W * s - 14.0 * s, y + 18.0 * s), t, Font::Small, true, Align::Left);
        y + 24.0 * s
    }

    /// A list row: round icon (`on` = accent), title, optional subtitle and trailing glyph.
    #[allow(clippy::too_many_arguments)]
    fn cc_row(&mut self, y: f32, id: u32, ch: char, on: bool, pending: bool, title: &str, sub: Option<&str>, trail: Option<char>) -> f32 {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let h = 36.0 * s;
        let d = 26.0 * s;
        self.els.push(El::Row { r: rf(6.0 * s, y, CC_W * s - 6.0 * s, y + h), id });
        self.els.push(El::Circle { r: rf(p, y + (h - d) / 2.0, p + d, y + (h + d) / 2.0), ch, on, flat: false, wifi: None, id: 0, pending });
        let tx = p + d + 10.0 * s;
        let right = if trail.is_some() { wr - 22.0 * s } else { wr };
        match sub {
            Some(st) => {
                self.text(rf(tx, y + 2.0 * s, right, y + h / 2.0 + 3.0 * s), title, Font::Body, false, Align::Left);
                self.text(rf(tx, y + h / 2.0 + 1.0 * s, right, y + h - 2.0 * s), st, Font::Tiny, true, Align::Left);
            }
            None => self.text(rf(tx, y, right, y + h), title, Font::Body, false, Align::Left),
        }
        if let Some(t) = trail {
            self.glyph(rf(wr - 16.0 * s, y, wr, y + h), t, 12.0 * s, t != G_CHECK);
        }
        y + h
    }

    fn cc_wifi(&mut self) -> (f32, f32) {
        let sw = self.wifi.present.then_some((self.wifi.radio_on, self.wifi_pending.is_some(), A_WIFI));
        let y = self.cc_header("Wi‑Fi", sw);
        if self.wfx.sheet.is_some() {
            return (CC_W, self.sheet_layout(y, CC_W));
        }
        let y = self.wifi_list(y, CC_W);
        self.cc_footer(y, G_GEAR, "Wi‑Fi Settings…", A_WIFI_SETTINGS)
    }

    /// macOS Bluetooth module: the switch, paired devices (click connects audio; right-click or a
    /// click on a connected device shows its actions), and "Nearby Devices" to pair, with the
    /// pairing sheets inline. Only the footer leads to Windows Settings.
    fn cc_bluetooth(&mut self) -> (f32, f32) {
        let s = self.s;
        // Discovery follows what the view shows (radio on, no pairing running).
        self.bt_scan_sync();
        self.bt_near_rows.clear();
        let sw = self.bt.map(|on| (on, self.bt_pending.is_some(), A_BT));
        let mut y = self.cc_header("Bluetooth", sw);
        match (self.bt, self.bt_loaded) {
            (Some(true), _) => {
                match self.bt_list_ok {
                    // Listing takes a moment: the list animates in when it arrives.
                    None => {}
                    Some(false) => y = self.cc_note(y, "Couldn’t list your Bluetooth devices"),
                    // No paired devices: "Nearby Devices" below says what to do.
                    Some(true) if self.bt_devs.is_empty() => {}
                    Some(true) => {
                        y = self.cc_label(y, "Devices");
                        let devs: Vec<BtDev> = self.bt_devs.iter().take(BT_ROWS).cloned().collect();
                        for d in devs {
                            y = self.bt_dev_row(y, &d);
                        }
                        y += 6.0 * s;
                    }
                }
                y = self.bt_nearby(y);
            }
            (Some(false), _) => y = self.cc_note(y, "Turn on Bluetooth to use your devices"),
            (None, true) => y = self.cc_note(y, "No Bluetooth adapter"),
            (None, false) => {}
        }
        self.cc_footer(y, G_GEAR, "Bluetooth Settings…", A_BT_SETTINGS)
    }

    /// One paired device, plus its inline actions or forget confirm when open.
    fn bt_dev_row(&mut self, y: f32, d: &BtDev) -> f32 {
        let s = self.s;
        let id = A_BTDEV + self.bt_rows.len() as u32;
        self.bt_rows.push(d.id.clone());
        let op = self.bt_ops.iter().find(|o| o.0 == d.id).map(|o| o.1);
        let sheet = self.bt_sheet.as_ref().filter(|(i, _)| *i == d.id).map(|x| x.1);
        let forgetting = sheet == Some(BtSheet::Forgetting);
        let sub = match (op, sheet) {
            (Some(true), _) => "Connecting…",
            (Some(false), _) => "Disconnecting…",
            (_, Some(BtSheet::Forgetting)) => "Forgetting…",
            (_, Some(BtSheet::ForgetFailed)) => "Couldn’t forget this device",
            _ if self.bt_failed.as_deref() == Some(d.id.as_str()) => "Couldn’t connect",
            // Mice, keyboards, phones: Windows connects them when they are turned on.
            _ if self.bt_hint.as_deref() == Some(d.id.as_str()) => "Turn it on to connect",
            _ if d.connected => "Connected",
            _ => "Not Connected",
        };
        let mut y = self.cc_row(y, id, bt_glyph(d.kind), op.unwrap_or(d.connected), op.is_some() || forgetting, &d.name, Some(sub), None);
        match sheet {
            Some(BtSheet::Actions) => {
                // Inline actions, lined up with the row's text (macOS: the device's context menu).
                let mut b: Vec<(String, Btn, u32)> = Vec::new();
                if d.audio {
                    b.push((if d.connected { "Disconnect" } else { "Connect" }.into(), Btn::Plain, A_BTS_CONNECT));
                }
                b.push(("Forget This Device…".into(), Btn::Plain, A_BTS_FORGET));
                self.buttons(y + 2.0 * s, 50.0 * s, &b, false);
                y += 36.0 * s;
            }
            Some(BtSheet::Forget) => {
                let name = d.name.clone();
                y = self.bt_card(
                    y + 2.0 * s,
                    None,
                    &format!("Forget “{name}”?"),
                    None,
                    None,
                    Some("You’ll need to pair it again to use it with this PC."),
                    None,
                    &[("Cancel".into(), Btn::Plain, A_BTS_SHEET_CANCEL), ("Forget Device".into(), Btn::Destructive, A_BTS_FORGET_OK)],
                );
            }
            _ => {}
        }
        y
    }

    /// "Nearby Devices": the spinner while searching, the pairing sheet, then the devices.
    fn bt_nearby(&mut self, mut y: f32) -> f32 {
        let s = self.s;
        let wr = CC_W * s - 14.0 * s;
        self.text(rf(14.0 * s, y, wr - 24.0 * s, y + 16.0 * s), "Nearby Devices", Font::SmallBold, true, Align::Left);
        if let (true, Some(t0)) = (self.bt_spinning(), self.bt_scan) {
            let d = 15.0 * s;
            self.els.push(El::Spinner { r: rf(wr - d - 1.0 * s, y + 0.5 * s, wr - 1.0 * s, y + 0.5 * s + d), t0 });
        }
        y += 19.0 * s;
        let pair = self.bt_pair.clone();
        if let Some(p) = pair.as_ref().filter(|p| p.step != PairStep::Working) {
            y = self.bt_pair_card(y, p);
        }
        // The device being paired stays listed (with "Pairing…") even if discovery lost it.
        let mut rows: Vec<Nearby> = self.bt_near.iter().filter(|n| pair.as_ref().map(|p| p.step == PairStep::Working || p.id != n.id).unwrap_or(true)).take(BT_NEAR_ROWS).cloned().collect();
        if let Some(p) = pair.as_ref().filter(|p| p.step == PairStep::Working && !rows.iter().any(|n| n.id == p.id)) {
            rows.insert(0, Nearby { id: p.id.clone(), name: p.name.clone(), kind: p.kind });
        }
        if rows.is_empty() && pair.is_none() {
            if self.bt_scan_failed {
                y = self.cc_note(y, "Couldn’t search for devices");
            } else if !self.bt_spinning() {
                // HIG empty state: what's missing and how to fill it (the search goes on).
                y = self.cc_note(y, "Put a device in pairing mode to see it here");
            }
        }
        for n in rows {
            let id = A_BTNEAR + self.bt_near_rows.len() as u32;
            self.bt_near_rows.push(n.id.clone());
            let working = pair.as_ref().is_some_and(|p| p.id == n.id && p.step == PairStep::Working);
            y = self.cc_row(y, id, bt_glyph(n.kind), false, working, &n.name, working.then_some("Pairing…"), None);
        }
        y + 4.0 * s
    }

    /// The pairing sheet: compare a code, show a code to type, enter a PIN, or the failure.
    fn bt_pair_card(&mut self, y: f32, p: &BtPair) -> f32 {
        let name = p.name.as_str();
        // In sentences the name wraps as one word.
        let nb = name.replace(' ', "\u{a0}");
        let g = Some(bt_glyph(p.kind));
        let cancel = ("Cancel".to_string(), Btn::Plain, A_BTS_PAIR_CANCEL);
        match &p.step {
            PairStep::Confirm(code) => self.bt_card(
                y,
                g,
                name,
                Some("Pairing Request"),
                Some(&group_code(code)),
                Some(&format!("Does the code “{code}” match the one on {nb}?")),
                None,
                &[cancel, ("Pair".into(), Btn::Prominent, A_BTS_PAIR)],
            ),
            PairStep::Display(code) => self.bt_card(y, g, name, Some("Pairing Request"), Some(&group_code(code)), Some(&format!("Type {code} on {nb}, then press Return.")), None, &[cancel]),
            PairStep::Pin(pin) => {
                let ok = if pin.is_empty() { Btn::Disabled } else { Btn::Prominent };
                self.bt_card(y, g, name, Some("Pairing Request"), None, Some(&format!("Enter the PIN for {nb}.")), Some(pin), &[cancel, ("Pair".into(), ok, if pin.is_empty() { 0 } else { A_BTS_PAIR })])
            }
            PairStep::Failed(f) => {
                let why = match f {
                    Fail::Timeout => "The code wasn’t confirmed in time.",
                    Fail::Auth => "The code or PIN didn’t match.",
                    Fail::Denied => "Windows didn’t allow pairing with it.",
                    Fail::Unsupported => "It pairs in a way only Windows Settings supports.",
                    Fail::NotReady | Fail::Other => "Make sure it’s on, nearby and ready to pair.",
                };
                let next = if *f == Fail::Unsupported { ("Bluetooth Settings…".to_string(), Btn::Prominent, A_BTS_SETTINGS) } else { ("Try Again".to_string(), Btn::Prominent, A_BTS_RETRY) };
                self.bt_card(y, g, &format!("Couldn’t pair with {nb}"), None, None, Some(why), None, &[cancel, next])
            }
            PairStep::Working => y,
        }
    }

    /// An inline sheet card: optional device glyph, title (+ subtitle), a large code, a message
    /// (wrapped), a PIN field and trailing buttons (the default one last, HIG).
    #[allow(clippy::too_many_arguments)]
    fn bt_card(&mut self, y: f32, glyph: Option<char>, title: &str, sub: Option<&str>, code: Option<&str>, msg: Option<&str>, field: Option<&str>, buttons: &[(String, Btn, u32)]) -> f32 {
        let s = self.s;
        let (l, r) = (10.0 * s, CC_W * s - 10.0 * s);
        let (il, ir) = (l + 12.0 * s, r - 12.0 * s);
        let top = y + 2.0 * s;
        // The card goes under its content: reserve its slot, size it at the end.
        let slot = self.els.len();
        self.els.push(El::Card(rf(l, top, r, top)));
        let mut cy = top + 12.0 * s;
        match glyph {
            Some(ch) => {
                let d = 28.0 * s;
                self.els.push(El::Circle { r: rf(il, cy, il + d, cy + d), ch, on: false, flat: false, wifi: None, id: 0, pending: false });
                let tx = il + d + 10.0 * s;
                match sub {
                    Some(st) => {
                        self.text(rf(tx, cy - 1.0 * s, ir, cy + 16.0 * s), title, Font::BodyBold, false, Align::Left);
                        self.text(rf(tx, cy + 14.0 * s, ir, cy + 29.0 * s), st, Font::Tiny, true, Align::Left);
                    }
                    None => {
                        // Up to two lines, centred on the icon.
                        let lines: Vec<String> = wrap_words(title, (((ir - tx) / s) / 7.0) as usize).into_iter().take(2).collect();
                        let th = 18.0 * s * lines.len() as f32;
                        let mut ty = cy + (d - th) / 2.0;
                        for line in lines {
                            self.text(rf(tx, ty, ir, ty + 18.0 * s), line, Font::BodyBold, false, Align::Left);
                            ty += 18.0 * s;
                        }
                        cy = cy.max(ty - d);
                    }
                }
                cy += d + 10.0 * s;
            }
            None => {
                for line in wrap_words(title, (((ir - il) / s) / 7.0) as usize).into_iter().take(2) {
                    self.text(rf(il, cy, ir, cy + 18.0 * s), line, Font::BodyBold, false, Align::Left);
                    cy += 18.0 * s;
                }
                cy += 4.0 * s;
            }
        }
        if let Some(c) = code {
            self.els.push(El::Card(rf(il, cy, ir, cy + 40.0 * s)));
            self.text(rf(il, cy, ir, cy + 40.0 * s), c, Font::Title, false, Align::Center);
            cy += 48.0 * s;
        }
        if let Some(m) = msg {
            // Callout (12 DIP) averages under 6 DIP per character in Segoe UI Variable.
            let per_line = (((ir - il) / s) / 5.8).max(10.0) as usize;
            for line in wrap_words(m, per_line) {
                self.text(rf(il, cy, ir, cy + 16.0 * s), line, Font::Small, true, Align::Left);
                cy += 16.0 * s;
            }
            cy += 8.0 * s;
        }
        if let Some(f) = field {
            let (t, empty) = if f.is_empty() { ("PIN".to_string(), true) } else { (f.to_string(), false) };
            self.els.push(El::Button { r: rf(il, cy, ir, cy + 28.0 * s), t, style: Btn::Field { empty }, id: 0 });
            cy += 38.0 * s;
        }
        if !buttons.is_empty() {
            self.buttons(cy, ir, buttons, true);
            cy += 26.0 * s;
        }
        let bottom = cy + 12.0 * s;
        self.els[slot] = El::Card(rf(l, top, r, bottom));
        bottom + 8.0 * s
    }

    /// A row of push buttons at `y`: from `x` to the right, or ending at `x` (`trailing`).
    fn buttons(&mut self, y: f32, x: f32, list: &[(String, Btn, u32)], trailing: bool) {
        let s = self.s;
        let (h, gap) = (26.0 * s, 8.0 * s);
        // Body text averages ~6.6 DIP per character; at least 76 DIP wide (HIG: comfortable hits).
        let widths: Vec<f32> = list.iter().map(|(t, _, _)| (t.chars().count() as f32 * 6.6 + 28.0).max(76.0) * s).collect();
        let total: f32 = widths.iter().sum::<f32>() + gap * (list.len().saturating_sub(1)) as f32;
        let mut bx = if trailing { x - total } else { x };
        for ((t, style, id), w) in list.iter().zip(widths) {
            self.els.push(El::Button { r: rf(bx, y, bx + w, y + h), t: t.clone(), style: *style, id: *id });
            bx += w + gap;
        }
    }

    // ------------------------------------------------------------ Bluetooth: state

    /// Discovery runs exactly while it is wanted: the Bluetooth view is open, the radio is on
    /// and no pairing runs (inquiry slows pairing down).
    fn bt_scan_sync(&mut self) {
        if self.offscreen {
            return;
        }
        let pairing = self.bt_pair.as_ref().is_some_and(|p| !matches!(p.step, PairStep::Failed(_)));
        let want = self.open && self.kind == Some(PanelKind::Control) && self.view == CcView::Bluetooth && self.bt == Some(true) && !pairing;
        if want && self.bt_scan.is_none() {
            btpair::scan(true);
            self.bt_scan = Some(Instant::now());
            self.bt_scan_failed = false;
            self.bt_spin = u128::MAX;
            // The spinner needs frames (bounded, see `bt_spin_frame`).
            self.anim_kick = true;
        } else if !want && self.bt_scan.is_some() {
            btpair::scan(false);
            self.bt_scan = None;
            // Radio off / view left: the list is stale (while pairing it stays as it was).
            if !pairing {
                self.bt_near.clear();
            }
        }
    }

    fn bt_spinning(&self) -> bool {
        !self.bt_scan_failed && self.bt_scan.is_some_and(|t| t.elapsed().as_secs_f32() < BT_SPIN_SECS)
    }

    /// One animation frame for the spinner: redraws on each of its 12 steps per second, and
    /// rebuilds the view once its time is up. true = wants more frames.
    fn bt_spin_frame(&mut self, g: &Gfx, pal: &Palette, drawn: bool) -> bool {
        if self.view != CcView::Bluetooth || !self.els.iter().any(|e| matches!(e, El::Spinner { .. })) {
            return false;
        }
        if self.bt_spinning() {
            let step = self.bt_scan.map(|t| t.elapsed().as_millis() / BT_SPIN_STEP_MS).unwrap_or(0);
            if step != self.bt_spin {
                self.bt_spin = step;
                if !drawn {
                    self.render(g, pal);
                }
            }
            true
        } else {
            // The spinner goes; an empty list gets its note (the search goes on silently).
            self.relayout(g, pal);
            self.hanim.is_some()
        }
    }

    /// Stop discovery and any pairing, drop the sheets (view left / panel closed).
    fn bt_reset(&mut self) {
        if !self.offscreen {
            if self.bt_scan.is_some() {
                btpair::scan(false);
            }
            if let Some(p) = &self.bt_pair {
                if !matches!(p.step, PairStep::Failed(_)) {
                    btpair::cancel(Some(p.seq));
                }
            }
        }
        self.bt_scan = None;
        self.bt_scan_failed = false;
        self.bt_pair = None;
        self.bt_sheet = None;
        self.bt_hint = None;
        self.bt_near.clear();
    }

    /// Esc: close the open Bluetooth sheet (cancelling a pairing). false = nothing open.
    fn bt_dismiss(&mut self) -> bool {
        if let Some(p) = self.bt_pair.take() {
            if !matches!(p.step, PairStep::Failed(_)) {
                btpair::cancel(Some(p.seq));
            }
            return true;
        }
        if self.bt_sheet.as_ref().is_some_and(|(_, s)| *s != BtSheet::Forgetting) {
            self.bt_sheet = None;
            return true;
        }
        false
    }

    /// A `btpair` result. true = the view must be rebuilt.
    fn bt_event(&mut self, ev: btpair::Event) -> bool {
        match ev {
            btpair::Event::Nearby(list) => {
                if self.bt_scan.is_none() {
                    return false;
                }
                match list {
                    Some(l) => {
                        self.bt_near = l;
                        self.bt_scan_failed = false;
                    }
                    None => self.bt_scan_failed = true,
                }
                self.view == CcView::Bluetooth
            }
            btpair::Event::Prompt { seq, prompt } => {
                let Some(p) = self.bt_pair.as_mut().filter(|p| p.seq == seq) else { return false };
                p.step = match prompt {
                    Prompt::Confirm(c) => PairStep::Confirm(c),
                    Prompt::Display(c) => PairStep::Display(c),
                    Prompt::Pin => PairStep::Pin(String::new()),
                };
                // Return answers the sheet (its default button), not a stale focus ring.
                self.kbd_focus = None;
                true
            }
            btpair::Event::Paired { seq, result } => {
                let Some(p) = self.bt_pair.as_mut().filter(|p| p.seq == seq) else { return false };
                match result {
                    PairResult::Paired => {
                        // The paired-device watcher lists it under "Devices" now.
                        let id = p.id.clone();
                        self.bt_near.retain(|n| n.id != id);
                        self.bt_pair = None;
                    }
                    // Our own cancel was dropped already: this one came from the device.
                    PairResult::Canceled => p.step = PairStep::Failed(Fail::Other),
                    PairResult::Failed(f) => p.step = PairStep::Failed(f),
                }
                true
            }
            btpair::Event::Forgot { id, ok } => {
                match &mut self.bt_sheet {
                    Some((i, s)) if *i == id => {
                        if ok {
                            self.bt_sheet = None;
                        } else {
                            *s = BtSheet::ForgetFailed;
                        }
                    }
                    _ => return false,
                }
                true
            }
        }
    }

    /// The device id behind a pressed Bluetooth row (paired or nearby).
    fn bt_row_at(&self, id: u32) -> Option<String> {
        if (A_BTDEV..A_BTNEAR).contains(&id) {
            self.bt_rows.get((id - A_BTDEV) as usize).cloned()
        } else if (A_BTNEAR..A_BTS_PAIR_CANCEL).contains(&id) {
            self.bt_near_rows.get((id - A_BTNEAR) as usize).cloned()
        } else {
            None
        }
    }

    fn bt_start_pair(&mut self, id: String, name: String, kind: BtKind) {
        let seq = btpair::pair(id.clone());
        self.bt_pair = Some(BtPair { seq, id, name, kind, step: PairStep::Working });
    }

    /// Connect / disconnect Bluetooth audio (the KS request, see `devices`).
    fn bt_toggle_audio(&mut self, d: &BtDev) {
        if self.bt_ops.iter().any(|o| o.0 == d.id) {
            return;
        }
        self.bt_failed = None;
        self.bt_ops.push((d.id.clone(), !d.connected, Instant::now()));
        devices::bt_connect(d.id.clone(), !d.connected);
        self.want_refresh = Some(BT_OP_TIMEOUT_MS);
    }

    /// Clicks in the Bluetooth view: device rows and the sheets' buttons.
    fn bt_click(&mut self, g: &Gfx, pal: &Palette, n: u32) -> Option<Ext> {
        match n {
            n if n < A_BTNEAR => {
                let dev_id = self.pressed_bt.take()?;
                let d = self.bt_devs.iter().find(|d| d.id == dev_id)?.clone();
                // A click on another row closes the open sheet and hint.
                if self.bt_sheet.as_ref().is_some_and(|(i, s)| *i != d.id && *s != BtSheet::Forgetting) {
                    self.bt_sheet = None;
                }
                if self.bt_sheet.as_ref().is_some_and(|(i, s)| *i == d.id && *s == BtSheet::Forgetting) {
                    return None;
                }
                self.bt_hint = None;
                if d.audio {
                    self.bt_sheet = None;
                    self.bt_toggle_audio(&d);
                } else if d.connected {
                    // No public connect / disconnect for mice, keyboards or phones: show what
                    // can be done (Forget) instead of leaving for Settings.
                    let open = self.bt_sheet.as_ref().is_some_and(|(i, _)| *i == d.id);
                    self.bt_sheet = (!open).then(|| (d.id.clone(), BtSheet::Actions));
                } else {
                    self.bt_sheet = None;
                    self.bt_hint = Some(d.id.clone());
                }
            }
            n if n < A_BTS_PAIR_CANCEL => {
                let id = self.pressed_bt.take()?;
                // One pairing at a time (a failed one may be replaced).
                if self.bt_pair.as_ref().is_some_and(|p| !matches!(p.step, PairStep::Failed(_))) {
                    return None;
                }
                let dev = self.bt_near.iter().find(|x| x.id == id)?.clone();
                self.bt_sheet = None;
                self.bt_hint = None;
                self.bt_start_pair(dev.id, dev.name, dev.kind);
            }
            A_BTS_PAIR_CANCEL => {
                if let Some(p) = self.bt_pair.take() {
                    if !matches!(p.step, PairStep::Failed(_)) {
                        btpair::cancel(Some(p.seq));
                    }
                }
            }
            A_BTS_PAIR => {
                let p = self.bt_pair.as_mut()?;
                match &p.step {
                    PairStep::Confirm(_) => btpair::respond(p.seq, true, None),
                    PairStep::Pin(pin) if !pin.is_empty() => btpair::respond(p.seq, true, Some(pin.clone())),
                    _ => return None,
                }
                p.step = PairStep::Working;
            }
            A_BTS_RETRY => {
                let p = self.bt_pair.clone()?;
                self.bt_start_pair(p.id, p.name, p.kind);
            }
            A_BTS_SETTINGS => {
                self.bt_pair = None;
                return Some(Ext::Uri("ms-settings:bluetooth"));
            }
            A_BTS_CONNECT => {
                let (id, _) = self.bt_sheet.take()?;
                let d = self.bt_devs.iter().find(|d| d.id == id)?.clone();
                self.bt_toggle_audio(&d);
            }
            A_BTS_FORGET => {
                if let Some((_, s)) = &mut self.bt_sheet {
                    *s = BtSheet::Forget;
                }
            }
            A_BTS_FORGET_OK => {
                let (id, s) = self.bt_sheet.as_mut()?;
                *s = BtSheet::Forgetting;
                btpair::forget(devices::device_ids(id), id.clone());
            }
            A_BTS_SHEET_CANCEL => self.bt_sheet = None,
            _ => return None,
        }
        self.relayout(g, pal);
        None
    }

    /// Right-click on a paired device: its actions (Connect / Disconnect, Forget This Device…).
    fn bt_rclick(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) -> Option<Ext> {
        let id = self.hit(x, y)?;
        if !(A_BTDEV..A_BTNEAR).contains(&id) {
            return None;
        }
        let dev = self.bt_rows.get((id - A_BTDEV) as usize)?.clone();
        self.pressed = None;
        self.bt_hint = None;
        self.bt_sheet = match &self.bt_sheet {
            Some((_, BtSheet::Forgetting)) => return None,
            Some((i, BtSheet::Actions)) if *i == dev => None,
            _ => Some((dev, BtSheet::Actions)),
        };
        self.relayout(g, pal);
        None
    }

    /// Keys for the pairing sheet: digits and Backspace edit the PIN, Return presses the
    /// default button. None = not ours.
    fn bt_key(&mut self, g: &Gfx, pal: &Palette, vk: u16) -> Option<Option<Ext>> {
        if self.view != CcView::Bluetooth || self.kind != Some(PanelKind::Control) {
            return None;
        }
        let ret = VIRTUAL_KEY(vk) == VK_RETURN && self.kbd_focus.is_none();
        let step = self.bt_pair.as_ref()?.step.clone();
        match step {
            PairStep::Pin(mut pin) => {
                let digit = match vk {
                    0x30..=0x39 => Some((b'0' + (vk - 0x30) as u8) as char),
                    0x60..=0x69 => Some((b'0' + (vk - 0x60) as u8) as char),
                    _ => None,
                };
                if let Some(c) = digit {
                    if pin.len() < 16 {
                        pin.push(c);
                    }
                } else if vk == 0x08 {
                    pin.pop();
                } else if ret {
                    return Some(self.bt_click(g, pal, A_BTS_PAIR));
                } else {
                    return None;
                }
                if let Some(p) = self.bt_pair.as_mut() {
                    p.step = PairStep::Pin(pin);
                }
                self.relayout(g, pal);
                Some(None)
            }
            PairStep::Confirm(_) if ret => Some(self.bt_click(g, pal, A_BTS_PAIR)),
            PairStep::Failed(f) if ret => Some(self.bt_click(g, pal, if f == Fail::Unsupported { A_BTS_SETTINGS } else { A_BTS_RETRY })),
            _ => None,
        }
    }

    fn cc_hotspot(&mut self) -> (f32, f32) {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let h = self.hotspot.clone();
        let sw = h.as_ref().filter(|h| h.supported).map(|h| (h.on, self.hotspot_pending.is_some(), A_HOT));
        let mut y = self.cc_header("Mobile Hotspot", sw);
        if let Some(h) = h {
            if h.supported {
                let mut kv = vec![("Network Name", h.ssid.clone())];
                if h.on {
                    kv.push(("Devices", format!("{} of {} connected", h.clients, h.max)));
                }
                for (k, v) in kv {
                    self.text(rf(p, y, wr, y + 24.0 * s), k, Font::Body, false, Align::Left);
                    self.text(rf(p + 110.0 * s, y, wr, y + 24.0 * s), v, Font::Small, true, Align::Right);
                    y += 26.0 * s;
                }
            }
            if !h.note.is_empty() {
                y = self.cc_note(y, &h.note);
            }
        }
        self.cc_footer(y, G_GEAR, "Mobile Hotspot Settings…", A_HOT_SETTINGS)
    }

    fn cc_focus(&mut self) -> (f32, f32) {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let sw = self.focus.map(|on| (on, self.focus_pending.is_some(), A_FOCUS));
        let mut y = self.cc_header("Focus", sw);
        if self.focus.is_some() {
            for (i, m) in FOCUS_MINUTES.iter().enumerate() {
                let label = match m {
                    60 => "For 1 hour".to_string(),
                    m if m % 60 == 0 => format!("For {} hours", m / 60),
                    m => format!("For {m} minutes"),
                };
                y = self.row(y, CC_W, G_CLOCK, &label, A_FOCUS_FOR + i as u32);
            }
            y += 4.0 * s;
        } else if self.focus_loaded {
            y = self.cc_note(y, "Focus needs Windows 11 22H2 or later");
        }
        y += 4.0 * s;
        self.els.push(El::Sep(p, wr, y));
        y = self.row(y + 6.0 * s, CC_W, G_BELL, "Notification Center…", A_NOTIF);
        (CC_W, self.row(y, CC_W, G_GEAR, "Notification Settings…", A_NOTIF_SETTINGS) + 8.0 * s)
    }

    fn cc_display(&mut self) -> (f32, f32) {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let mut y = self.cc_header("Display", None);
        match self.bright {
            Bright::Unsupported => y = self.cc_note(y + 2.0 * s, "This display’s brightness can’t be changed here"),
            b => {
                let v = if let Bright::Value(v) = b { Some(v) } else { None };
                self.els.push(El::Slider { r: rf(p, y + 4.0 * s, wr, y + 26.0 * s), v, ch: G_SUN, id: A_BRIGHT, dim: false });
                y += 34.0 * s;
            }
        }
        y = self.cc_row(y, A_DARK, G_DARK, self.dark, false, "Dark Mode", None, None);
        // Night Shift: a real toggle when Windows' Night light state could be read, else a link.
        match self.disp.night.clone() {
            Some(n) => y = self.cc_row(y, A_NIGHT, G_NIGHT, n.on, false, "Night Shift", Some(&display::night_subtitle(&n)), None),
            None if self.disp.night_loaded => y = self.cc_row(y, A_NIGHT, G_NIGHT, false, false, "Night Shift…", None, Some(G_OPEN)),
            None => {}
        }
        // HDR of this display, when it can do HDR.
        if let Some(h) = self.disp.displays.as_ref().and_then(|d| d.hdr.clone()) {
            let on = self.disp.hdr_pending.unwrap_or(h.on);
            let sub = if self.disp.hdr_failed { "Couldn’t switch HDR".to_string() } else { h.name.clone() };
            y = self.cc_row(y, A_HDR, G_HDR, on, self.disp.hdr_pending.is_some(), "HDR", Some(&sub), None);
        }
        self.cc_footer(y, G_GEAR, "Displays Settings…", A_DISPLAY_SETTINGS)
    }

    /// Screen Mirroring tile: lit + "Mirrored" / "Extended" while a second display is in use.
    fn mirror_sub(&self) -> (bool, String) {
        let Some(d) = &self.disp.displays else { return (false, String::new()) };
        if d.count < 2 {
            return (false, "Off".into());
        }
        match self.disp.mode_pending.or(d.mode) {
            Some(Mode::Mirror) => (true, "Mirrored".into()),
            Some(Mode::Extend) => (true, "Extended".into()),
            Some(Mode::External) => (true, "External".into()),
            Some(Mode::BuiltIn) => (false, "Off".into()),
            // Three or more displays arranged by hand.
            None => (true, "On".into()),
        }
    }

    /// Label of a display mode (the laptop panel is "Built-in", else the main display).
    fn mode_label(m: Mode, internal: bool) -> &'static str {
        match (m, internal) {
            (Mode::Mirror, _) => "Mirror Displays",
            (Mode::Extend, _) => "Extend",
            (Mode::BuiltIn, true) => "Built-in Display Only",
            (Mode::BuiltIn, false) => "Main Display Only",
            (Mode::External, true) => "External Display Only",
            (Mode::External, false) => "Second Display Only",
        }
    }

    /// One display-mode row: icon, title, tick when active; dimmed and inert when `enabled` is false.
    fn mode_row(&mut self, y: f32, id: u32, ch: char, title: &str, on: bool, pending: bool, enabled: bool) -> f32 {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let h = 36.0 * s;
        let d = 26.0 * s;
        self.els.push(El::Row { r: rf(6.0 * s, y, CC_W * s - 6.0 * s, y + h), id: if enabled { id } else { 0 } });
        // A disabled row draws its glyph dimmed (`pending` look) and its title secondary.
        self.els.push(El::Circle { r: rf(p, y + (h - d) / 2.0, p + d, y + (h + d) / 2.0), ch, on: on && enabled, flat: false, wifi: None, id: 0, pending: pending || !enabled });
        let tx = p + d + 10.0 * s;
        self.text(rf(tx, y, wr - 22.0 * s, y + h), title, Font::Body, !enabled, Align::Left);
        if on && enabled && !pending {
            self.glyph(rf(wr - 16.0 * s, y, wr, y + h), G_CHECK, 12.0 * s, false);
        }
        y + h
    }

    /// Screen Mirroring (macOS): how the displays are used (Win+P) and the wireless displays nearby.
    fn cc_mirror(&mut self) -> (f32, f32) {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let mut y = self.cc_header("Screen Mirroring", None);
        if let Some(d) = self.disp.displays.clone() {
            let enabled = d.count >= 2;
            let cur = self.disp.mode_pending.or(d.mode);
            for (i, m) in Mode::ALL.into_iter().enumerate() {
                let ch = match m {
                    Mode::Mirror => G_DUPLICATE,
                    Mode::Extend => G_EXTEND,
                    Mode::BuiltIn => G_LAPTOP,
                    Mode::External => G_MONITOR,
                };
                let pending = self.disp.mode_pending == Some(m);
                y = self.mode_row(y, A_DMODE + i as u32, ch, Self::mode_label(m, d.internal), enabled && cur == Some(m), pending, enabled);
            }
            if !enabled {
                y = self.cc_note(y + 4.0 * s, "Connect a display to mirror or extend");
            } else if self.disp.mode_failed {
                y = self.cc_note(y + 4.0 * s, "Couldn’t change how the displays are used");
            } else {
                y += 4.0 * s;
            }
        }
        // Wireless displays (Miracast): listed here, connected through Windows' Cast flyout.
        // Not shown at all when Windows can't list them (the footer still opens the flyout).
        if !matches!(self.disp.sinks, Some(None)) {
            if self.disp.displays.is_some() {
                y += 2.0 * s;
                self.els.push(El::Sep(p, wr, y));
                y += 8.0 * s;
            }
            match self.disp.sinks.clone() {
                Some(Some(list)) if !list.is_empty() => {
                    y = self.cc_label(y, "Wireless Displays");
                    for (i, name) in list.iter().take(MAX_SINKS).enumerate() {
                        y = self.cc_row(y, A_SINK + i as u32, G_CAST, false, false, name, None, Some(G_OPEN));
                    }
                    y += 4.0 * s;
                }
                Some(_) => y = self.cc_note(y, "No wireless displays found"),
                None => y = self.cc_note(y, "Looking for wireless displays…"),
            }
        }
        y += 4.0 * s;
        self.els.push(El::Sep(p, wr, y));
        y = self.row(y + 6.0 * s, CC_W, G_CAST, "Connect to Wireless Display…", A_CAST);
        (CC_W, self.row(y, CC_W, G_GEAR, "Displays Settings…", A_DISPLAY_SETTINGS) + 8.0 * s)
    }

    fn cc_sound(&mut self) -> (f32, f32) {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let mut y = self.cc_header("Sound", None);
        let muted = self.vol.map(|v| v.1).unwrap_or(false);
        self.els.push(El::Slider { r: rf(p, y + 4.0 * s, wr, y + 26.0 * s), v: self.vol.map(|v| v.0), ch: if muted { G_MUTE } else { G_VOL }, id: A_VOL, dim: muted });
        y += 36.0 * s;
        if self.outputs_loaded {
            y = self.cc_label(y, "Output");
            if self.outputs.is_empty() {
                y = self.cc_note(y, "No output devices");
            }
            let outs: Vec<AudioOut> = self.outputs.iter().take(8).cloned().collect();
            for o in outs {
                let id = A_OUT + self.out_rows.len() as u32;
                self.out_rows.push(o.id.clone());
                let pending = self.out_pending.as_deref() == Some(o.id.as_str());
                let failed = self.out_failed.as_deref() == Some(o.id.as_str());
                let on = (o.default && self.out_pending.is_none()) || pending;
                let trail = (o.default && self.out_pending.is_none()).then_some(G_CHECK);
                y = self.cc_row(y, id, out_glyph(o.kind), on, pending, &o.name, failed.then_some("Couldn’t switch"), trail);
            }
            y += 4.0 * s;
        }
        self.cc_footer(y, G_GEAR, "Sound Settings…", A_SOUND_SETTINGS)
    }

    // ------------------------------------------------------------ input

    fn local(&self, x: f32, y: f32) -> (f32, f32) {
        (x - self.margin, y - self.margin)
    }

    fn hit(&self, x: f32, y: f32) -> Option<u32> {
        let (x, y) = self.local(x, y);
        self.els.iter().rev().find_map(|e| e.hit(x, y))
    }

    pub fn inside(&self, x: f32, y: f32) -> bool {
        let (x, y) = self.local(x, y);
        x >= 0.0 && y >= 0.0 && x <= self.w && y <= self.h
    }

    /// Slider rect + current value (only sliders that have a value can be dragged).
    fn slider(&self, id: u32) -> Option<(D2D_RECT_F, f32)> {
        self.els.iter().find_map(|e| match e {
            El::Slider { r, id: i, v: Some(v), .. } if *i == id => Some((*r, *v)),
            _ => None,
        })
    }

    fn start_drag(&mut self, id: u32, grab: f32, x: f32) {
        self.drag = Some(id);
        self.grab = grab;
        self.drag_to(id, x);
    }

    /// Keyboard in a panel: Tab / Shift+Tab move the focus ring, Space / Return press the
    /// focused control, ←/→ step a slider by 1/16 (the macOS volume step).
    pub fn on_key(&mut self, g: &Gfx, pal: &Palette, vk: u16, shift: bool) -> Option<Ext> {
        if let Some(ext) = self.bt_key(g, pal, vk) {
            return ext;
        }
        // A Wi‑Fi sheet / menu: Return joins, Tab moves between its fields and buttons.
        if let Some(r) = self.wifi_key(g, pal, vk, shift) {
            return r;
        }
        let ids: Vec<(D2D_RECT_F, u32)> = self.els.iter().filter_map(|e| e.rect_id()).collect();
        if ids.is_empty() {
            return None;
        }
        let cur = self.kbd_focus.and_then(|f| ids.iter().position(|(_, id)| *id == f));
        match VIRTUAL_KEY(vk) {
            VK_TAB | VK_DOWN | VK_UP => {
                let back = shift || VIRTUAL_KEY(vk) == VK_UP;
                let n = ids.len() as i32;
                let i = match cur {
                    Some(c) => (c as i32 + if back { -1 } else { 1 }).rem_euclid(n),
                    None => if back { n - 1 } else { 0 },
                };
                self.kbd_focus = Some(ids[i as usize].1);
                self.render(g, pal);
                None
            }
            VK_LEFT | VK_RIGHT => {
                let id = self.kbd_focus?;
                let (r, v) = self.slider(id)?;
                let step = if VIRTUAL_KEY(vk) == VK_LEFT { -1.0 / 16.0 } else { 1.0 / 16.0 };
                let x = knob_x(&r, (v + step).clamp(0.0, 1.0)) + self.margin;
                self.grab = 0.0;
                self.drag_to(id, x);
                self.relayout_values(g, pal);
                None
            }
            VK_SPACE | VK_RETURN => {
                let (r, id) = *ids.iter().find(|(_, id)| Some(*id) == self.kbd_focus)?;
                if self.slider(id).is_some() {
                    return None;
                }
                let (x, y) = ((r.left + r.right) / 2.0 + self.margin, (r.top + r.bottom) / 2.0 + self.margin);
                self.on_down(g, pal, x, y);
                let ext = self.on_up(g, pal, x, y);
                self.render(g, pal);
                ext
            }
            _ => None,
        }
    }

    pub fn on_move(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) {
        // The button was released somewhere we didn't see (capture lost): end the drag.
        let down = unsafe { GetKeyState(VK_LBUTTON.0 as i32) } < 0;
        if (self.drag.is_some() || self.mute_press.is_some()) && !down {
            self.cancel_drag(g, pal);
            return;
        }
        if let Some(px) = self.mute_press {
            let (lx, _) = self.local(x, y);
            if (lx - px).abs() > 3.0 * self.s {
                self.mute_press = None;
                self.pressed = None;
                // Pressed on the knob (low volume): keep the grab offset so the value doesn't jump.
                let grab = match self.slider(A_VOL) {
                    Some((r, v)) if (px - knob_x(&r, v)).abs() <= (r.bottom - r.top) / 2.0 => px - knob_x(&r, v),
                    _ => 0.0,
                };
                self.start_drag(A_VOL, grab, x);
                self.relayout_values(g, pal);
            }
            return;
        }
        if let Some(id) = self.drag {
            self.drag_to(id, x);
            self.relayout_values(g, pal);
            return;
        }
        let h = self.hit(x, y);
        if h != self.hover {
            self.hover = h;
            self.render(g, pal);
        }
    }

    pub fn on_down(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) {
        if self.wifi_down(g, pal, x, y) {
            return;
        }
        let h = self.hit(x, y);
        self.pressed = h;
        self.pressed_net = None;
        self.pressed_bt = None;
        self.pressed_out = None;
        let Some(id) = h else { return };
        // Remember what the row showed: the list may re-sort before the release.
        if (A_NET..A_BTDEV).contains(&id) {
            self.pressed_net = self.net_rows.get((id - A_NET) as usize).cloned();
        } else if (A_BTDEV..A_OUT).contains(&id) {
            self.pressed_bt = self.bt_row_at(id);
        } else if id >= A_OUT {
            self.pressed_out = self.out_rows.get((id - A_OUT) as usize).cloned();
        }
        if id != A_BRIGHT && id != A_VOL {
            return;
        }
        let Some((r, v)) = self.slider(id) else { return };
        let (lx, _) = self.local(x, y);
        let hgt = r.bottom - r.top;
        let kx = knob_x(&r, v);
        unsafe {
            SetCapture(self.fg);
        }
        if id == A_VOL && lx < r.left + hgt {
            // The speaker glyph (checked first: at low volume the knob covers it): a click toggles
            // mute, moving > 3 px turns it into a drag (decided in on_move / on_up).
            self.mute_press = Some(lx);
            return;
        } else if (lx - kx).abs() <= hgt / 2.0 {
            // On the knob: drag from where it was grabbed (no jump).
            self.start_drag(id, lx - kx, x);
        } else {
            self.start_drag(id, 0.0, x);
        }
        self.relayout_values(g, pal);
    }

    /// Right-click (Arfa tried it): on the Control Center's grid it opens the module's detail
    /// view, like a click on its title.
    pub fn on_rclick(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) -> Option<Ext> {
        // Bluetooth view: a paired device's actions.
        if self.kind == Some(PanelKind::Control) && self.view == CcView::Bluetooth && self.drag.is_none() {
            return self.bt_rclick(g, pal, x, y);
        }
        if let Some(r) = self.wifi_rclick(g, pal, x, y) {
            return r;
        }
        if self.kind != Some(PanelKind::Control) || self.view != CcView::Main || self.drag.is_some() {
            return None;
        }
        let v = match self.hit(x, y)? {
            A_WIFI | A_WIFI_MORE => CcView::Wifi,
            A_BT | A_BT_MORE => CcView::Bluetooth,
            A_HOT | A_HOT_MORE => CcView::Hotspot,
            A_FOCUS | A_FOCUS_MORE => CcView::Focus,
            A_DARK | A_BRIGHT | A_DISPLAY_MORE => CcView::Display,
            A_VOL | A_SOUND_MORE | A_OUTPUT => CcView::Sound,
            A_MIRROR => CcView::Mirror,
            _ => return None,
        };
        self.pressed = None;
        self.set_view(g, pal, v);
        None
    }

    /// Returns an action for the app (if any).
    pub fn on_up(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) -> Option<Ext> {
        if self.mute_press.take().is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
            self.pressed = None;
            return self.click(g, pal, A_MUTE, 0.0);
        }
        if self.drag.is_some() {
            self.end_drag();
            self.relayout_values(g, pal);
            return None;
        }
        let p = self.pressed.take();
        let h = self.hit(x, y);
        let id = p.filter(|p| Some(*p) == h)?;
        let (lx, _) = self.local(x, y);
        self.click(g, pal, id, lx)
    }

    /// WM_CAPTURECHANGED / button released elsewhere: stop dragging, keep the value.
    pub fn cancel_drag(&mut self, g: &Gfx, pal: &Palette) {
        let had = self.drag.is_some() || self.mute_press.is_some();
        if self.mute_press.take().is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        self.end_drag();
        self.pressed = None;
        if had && self.open {
            self.relayout_values(g, pal);
        }
    }

    fn end_drag(&mut self) {
        let Some(id) = self.drag.take() else { return };
        unsafe {
            let _ = ReleaseCapture();
        }
        self.pressed = None;
        if id == A_VOL {
            // Show the real level and mute state.
            if let Some(a) = &self.audio {
                if let Some(v) = a.read() {
                    self.vol = Some(v);
                }
            }
        } else {
            self.flush_brightness();
        }
    }

    fn drag_to(&mut self, id: u32, x: f32) {
        let Some((r, _)) = self.slider(id) else { return };
        let (lx, _) = self.local(x, 0.0);
        let v = value_at(&r, lx - self.grab);
        if id == A_VOL {
            if let Some(a) = &self.audio {
                if a.set_volume(v) {
                    let muted = self.vol.map(|m| m.1).unwrap_or(false);
                    self.vol = Some((v, if v > 0.001 { false } else { muted }));
                }
            }
        } else {
            self.bright = Bright::Value(v);
            self.pending_bright = Some(v);
        }
    }

    /// Update slider values without rebuilding the whole panel.
    fn relayout_values(&mut self, g: &Gfx, pal: &Palette) {
        let muted = self.vol.map(|v| v.1).unwrap_or(false);
        let bright = match self.bright {
            Bright::Value(v) => Some(v),
            _ => None,
        };
        for e in &mut self.els {
            if let El::Slider { v, id, ch, dim, .. } = e {
                if *id == A_VOL {
                    *v = self.vol.map(|v| v.0);
                    *ch = if muted { G_MUTE } else { G_VOL };
                    *dim = muted;
                } else if *id == A_BRIGHT {
                    *v = bright;
                }
            }
        }
        self.render(g, pal);
    }

    /// Send the pending brightness (the worker applies only the newest value).
    pub fn flush_brightness(&mut self) {
        if let Some(v) = self.pending_bright.take() {
            controls::brightness_set(v);
        }
    }

    fn click(&mut self, g: &Gfx, pal: &Palette, id: u32, lx: f32) -> Option<Ext> {
        match id {
            A_WIFI => {
                if !self.wifi.present {
                    return if self.wifi_loaded { Some(Ext::Uri("ms-settings:network-wifi")) } else { None };
                }
                if self.wifi_pending.is_some() {
                    return None;
                }
                // Optimistic: flip now, confirm / revert when the worker reports back.
                let on = !self.wifi.radio_on;
                self.wifi_pending = Some(on);
                self.wifi.radio_on = on;
                if !on {
                    self.wifi.nets.clear();
                }
                controls::radio_set(true, on);
            }
            A_BT => {
                if self.bt_pending.is_some() {
                    return None;
                }
                match self.bt {
                    None if self.bt_loaded => return Some(Ext::Uri("ms-settings:bluetooth")),
                    None => {
                        // Still unknown (the radio query may have timed out): ask again.
                        controls::bluetooth_watch(true);
                        return None;
                    }
                    Some(cur) => {
                        self.bt_pending = Some(!cur);
                        self.bt = Some(!cur);
                        controls::radio_set(false, !cur);
                    }
                }
            }
            A_DARK => {
                controls::set_dark_mode(!self.dark);
                // Show what Windows really has now (the write can fail).
                self.dark = shell::system_dark_mode();
            }
            A_MIRROR => {
                self.set_view(g, pal, CcView::Mirror);
                return None;
            }
            // Windows has no public call for a desktop app to start a Miracast session: a wireless
            // display (and the footer) hand over to the Cast flyout (Win+K).
            A_CAST => return Some(Ext::Keys(vec![0x5B, b'K' as u16])),
            n if (A_SINK..A_SINK + MAX_SINKS as u32).contains(&n) => return Some(Ext::Keys(vec![0x5B, b'K' as u16])),
            n if (A_DMODE..A_DMODE + Mode::ALL.len() as u32).contains(&n) => {
                let m = Mode::ALL[(n - A_DMODE) as usize];
                let d = self.disp.displays.as_ref()?;
                if d.count < 2 || self.disp.mode_pending.is_some() || d.mode == Some(m) {
                    return None;
                }
                self.disp.mode_pending = Some(m);
                self.disp.mode_failed = false;
                display::mode_set(m, self.origin());
            }
            A_HDR => {
                let h = self.disp.displays.as_ref()?.hdr.clone()?;
                if self.disp.hdr_pending.is_some() {
                    return None;
                }
                self.disp.hdr_pending = Some(!h.on);
                self.disp.hdr_failed = false;
                display::hdr_set(&h, !h.on, self.origin());
            }
            A_WIFI_MORE => {
                self.set_view(g, pal, CcView::Wifi);
                return None;
            }
            A_BT_MORE => {
                self.set_view(g, pal, CcView::Bluetooth);
                return None;
            }
            A_HOT_MORE => {
                self.set_view(g, pal, CcView::Hotspot);
                return None;
            }
            A_FOCUS_MORE => {
                self.set_view(g, pal, CcView::Focus);
                return None;
            }
            A_DISPLAY_MORE => {
                self.set_view(g, pal, CcView::Display);
                return None;
            }
            A_SOUND_MORE | A_OUTPUT => {
                self.set_view(g, pal, CcView::Sound);
                return None;
            }
            A_BACK => {
                self.set_view(g, pal, CcView::Main);
                return None;
            }
            A_HOT => {
                let h = self.hotspot.as_mut()?;
                if self.hotspot_pending.is_some() {
                    return None;
                }
                if !h.supported {
                    return Some(Ext::Uri("ms-settings:network-mobilehotspot"));
                }
                h.on = !h.on;
                h.note.clear();
                self.hotspot_pending = Some(h.on);
                devices::hotspot_set(h.on);
            }
            A_FOCUS => {
                if self.focus_pending.is_some() {
                    return None;
                }
                match self.focus {
                    // No Focus API (older Windows): the notification center has Do Not Disturb.
                    None => return self.focus_loaded.then(|| Ext::Keys(vec![0x5B, b'N' as u16])),
                    Some(on) => {
                        self.focus = Some(!on);
                        self.focus_pending = Some(!on);
                        devices::focus_set(!on, None);
                    }
                }
            }
            n if (A_FOCUS_FOR..A_FOCUS_FOR + FOCUS_MINUTES.len() as u32).contains(&n) => {
                if self.focus.is_none() || self.focus_pending.is_some() {
                    return None;
                }
                self.focus = Some(true);
                self.focus_pending = Some(true);
                devices::focus_set(true, Some(FOCUS_MINUTES[(n - A_FOCUS_FOR) as usize]));
            }
            A_NIGHT => {
                // Unknown blob format or a write that didn't stick: Windows' own page.
                let Some(n) = self.disp.night.clone() else { return Some(Ext::Uri("ms-settings:nightlight")) };
                if !display::night_set(!n.on) {
                    self.disp.night = display::night_read();
                    return Some(Ext::Uri("ms-settings:nightlight"));
                }
                self.disp.night = display::night_read();
            }
            A_NOTIF => return Some(Ext::Keys(vec![0x5B, b'N' as u16])),
            A_NOTIF_SETTINGS => return Some(Ext::Uri("ms-settings:notifications")),
            A_BT_SETTINGS => return Some(Ext::Uri("ms-settings:bluetooth")),
            A_HOT_SETTINGS => return Some(Ext::Uri("ms-settings:network-mobilehotspot")),
            A_DISPLAY_SETTINGS => return Some(Ext::Uri("ms-settings:display")),
            A_SOUND_SETTINGS => return Some(Ext::Uri("ms-settings:sound")),
            A_VOL | A_MUTE => {
                if let Some(a) = &self.audio {
                    if a.toggle_mute() {
                        self.vol = a.read();
                    }
                }
            }
            A_PREV | A_PLAY | A_NEXT => {
                let cmd = match id {
                    A_PREV => MediaCmd::Prev,
                    A_PLAY => MediaCmd::PlayPause,
                    _ => MediaCmd::Next,
                };
                if cmd == MediaCmd::PlayPause {
                    if let Some(m) = &mut self.media {
                        m.playing = !m.playing;
                    }
                }
                controls::media_cmd(cmd);
            }
            A_SETTINGS => return Some(Ext::Uri("ms-settings:")),
            A_WIFI_SETTINGS => return Some(Ext::Uri("ms-settings:network-wifi")),
            // "Other…": Join Other Network, in our own sheet.
            A_WIN_NETS => self.wifi_open_other(),
            A_BATT_SETTINGS => return Some(Ext::Uri("ms-settings:batterysaver")),
            A_MODE => {
                let r = self.els.iter().find_map(|e| match e {
                    El::Seg { r, .. } => Some(*r),
                    _ => None,
                })?;
                let i = (((lx - r.left) / (r.right - r.left)) * 3.0).floor().clamp(0.0, 2.0) as usize;
                self.mode = Some(Some(i));
                controls::set_power_mode(i);
            }
            A_DISCONNECT => controls::wifi_disconnect(),
            n if wifi::owns(n) => return self.wifi_click(g, pal, n),
            A_CAL_PREV => self.cal_offset -= 1,
            A_CAL_NEXT => self.cal_offset += 1,
            A_CAL_TODAY => self.cal_offset = 0,
            A_CAL_NOTIF => return Some(Ext::Keys(vec![0x5B, b'N' as u16])),
            A_CAL_SETTINGS => return Some(Ext::Uri("ms-settings:dateandtime")),
            n if (A_CAL_EVENT..A_CAL_EVENT + 20).contains(&n) => return Some(Ext::Workflow(crate::features::CMD_TODAY_OPEN)),
            n if (A_BTDEV..A_OUT).contains(&n) => return self.bt_click(g, pal, n),
            n if n >= A_OUT => {
                let out = self.pressed_out.take()?;
                if self.out_pending.is_some() || self.outputs.iter().any(|o| o.id == out && o.default) {
                    return None;
                }
                self.out_failed = None;
                self.out_pending = Some(out.clone());
                devices::output_set(out);
            }
            n if n >= A_NET => {
                let ssid = self.pressed_net.take()?;
                let net = self.wifi.nets.iter().find(|x| x.ssid == ssid).cloned()?;
                // New secured networks: our password / enterprise sheet.
                if let Some(r) = self.wifi_join_net(g, pal, &net) {
                    return r;
                }
                if !controls::wifi_connect(&net) {
                    // Secured network without a saved profile: Windows asks for the password.
                    return Some(Ext::Uri("ms-availablenetworks:"));
                }
                self.connecting = Some((net.ssid, Instant::now()));
                self.connect_failed = None;
                self.want_refresh = Some(CONNECT_TIMEOUT_MS);
            }
            _ => return None,
        }
        self.relayout(g, pal);
        None
    }

    // ------------------------------------------------------------ render

    fn ensure_fonts(&mut self, g: &Gfx) {
        if (self.font_scale - self.s).abs() < 0.001 && !self.fonts.is_empty() {
            return;
        }
        self.font_scale = self.s;
        self.fonts.clear();
        self.glyphs.clear();
        let s = self.s;
        // HIG macOS type ramp: Title 15 Semibold, Body 13, Body Semibold 13, Callout 12,
        // Caption 11 Semibold, Caption 11 (Segoe UI Variable in the matching optical size).
        let specs = [
            (15.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            (13.0, DWRITE_FONT_WEIGHT_NORMAL),
            (13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            (12.0, DWRITE_FONT_WEIGHT_NORMAL),
            (11.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            (11.0, DWRITE_FONT_WEIGHT_NORMAL),
        ];
        for (size, weight) in specs {
            for a in [DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_ALIGNMENT_CENTER] {
                // Every slot is filled (a fallback family if the variable font is missing), so
                // the index math in `font()` never points at the wrong style.
                let f = g.text_format_scaled(size * s, s, weight).or_else(|_| g.text_format(size * s, weight));
                if let Ok(f) = f {
                    unsafe {
                        let _ = f.SetTextAlignment(a);
                        // Truncate with "…" (HIG), never mid-letter.
                        let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                        let sign = g.dw.CreateEllipsisTrimmingSign(&f).ok();
                        let _ = f.SetTrimming(&trim, sign.as_ref());
                    }
                    self.fonts.push(f);
                }
            }
        }
    }

    fn font(&self, f: Font, a: Align) -> Option<&IDWriteTextFormat> {
        let base = match f {
            Font::Title => 0,
            Font::Body => 1,
            Font::BodyBold => 2,
            Font::Small => 3,
            Font::SmallBold => 4,
            Font::Tiny => 5,
        };
        let k = match a {
            Align::Left => 0,
            Align::Right => 1,
            Align::Center => 2,
        };
        self.fonts.get(base * 3 + k)
    }

    fn glyph_font(&mut self, g: &Gfx, size: f32) -> Option<IDWriteTextFormat> {
        let key = (size * 10.0) as u32;
        if let Some((_, f)) = self.glyphs.iter().find(|(k, _)| *k == key) {
            return Some(f.clone());
        }
        let f = g.icon_format(size).ok()?;
        self.glyphs.push((key, f.clone()));
        Some(f)
    }

    /// The artwork of the current track as a Direct2D bitmap (made once per track).
    fn ensure_art(&mut self) {
        let want = self.media.as_ref().and_then(|m| m.art.as_ref()).map(|a| (std::sync::Arc::as_ptr(&a.px) as usize, a.clone()));
        match want {
            None => self.art_bmp = None,
            Some((key, a)) => {
                if self.art_bmp.as_ref().map(|b| b.0) != Some(key) {
                    let props = D2D1_BITMAP_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                        dpiX: 96.0,
                        dpiY: 96.0,
                    };
                    let size = D2D_SIZE_U { width: a.size, height: a.size };
                    self.art_bmp = unsafe { self.surf.rt.CreateBitmap(size, Some(a.px.as_ptr() as *const _), a.size * 4, &props) }.ok().map(|b| (key, b));
                }
            }
        }
    }

    pub fn render(&mut self, g: &Gfx, pal: &Palette) {
        if self.kind.is_none() {
            return;
        }
        crate::ui::motion::prof_phase(crate::ui::motion::PH_RENDER, || self.render_inner(g, pal));
    }

    fn render_inner(&mut self, g: &Gfx, pal: &Palette) {
        self.ensure_fonts(g);
        self.ensure_art();
        let s = self.s;
        let m = self.margin;
        // Pre-create the glyph formats we need (requires &mut self), also for a view fading out.
        let sizes: Vec<f32> = self
            .els
            .iter()
            .chain(self.xfade.iter().flat_map(|x| x.1.iter()))
            .filter_map(|e| match e {
                El::Glyph { size, .. } => Some(*size),
                El::Circle { r, .. } => Some((r.bottom - r.top) * 0.46),
                El::Slider { r, .. } => Some((r.bottom - r.top) * 0.56),
                El::Art(r) => Some((r.bottom - r.top) * 0.42),
                El::Wifi(w) => w.glyph_size(),
                _ => None,
            })
            .collect();
        for sz in sizes {
            let _ = self.glyph_font(g, sz);
        }
        if self.fx_pending() {
            // A hover, press or state change: the app runs frames for the micro-animation.
            self.anim_kick = true;
        }
        let rt: &ID2D1RenderTarget = &self.surf.rt;
        let rad = panel_radius(self.kind) * s;
        let glass = self.glass_now();
        // Content follows the bloom (scaled around the same origin as the glass).
        let bloom = match self.bloom_k() {
            Some((k, ox, oy)) => Matrix3x2::scale_around(k, k, pt(ox, oy)),
            None => Matrix3x2::identity(),
        };
        unsafe {
            rt.BeginDraw();
            rt.SetTransform(&Matrix3x2::identity());
            rt.Clear(Some(&self.shot_bg.unwrap_or(col(0.0, 0.0, 0.0, 0.0))));
            draw_glass(g, rt, glass, rad, s, pal, pal.menu_glass, true);
            let Ok(brush) = rt.CreateSolidColorBrush(&pal.text, None) else {
                let _ = rt.EndDraw(None, None);
                return;
            };
            // While the view changes, content is clipped to the (moving) glass.
            let clip = if self.hanim.is_some() || self.xfade.is_some() { g.rounded(glass, rad) } else { None };
            match &self.xfade {
                Some((t, prev, dir)) => {
                    let e = Self::anim_t(*t);
                    let slide = 18.0 * s;
                    // Old view out in the first half, new view in from a quarter on: little overlap.
                    let raw = t.elapsed().as_secs_f32() / VIEW_ANIM_SECS;
                    let (a_old, a_new) = (1.0 - ease_out(raw * 2.0), ease_out((raw - 0.25) / 0.75));
                    with_layer(rt, clip.as_ref(), a_old, || {
                        rt.SetTransform(&(Matrix3x2::translation(m - dir * slide * e, m) * bloom));
                        self.draw_els(g, rt, &brush, pal, prev, false);
                    });
                    with_layer(rt, clip.as_ref(), a_new, || {
                        rt.SetTransform(&(Matrix3x2::translation(m + dir * slide * (1.0 - e), m) * bloom));
                        self.draw_els(g, rt, &brush, pal, &self.els, true);
                    });
                }
                None if self.bloom.is_some() && clip.is_none() => {
                    if self.bloom_bmp.is_none() {
                        let size = D2D_SIZE_F { width: self.surf.w as f32, height: self.surf.h as f32 };
                        let bmp = rt.CreateCompatibleRenderTarget(Some(&size), None, None, D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE).ok().and_then(|brt| {
                            brt.BeginDraw();
                            brt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
                            brt.SetTransform(&Matrix3x2::translation(m, m));
                            self.draw_els(g, &brt, &brush, pal, &self.els, true);
                            brt.EndDraw(None, None).ok()?;
                            brt.GetBitmap().ok()
                        });
                        self.bloom_bmp = bmp;
                    }
                    match &self.bloom_bmp {
                        Some(b) => {
                            rt.SetTransform(&bloom);
                            rt.DrawBitmap(b, None, 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                        }
                        None => {
                            rt.SetTransform(&(Matrix3x2::translation(m, m) * bloom));
                            self.draw_els(g, rt, &brush, pal, &self.els, true);
                        }
                    }
                }
                None => with_layer(rt, clip.as_ref(), 1.0, || {
                    rt.SetTransform(&(Matrix3x2::translation(m, m) * bloom));
                    self.draw_els(g, rt, &brush, pal, &self.els, true);
                }),
            }
            rt.SetTransform(&Matrix3x2::identity());
            let _ = rt.EndDraw(None, None);
        }
        if !self.offscreen {
            let (a, _) = self.fade_now();
            self.surf.present(self.fg, self.sx, self.sy, (a * 255.0) as u8);
        }
    }

    /// Draw elements in panel coordinates (the caller sets the transform). `live` = the current
    /// view (hover, press and the focus ring); a view fading out is drawn without them.
    unsafe fn draw_els(&self, g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, els: &[El], live: bool) {
        let s = self.s;
        let glyph = |ch: char, r: &D2D_RECT_F, size: f32, c: D2D1_COLOR_F| {
            let key = (size * 10.0) as u32;
            if let Some((_, f)) = self.glyphs.iter().find(|(k, _)| *k == key) {
                brush.SetColor(&c);
                let mut buf = [0u16; 2];
                let t = ch.encode_utf16(&mut buf);
                rt.DrawText(t, f, r, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        };
        let hot = |id: u32| live && id != 0 && (self.hover == Some(id) || (self.pressed == Some(id) && self.drag.is_none()));
        // Animated amounts (live view only; a view fading out shows its controls at rest).
        let fx = |id: u32| if live { self.fx(id).copied() } else { None };
        let hov = |id: u32| fx(id).map(|f| f.hover.max(f.press).clamp(0.0, 1.0)).unwrap_or(if hot(id) { 1.0 } else { 0.0 });
        let press = |id: u32| fx(id).map(|f| f.press.clamp(-0.3, 1.0)).unwrap_or(0.0);
        let mut tf = Matrix3x2::default();
        rt.GetTransform(&mut tf);
        // Press feedback: the control shrinks a little around its centre and springs back.
        let pushed = |r: &D2D_RECT_F, k: f32| {
            if k.abs() > 0.0005 {
                rt.SetTransform(&scaled_at(&tf, 1.0 - k, (r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0));
            }
        };
        for e in els {
            match e {
                El::Card(r) => draw_card(rt, *r, 14.0 * s, s, pal),
                El::Art(r) => {
                    let rad = 8.0 * s;
                    match (&self.art_bmp, g.rounded(*r, rad)) {
                        (Some((_, bmp)), Some(geom)) => with_clip(rt, &geom, || {
                            rt.DrawBitmap(bmp, Some(r), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                        }),
                        _ => {
                            brush.SetColor(&pal.control);
                            rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
                            glyph(G_MUSIC, r, (r.bottom - r.top) * 0.42, pal.text2);
                        }
                    }
                }
                El::Row { r, id } => {
                    let a = hov(*id);
                    if a > 0.003 {
                        brush.SetColor(&with_a(pal.hover, pal.hover.a * a));
                        let rad = if panel_radius(self.kind) <= 12.0 { 6.0 } else { 8.0 };
                        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad * s), brush);
                    }
                }
                El::Text { r, t, f, dim, a } => {
                    if let Some(fmt) = self.font(*f, *a) {
                        brush.SetColor(if *dim { &pal.text2 } else { &pal.text });
                        let v: Vec<u16> = t.encode_utf16().collect();
                        rt.DrawText(&v, fmt, r, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                    }
                }
                El::Glyph { r, ch, size, dim } => glyph(*ch, r, *size, if *dim { pal.text2 } else { pal.text }),
                El::Circle { r, ch, on, flat, wifi, id, pending } => {
                    let d = r.bottom - r.top;
                    let c = pt((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
                    let ell = D2D1_ELLIPSE { point: c, radiusX: d / 2.0, radiusY: d / 2.0 };
                    // On/off cross-fades (the accent fills in); a press dips the button.
                    let k_on = fx(*id).map(|f| f.on.clamp(0.0, 1.0)).unwrap_or(if *on { 1.0 } else { 0.0 });
                    pushed(r, 0.08 * press(*id));
                    if !*flat && k_on < 0.999 {
                        brush.SetColor(&pal.control);
                        rt.FillEllipse(&ell, brush);
                    }
                    if k_on > 0.001 {
                        // Pending = the switch was asked for but not confirmed yet: half strength.
                        let acc = if *pending { with_a(pal.accent, 0.5) } else { pal.accent };
                        brush.SetColor(&with_a(acc, acc.a * k_on));
                        rt.FillEllipse(&ell, brush);
                    }
                    let a = hov(*id);
                    if a > 0.003 {
                        brush.SetColor(&with_a(pal.hover, pal.hover.a * a));
                        rt.FillEllipse(&ell, brush);
                    }
                    let off = if *pending { pal.text2 } else { pal.text };
                    let fc = mix(off, pal.on_accent, k_on);
                    match wifi {
                        Some(bars) => {
                            brush.SetColor(&fc);
                            bar::draw_wifi(rt, brush, g, c.X, c.Y - d * 0.06, s * d / (34.0 * s), *bars, fc);
                        }
                        None => glyph(*ch, r, d * 0.46, fc),
                    }
                    rt.SetTransform(&tf);
                }
                El::Switch { r, on, id, pending } => {
                    let h = r.bottom - r.top;
                    let f = fx(*id);
                    // The knob travels on a spring (a small overshoot as it lands); the track
                    // colour follows. Held, the knob lifts into a clear Liquid Glass capsule.
                    let k = f.map(|f| f.on).unwrap_or(if *on { 1.0 } else { 0.0 });
                    let kc = k.clamp(0.0, 1.0);
                    let p = f.map(|f| f.press.clamp(0.0, 1.0)).unwrap_or(0.0);
                    brush.SetColor(&pal.track);
                    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, h / 2.0), brush);
                    if kc > 0.001 {
                        let acc = if *pending { with_a(pal.accent, 0.5) } else { pal.accent };
                        brush.SetColor(&with_a(acc, acc.a * kc));
                        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, h / 2.0), brush);
                    }
                    let kr = h / 2.0 - 2.0 * s;
                    let cx = r.left + h / 2.0 + (r.right - r.left - h) * k.clamp(-0.06, 1.06);
                    let cy = r.top + h / 2.0;
                    let ry = kr * (1.0 + 0.22 * p);
                    let stretch = kr * 0.5 * p;
                    let (l, rr_) = if kc < 0.5 { (cx - ry, cx + ry + stretch) } else { (cx - ry - stretch, cx + ry) };
                    let knob = rr(l, cy - ry, rr_, cy + ry, ry);
                    brush.SetColor(&col(0.0, 0.0, 0.0, 0.12 + 0.08 * p));
                    rt.FillRoundedRectangle(&rr(l, cy - ry + (0.8 + 0.8 * p) * s, rr_, cy + ry + (0.8 + 0.8 * p) * s, ry), brush);
                    brush.SetColor(&col(1.0, 1.0, 1.0, if *pending { 0.8 } else { 1.0 } * (1.0 - 0.6 * p)));
                    rt.FillRoundedRectangle(&knob, brush);
                    if p > 0.01 {
                        glass_rim_capsule(rt, brush, knob, s, p);
                    }
                }
                El::Slider { r, v, ch, id, dim } => {
                    let h = r.bottom - r.top;
                    let f = fx(*id);
                    // The shown level glides to a new value (keys, media keys, another app);
                    // under the pointer it is the pointer.
                    let shown = v.map(|v| f.map(|f| f.val).unwrap_or(v));
                    let p = f.map(|f| f.press.clamp(0.0, 1.0)).unwrap_or(0.0);
                    // The fill ends at the knob's edge; as the knob lifts into glass it ends under
                    // the knob's centre instead (seen through the lens), continuously.
                    let edge = h / 2.0 * (1.0 - p);
                    let body = |shown: Option<f32>| {
                        brush.SetColor(&pal.track);
                        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, h / 2.0), brush);
                        let mut gc = pal.text2;
                        if let Some(v) = shown {
                            // Same geometry as knob_x / value_at (input matches the drawing).
                            let fw = knob_x(r, v) + edge - r.left;
                            brush.SetColor(&if *dim { with_a(pal.fill, pal.fill.a * 0.4) } else { pal.fill });
                            rt.FillRoundedRectangle(&rr(r.left, r.top, r.left + fw, r.bottom, h / 2.0), brush);
                            if !*dim {
                                gc = pal.on_fill;
                            }
                        }
                        glyph(*ch, &rf(r.left, r.top, r.left + h, r.bottom), h * 0.56, gc);
                    };
                    body(shown);
                    if let Some(v) = shown {
                        let kx = knob_x(r, v);
                        let cy = r.top + h / 2.0;
                        // Small knob at the end of the fill (macOS style)...
                        brush.SetColor(&col(0.0, 0.0, 0.0, 0.10 * (1.0 - p)));
                        rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(kx, cy), radiusX: h / 2.0 - 0.5, radiusY: h / 2.0 - 0.5 }, brush, 1.0, None);
                        // ...that lifts into a Liquid Glass lens while it is dragged: wider and
                        // taller than the track, magnifying the fill edge under it.
                        if p > 0.01 {
                            let (hw, hh) = (h / 2.0 * (1.0 + 0.75 * p), h / 2.0 * (1.0 + 0.32 * p));
                            let lens = rr(kx - hw, cy - hh, kx + hw, cy + hh, hh);
                            brush.SetColor(&col(0.0, 0.0, 0.0, 0.16 * p));
                            rt.FillRoundedRectangle(&rr(kx - hw, cy - hh + 1.5 * s, kx + hw, cy + hh + 2.0 * s, hh), brush);
                            if let Some(geom) = g.rounded(lens.rect, hh) {
                                with_clip(rt, &geom, || {
                                    rt.SetTransform(&scaled_at(&tf, 1.0 + 0.22 * p, kx, cy));
                                    // What is behind the lens, magnified: the track, and the
                                    // fill edge running through its middle.
                                    body(shown);
                                    rt.SetTransform(&tf);
                                    brush.SetColor(&col(1.0, 1.0, 1.0, if pal.dark { 0.08 } else { 0.16 } * p));
                                    rt.FillRoundedRectangle(&lens, brush);
                                    // Refraction darkens the rim band a little (thicker glass).
                                    brush.SetColor(&col(0.0, 0.0, 0.0, 0.10 * p));
                                    let i = 1.6 * s;
                                    rt.DrawRoundedRectangle(&rr(lens.rect.left + i, lens.rect.top + i, lens.rect.right - i, lens.rect.bottom - i, (hh - i).max(0.0)), brush, 2.4 * s, None);
                                });
                            }
                            glass_rim_capsule(rt, brush, lens, s, p);
                        }
                    }
                }
                El::Seg { r, labels, sel, id } => {
                    let h = r.bottom - r.top;
                    brush.SetColor(&pal.track);
                    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, h / 2.0), brush);
                    let sw = (r.right - r.left) / 3.0;
                    if let Some(i) = sel {
                        // The selection slides to the new segment.
                        let at = fx(*id).map(|f| f.val).filter(|v| *v >= 0.0).unwrap_or(*i as f32);
                        let l = r.left + sw * at + 2.0 * s;
                        let sr = rr(l, r.top + 2.0 * s, l + sw - 4.0 * s, r.bottom - 2.0 * s, (h - 4.0 * s) / 2.0);
                        brush.SetColor(&col(0.0, 0.0, 0.0, 0.10));
                        rt.FillRoundedRectangle(&rr(sr.rect.left, sr.rect.top + 1.0 * s, sr.rect.right, sr.rect.bottom + 1.0 * s, sr.radiusX), brush);
                        brush.SetColor(&if pal.dark { col(1.0, 1.0, 1.0, 0.26) } else { col(1.0, 1.0, 1.0, 1.0) });
                        rt.FillRoundedRectangle(&sr, brush);
                    }
                    if let Some(fmt) = self.font(Font::Small, Align::Center) {
                        brush.SetColor(&pal.text);
                        for (k, t) in labels.iter().enumerate() {
                            let v: Vec<u16> = t.encode_utf16().collect();
                            let l = r.left + sw * k as f32;
                            rt.DrawText(&v, fmt, &rf(l, r.top, l + sw, r.bottom), brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                        }
                    }
                }
                El::Sep(l, r, y) => {
                    brush.SetColor(&pal.separator);
                    let y = y.round() + 0.5;
                    rt.DrawLine(pt(*l, y), pt(*r, y), brush, 1.0, None);
                }
                El::Day { r, n, today, mark, dim } => {
                    let c = pt((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0 - 1.0 * s);
                    let rad = ((r.right - r.left).min(r.bottom - r.top) / 2.0 - 2.5 * s).max(4.0);
                    if *today {
                        brush.SetColor(if pal.hc { &pal.accent } else { &pal.red });
                        rt.FillEllipse(&D2D1_ELLIPSE { point: c, radiusX: rad, radiusY: rad }, brush);
                    }
                    let tc = if *today {
                        pal.on_accent
                    } else if *dim {
                        pal.text3
                    } else {
                        pal.text
                    };
                    let f = if *today { Font::BodyBold } else { Font::Body };
                    if let Some(fmt) = self.font(f, Align::Center) {
                        brush.SetColor(&tc);
                        let v: Vec<u16> = n.to_string().encode_utf16().collect();
                        let tr = rf(r.left, c.Y - rad, r.right, c.Y + rad);
                        rt.DrawText(&v, fmt, &tr, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                    }
                    if *mark {
                        let dr = 2.2 * s;
                        brush.SetColor(&if *today { pal.on_accent } else { pal.orange });
                        rt.FillEllipse(&D2D1_ELLIPSE { point: pt(c.X, c.Y + rad - 3.0 * s), radiusX: dr, radiusY: dr }, brush);
                    }
                }
                El::Battery { r, pct, power } => {
                    let cy = (r.top + r.bottom) / 2.0;
                    bar::draw_battery(rt, brush, r.left, cy, s, *pct, *power, pal.text, true, pal.green, pal.red);
                }
                El::Spinner { r, t0 } => {
                    // 12 round-capped spokes; the newest is darkest and moves clockwise.
                    let c = pt((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
                    let rad = (r.bottom - r.top) / 2.0;
                    let step = (t0.elapsed().as_millis() / BT_SPIN_STEP_MS % 12) as i32;
                    for i in 0..12 {
                        let a = i as f32 * std::f32::consts::PI / 6.0 - std::f32::consts::FRAC_PI_2;
                        let age = (step - i).rem_euclid(12) as f32;
                        brush.SetColor(&with_a(pal.text, pal.text.a * (1.0 - age / 12.0 * 0.8)));
                        let (ca, sa) = (a.cos(), a.sin());
                        rt.DrawLine(pt(c.X + ca * rad * 0.48, c.Y + sa * rad * 0.48), pt(c.X + ca * (rad - 1.0 * s), c.Y + sa * (rad - 1.0 * s)), brush, 1.6 * s, &g.round);
                    }
                }
                El::Button { r, t, style, id } => {
                    let h = r.bottom - r.top;
                    let field = matches!(style, Btn::Field { .. });
                    let rad = if field { 7.0 * s } else { h / 2.0 };
                    let shape = rr(r.left, r.top, r.right, r.bottom, rad);
                    if !field {
                        pushed(r, 0.035 * press(*id));
                    }
                    let fill = match style {
                        Btn::Prominent => pal.accent,
                        Btn::Field { .. } => pal.track,
                        _ => pal.control,
                    };
                    brush.SetColor(&fill);
                    rt.FillRoundedRectangle(&shape, brush);
                    if field {
                        // Focused field: the accent ring (it takes the keys while it is shown).
                        brush.SetColor(&with_a(pal.accent, 0.85));
                        rt.DrawRoundedRectangle(&rr(r.left - 1.0 * s, r.top - 1.0 * s, r.right + 1.0 * s, r.bottom + 1.0 * s, rad + 1.0 * s), brush, 2.0 * s, None);
                    } else if hov(*id) > 0.003 {
                        brush.SetColor(&with_a(pal.hover, pal.hover.a * hov(*id)));
                        rt.FillRoundedRectangle(&shape, brush);
                    }
                    let tc = match style {
                        Btn::Prominent => pal.on_accent,
                        Btn::Destructive => pal.red,
                        Btn::Disabled => pal.text3,
                        Btn::Field { empty: true } => pal.text3,
                        _ => pal.text,
                    };
                    let (a, tr) = if field { (Align::Left, rf(r.left + 10.0 * s, r.top, r.right - 10.0 * s, r.bottom)) } else { (Align::Center, *r) };
                    if let Some(fmt) = self.font(Font::Body, a) {
                        brush.SetColor(&tc);
                        // A PIN reads better spaced out.
                        let shown: String = if field && !matches!(style, Btn::Field { empty: true }) { t.chars().map(|c| c.to_string()).collect::<Vec<_>>().join("\u{2009}") } else { t.clone() };
                        let v: Vec<u16> = shown.encode_utf16().collect();
                        rt.DrawText(&v, fmt, &tr, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                        if field {
                            let x = tr.left + if matches!(style, Btn::Field { empty: true }) { 0.0 } else { g.measure(fmt, &shown) + 1.0 * s };
                            brush.SetColor(&pal.accent);
                            rt.DrawLine(pt(x, r.top + 6.0 * s), pt(x, r.bottom - 6.0 * s), brush, 1.5 * s, None);
                        }
                    }
                    rt.SetTransform(&tf);
                }
                El::Wifi(w) => self.draw_wifi_el(g, rt, brush, pal, w, live),
            }
        }
        // Keyboard focus ring (HIG: full keyboard access, a visible focus).
        if !live {
            return;
        }
        // (The Wi‑Fi sheet draws its own rings, following each control's corners.)
        if let Some((r, _)) = self.kbd_focus.filter(|f| !wifi::owns(*f)).and_then(|f| els.iter().filter_map(|e| e.rect_id()).find(|(_, id)| *id == f)) {
            let m = 2.5 * s;
            let rad = ((r.bottom - r.top) / 2.0).min(12.0 * s) + m;
            brush.SetColor(&with_a(pal.accent, 0.9));
            rt.DrawRoundedRectangle(&rr(r.left - m, r.top - m, r.right + m, r.bottom + m, rad), brush, 2.0 * s, None);
        }
    }
}

/// Run `f` inside a layer: an optional clip geometry and a group opacity (1.0 and no clip =
/// no layer at all). The world transform is reset first, so the clip is in surface pixels.
unsafe fn with_layer(rt: &ID2D1RenderTarget, clip: Option<&ID2D1Geometry>, opacity: f32, f: impl FnOnce()) {
    rt.SetTransform(&Matrix3x2::identity());
    if clip.is_none() && opacity >= 0.999 {
        f();
        return;
    }
    if opacity <= 0.001 {
        return;
    }
    let params = D2D1_LAYER_PARAMETERS {
        contentBounds: rf(-1e6, -1e6, 1e6, 1e6),
        geometricMask: std::mem::ManuallyDrop::new(clip.cloned()),
        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: Matrix3x2::identity(),
        opacity,
        opacityBrush: std::mem::ManuallyDrop::new(None),
        layerOptions: D2D1_LAYER_OPTIONS_NONE,
    };
    rt.PushLayer(&params, None);
    f();
    rt.PopLayer();
    rt.SetTransform(&Matrix3x2::identity());
    // The layer parameters hold a reference to the clip: release it.
    let _ = std::mem::ManuallyDrop::into_inner(params.geometricMask);
}

// ---------------------------------------------------------------- off-screen check (--cc-render)

/// `aroot --cc-render <dir>`: render the Control Center (the module grid and every detail
/// view, light and dark, with sample data and with what this PC really has) to PNGs, without
/// creating a window, touching the taskbar or changing any setting. Returns a text report
/// (including the read-only device probe).
pub fn render_cc_shots(dir: &std::path::Path) -> String {
    let mut log = String::new();
    if let Err(e) = std::fs::create_dir_all(dir) {
        return format!("cannot create {}: {e}\n", dir.display());
    }
    let g = match Gfx::new() {
        Ok(g) => g,
        Err(e) => return format!("Direct2D failed: {e}\n"),
    };
    let probe = devices::probe();
    log.push_str("---- probe (read-only)\n");
    log.push_str(&probe.log);
    // Nearby devices need a Bluetooth inquiry (10 s, nothing is paired or connected): only on
    // request, since an inquiry can make Bluetooth audio stutter for a moment.
    let near = if std::env::var("AROOT_BT_SCAN").is_ok_and(|v| v == "1") {
        let (list, l) = btpair::probe(10_000);
        log.push_str(&l);
        list
    } else {
        None
    };
    log.push_str("---- renders\n");
    let views = [
        (CcView::Main, "main"),
        (CcView::Wifi, "wifi"),
        (CcView::Bluetooth, "bluetooth"),
        (CcView::Hotspot, "hotspot"),
        (CcView::Focus, "focus"),
        (CcView::Display, "display"),
        (CcView::Sound, "sound"),
        (CcView::Mirror, "mirror"),
    ];
    log.push_str("---- display probe (read-only)\n");
    log.push_str(&display::probe());
    for dark in [false, true] {
        let pal = Palette::new(dark, 0.5, crate::config::Accent::Blue);
        let theme = if dark { "dark" } else { "light" };
        for (v, name) in views {
            let Ok(mut p) = Panel::offscreen(&g, dark) else { continue };
            p.sample(dark);
            p.shot(&g, &pal, v, 1.5, &dir.join(format!("cc-{name}-{theme}.png")), &mut log);
        }
        // Edge states: nothing playing / Bluetooth off / switch failures.
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.sample(dark);
            p.media = None;
            p.bt = Some(false);
            p.hotspot = Some(Hotspot { supported: false, note: "Connect to the internet to share it".into(), ..Default::default() });
            p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-main-idle-{theme}.png")), &mut log);
            p.shot(&g, &pal, CcView::Bluetooth, 1.5, &dir.join(format!("cc-bluetooth-off-{theme}.png")), &mut log);
            p.shot(&g, &pal, CcView::Hotspot, 1.5, &dir.join(format!("cc-hotspot-unavailable-{theme}.png")), &mut log);
        }
        // Display / Screen Mirroring edge states: Night Shift off, no HDR, one display, a mode
        // switch in flight, Night light unreadable.
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.sample(dark);
            p.disp.night = Some(NightLight { on: false, schedule: None });
            p.disp.displays = Some(Displays { mode: Some(Mode::BuiltIn), count: 1, internal: true, hdr: None });
            p.disp.sinks = Some(Some(Vec::new()));
            p.shot(&g, &pal, CcView::Display, 1.5, &dir.join(format!("cc-display-off-{theme}.png")), &mut log);
            p.shot(&g, &pal, CcView::Mirror, 1.5, &dir.join(format!("cc-mirror-single-{theme}.png")), &mut log);
            p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-main-single-{theme}.png")), &mut log);
            p.disp.night = None;
            p.disp.displays = Some(Displays { mode: Some(Mode::Extend), count: 2, internal: false, hdr: None });
            p.disp.mode_pending = Some(Mode::Mirror);
            p.disp.sinks = None;
            p.shot(&g, &pal, CcView::Display, 1.5, &dir.join(format!("cc-display-nolink-{theme}.png")), &mut log);
            p.shot(&g, &pal, CcView::Mirror, 1.5, &dir.join(format!("cc-mirror-pending-{theme}.png")), &mut log);
        }
        // Bluetooth: discovery, the pairing sheets, a failure, device actions, the forget confirm.
        let bt_states = ["scanning", "nearby", "pinmatch", "displaypin", "pin", "failed", "actions", "actions-audio", "forget", "empty"];
        for (k, name) in bt_states.iter().enumerate() {
            if let Ok(mut p) = Panel::offscreen(&g, dark) {
                p.sample(dark);
                p.bt_sample(k);
                p.shot(&g, &pal, CcView::Bluetooth, 1.5, &dir.join(format!("cc-bt-{name}-{theme}.png")), &mut log);
            }
        }
        // Halfway through the grid -> Bluetooth transition (height + cross-fade + slide).
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.sample(dark);
            p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-anim-0-{theme}.png")), &mut log);
            let (prev, old_h) = (p.els.clone(), p.h);
            p.view = CcView::Bluetooth;
            p.relayout(&g, &pal);
            let t0 = Instant::now().checked_sub(std::time::Duration::from_millis(60)).unwrap_or_else(Instant::now);
            p.xfade = Some((t0, prev, 1.0));
            p.hanim = Some((t0, old_h));
            p.place();
            p.render(&g, &pal);
            let path = dir.join(format!("cc-anim-mid-{theme}.png"));
            match p.surf.save_png(&path) {
                Ok(()) => log.push_str(&format!("{}\n", path.display())),
                Err(e) => log.push_str(&format!("{}: {e}\n", path.display())),
            }
        }
        // Micro-animations: the opening bloom, a held slider (glass lens), a held switch knob,
        // a pressed + hovered module button.
        let save = |p: &Panel, name: &str, log: &mut String| {
            let path = dir.join(format!("cc-{name}-{theme}.png"));
            match p.surf.save_png(&path) {
                Ok(()) => log.push_str(&format!("{}\n", path.display())),
                Err(e) => log.push_str(&format!("{}: {e}\n", path.display())),
            }
        };
        for b in [0.3f32, 0.75] {
            if let Ok(mut p) = Panel::offscreen(&g, dark) {
                p.sample(dark);
                p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-bloom-base-{theme}.png")), &mut log);
                let mut sp = crate::ui::motion::Spring::at(b);
                sp.set(1.0);
                p.bloom = Some(sp);
                p.render(&g, &pal);
                save(&p, &format!("bloom-{}", (b * 100.0) as u32), &mut log);
            }
        }
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.sample(dark);
            p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-press-base-{theme}.png")), &mut log);
            p.drag = Some(A_VOL);
            p.pressed = Some(A_VOL);
            p.fx_step(0.0);
            p.render(&g, &pal);
            save(&p, "press-slider", &mut log);
            p.drag = None;
            p.pressed = Some(A_WIFI);
            p.hover = Some(A_WIFI);
            p.fx.clear();
            p.fx_step(0.0);
            p.render(&g, &pal);
            save(&p, "press-module", &mut log);
        }
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.sample(dark);
            p.shot(&g, &pal, CcView::Bluetooth, 1.5, &dir.join(format!("cc-press-base2-{theme}.png")), &mut log);
            let sw = p.els.iter().find_map(|e| match e {
                El::Switch { id, .. } => Some(*id),
                _ => None,
            });
            if let Some(id) = sw {
                p.pressed = Some(id);
                p.fx_step(0.0);
                p.render(&g, &pal);
                save(&p, "press-switch", &mut log);
            }
        }
        // This PC's real devices (read-only probe), at 100 % scale.
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.sample(dark);
            p.bt_list_ok = Some(probe.bt.is_some());
            p.bt_devs = probe.bt.clone().unwrap_or_default();
            p.bt_ops.clear();
            p.bt_failed = None;
            p.bt_scan = None;
            p.bt_near = near.clone().unwrap_or_default();
            p.outputs = probe.outputs.clone();
            p.hotspot = Some(probe.hotspot.clone());
            p.focus = probe.focus;
            for (v, name) in [(CcView::Main, "main"), (CcView::Bluetooth, "bluetooth"), (CcView::Sound, "sound"), (CcView::Hotspot, "hotspot")] {
                p.shot(&g, &pal, v, 1.0, &dir.join(format!("cc-real-{name}-{theme}.png")), &mut log);
            }
        }
    }
    glyph_sheet(&g, &dir.join("cc-glyphs.png"), &mut log);
    log
}

impl Panel {
    /// Sample state for the off-screen renders.
    fn sample(&mut self, dark: bool) {
        let net = |ssid: &str, signal: u32, secure: bool, connected: bool| WifiNet {
            ssid: ssid.into(),
            raw: ssid.as_bytes().to_vec(),
            signal,
            secure,
            connected,
            profile: if connected { ssid.into() } else { String::new() },
            auth: if secure { 7 } else { 1 },
            cipher: if secure { 4 } else { 0 },
        };
        self.wifi = WifiState {
            present: true,
            radio_on: true,
            nets: vec![net("Home 5G", 92, true, true), net("LAPTOP-HOTSPOT 8128", 70, true, false), net("Warung Kopi Free WiFi", 45, false, false), net("IndiHome-7F21", 30, true, false)],
            scanning: false,
        };
        self.wifi_loaded = true;
        self.bt = Some(true);
        self.bt_loaded = true;
        self.bt_list_ok = Some(true);
        let dev = |id: &str, name: &str, connected: bool, kind: BtKind, audio: bool| BtDev { id: id.into(), name: name.into(), connected, kind, audio };
        self.bt_devs = vec![
            dev("a", "WH-1000XM4", true, BtKind::Headphones, true),
            dev("b", "MX Master 3S", true, BtKind::Mouse, false),
            dev("c", "Galaxy Buds2 Pro", false, BtKind::Headphones, true),
            dev("d", "JBL Flip 6", false, BtKind::Speaker, true),
            dev("e", "Keychron K2", false, BtKind::Keyboard, false),
        ];
        self.bt_ops = vec![("c".into(), true, Instant::now())];
        self.bt_failed = Some("d".into());
        let near = |id: &str, name: &str, kind: BtKind| Nearby { id: id.into(), name: name.into(), kind };
        self.bt_near = vec![
            near("n1", "Pixel 8 Pro", BtKind::Phone),
            near("n2", "Logitech K380", BtKind::Keyboard),
            near("n3", "Xbox Wireless Controller", BtKind::Gamepad),
            near("n4", "Soundcore Life Q30", BtKind::Headphones),
        ];
        self.bt_scan = Some(Instant::now());
        self.outputs = vec![
            AudioOut { id: "1".into(), name: "Speakers (Realtek(R) Audio)".into(), default: true, kind: OutKind::Speakers },
            AudioOut { id: "2".into(), name: "Headphones (WH-1000XM4)".into(), default: false, kind: OutKind::Headphones },
            AudioOut { id: "3".into(), name: "LG HDR WFHD (NVIDIA High Definition Audio)".into(), default: false, kind: OutKind::Display },
        ];
        self.outputs_loaded = true;
        self.hotspot = Some(Hotspot { supported: true, on: true, ssid: "LAPTOP-HOTSPOT 8128".into(), clients: 1, max: 8, note: String::new() });
        self.focus = Some(false);
        self.focus_loaded = true;
        self.dark = dark;
        self.vol = Some((0.62, false));
        self.bright = Bright::Value(0.7);
        self.disp.night = Some(NightLight { on: true, schedule: Some(display::Schedule { active: true, sunset: false, start: (21, 0), end: (7, 0), kelvin: None }) });
        self.disp.night_loaded = true;
        self.disp.displays = Some(Displays { mode: Some(Mode::Extend), count: 2, internal: true, hdr: Some(display::Hdr::sample(false, "LG HDR WFHD")) });
        self.disp.sinks = Some(Some(vec!["Living Room TV".into(), "Meeting Room Display".into()]));
        // A soft two-colour gradient as stand-in artwork.
        let n = 96u32;
        let mut px = Vec::with_capacity((n * n * 4) as usize);
        for y in 0..n {
            for x in 0..n {
                let t = (x + y) as f32 / (2 * n) as f32;
                let (r, g, b) = (0.95 - 0.5 * t, 0.35 + 0.2 * t, 0.45 + 0.45 * t);
                px.extend_from_slice(&[(b * 255.0) as u8, (g * 255.0) as u8, (r * 255.0) as u8, 255]);
            }
        }
        self.media = Some(MediaInfo {
            title: "Blinding Lights".into(),
            artist: "The Weeknd".into(),
            app: "Spotify".into(),
            playing: true,
            art: Some(devices::Art { size: n, px: std::sync::Arc::new(px) }),
        });
        self.media_loaded = true;
    }

    /// Bluetooth states for the off-screen renders (on top of `sample`), by index into the
    /// `bt_states` names in `render_cc_shots`.
    fn bt_sample(&mut self, k: usize) {
        // Quieter paired list, so each shot shows one thing.
        self.bt_ops.clear();
        self.bt_failed = None;
        let pair = |id: &str, name: &str, kind: BtKind, step: PairStep| Some(BtPair { seq: 1, id: id.into(), name: name.into(), kind, step });
        // Discovery pauses while pairing (a failed attempt lets it run again).
        if (1..=4).contains(&k) {
            self.bt_scan = None;
        }
        match k {
            // Just opened: searching, nothing found yet.
            0 => self.bt_near.clear(),
            // Devices found, one of them pairing, a keyboard that is off was clicked.
            1 => {
                self.bt_pair = pair("n2", "Logitech K380", BtKind::Keyboard, PairStep::Working);
                self.bt_hint = Some("e".into());
            }
            2 => self.bt_pair = pair("n1", "Pixel 8 Pro", BtKind::Phone, PairStep::Confirm("482913".into())),
            3 => self.bt_pair = pair("n2", "Logitech K380", BtKind::Keyboard, PairStep::Display("530216".into())),
            4 => self.bt_pair = pair("n4", "Soundcore Life Q30", BtKind::Headphones, PairStep::Pin("12".into())),
            5 => self.bt_pair = pair("n3", "Xbox Wireless Controller", BtKind::Gamepad, PairStep::Failed(Fail::NotReady)),
            6 => self.bt_sheet = Some(("b".into(), BtSheet::Actions)),
            7 => self.bt_sheet = Some(("a".into(), BtSheet::Actions)),
            8 => self.bt_sheet = Some(("a".into(), BtSheet::Forget)),
            // Searching for a while, nothing nearby, no paired devices.
            _ => {
                self.bt_near.clear();
                self.bt_devs.clear();
                self.bt_scan = Instant::now().checked_sub(std::time::Duration::from_secs(12));
            }
        }
    }

    fn shot(&mut self, g: &Gfx, pal: &Palette, v: CcView, s: f32, path: &std::path::Path, log: &mut String) {
        self.kind = Some(PanelKind::Control);
        self.view = v;
        self.s = s;
        self.mon = RECT { left: 0, top: 0, right: 4000, bottom: 3000 };
        self.anchor_right = 3000;
        self.top = 40;
        // A plain "wallpaper" behind the glass (the live panel blurs the real one).
        self.shot_bg = Some(if pal.dark { col(0.11, 0.13, 0.19, 1.0) } else { col(0.66, 0.74, 0.84, 1.0) });
        // The DWM face simulated over it (PNG only).
        set_sim_backdrop(self.shot_bg);
        self.relayout(g, pal);
        if std::env::var("AROOT_BENCH").is_ok_and(|v| v == "1") {
            // Cost of one full re-render (what every animation frame of this view pays).
            // The live path: no simulated backdrop (that is for PNGs only).
            set_sim_backdrop(None);
            let n = 60;
            let mut out = Vec::new();
            for cache in [false, true] {
                crate::ui::gfx::set_chrome_cache(cache);
                self.render(g, pal);
                let t0 = std::time::Instant::now();
                for _ in 0..n {
                    self.render(g, pal);
                }
                out.push(t0.elapsed().as_secs_f64() * 1000.0 / n as f64);
                if std::env::var("AROOT_BENCH_PNG").is_ok() {
                    let _ = self.surf.save_png(&path.with_extension(if cache { "cached.png" } else { "direct.png" }));
                }
            }
            log.push_str(&format!("bench {:?}: {:.2} ms direct, {:.2} ms cached ({}x{} px)\n", v, out[0], out[1], self.surf.w, self.surf.h));
            set_sim_backdrop(self.shot_bg);
            self.render(g, pal);
        }
        match self.surf.save_png(path) {
            Ok(()) => log.push_str(&format!("{} ({}x{} px)\n", path.display(), self.surf.w, self.surf.h)),
            Err(e) => log.push_str(&format!("{}: {e}\n", path.display())),
        }
    }
}

/// Candidate Segoe Fluent / MDL2 glyphs with their code points (to pick icons by eye).
fn glyph_sheet(g: &Gfx, path: &std::path::Path, log: &mut String) {
    let cps: [u32; 40] = [
        0xE701, 0xE702, 0xE704, 0xE708, 0xE793, 0xE706, 0xF08C, 0xE7E8, 0xE771, 0xEF1F, 0xEC15, 0xE95A, 0xE8AF, 0xF57E, 0xE7F4, 0xE7F5, 0xE7F6, 0xE765, 0xE92E, 0xE962,
        0xE7FC, 0xE8EA, 0xE7F8, 0xE977, 0xE916, 0xE73E, 0xEC4F, 0xE8D6, 0xE90B, 0xE189, 0xE76C, 0xE76B, 0xE8A7, 0xE713, 0xEA8F, 0xE823, 0xE767, 0xE74F, 0xE995, 0xE15D,
    ];
    let Ok(surf) = Surface::new(g, 800, 360) else { return };
    let (Ok(icon), Ok(label)) = (g.icon_format(28.0), g.text_format(12.0, DWRITE_FONT_WEIGHT_NORMAL)) else { return };
    unsafe {
        let _ = label.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let rt: &ID2D1RenderTarget = &surf.rt;
        rt.BeginDraw();
        rt.Clear(Some(&col(1.0, 1.0, 1.0, 1.0)));
        if let Ok(b) = rt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, 1.0), None) {
            for (i, cp) in cps.iter().enumerate() {
                let (x, y) = ((i % 10) as f32 * 80.0, (i / 10) as f32 * 90.0);
                let mut buf = [0u16; 2];
                if let Some(ch) = char::from_u32(*cp) {
                    rt.DrawText(ch.encode_utf16(&mut buf), &icon, &rf(x, y + 8.0, x + 80.0, y + 56.0), &b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
                let t: Vec<u16> = format!("{cp:X}").encode_utf16().collect();
                rt.DrawText(&t, &label, &rf(x, y + 58.0, x + 80.0, y + 78.0), &b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        }
        let _ = rt.EndDraw(None, None);
    }
    match surf.save_png(path) {
        Ok(()) => log.push_str(&format!("{}\n", path.display())),
        Err(e) => log.push_str(&format!("{}: {e}\n", path.display())),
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
