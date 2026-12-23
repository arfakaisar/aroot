//! App state, window procedure, message loop + animation pacing, and every event source.
//!
//! Event sources (no polling):
//!  - RegisterShellHookWindow  -> window created/destroyed/flashing
//!  - SetWinEventHook OUT-OF-CONTEXT -> foreground changed, window cloaked/uncloaked
//!    (out-of-context = NO DLL is loaded into other processes)
//!  - AppBar ABN_FULLSCREENAPP -> a fullscreen app/game is running
//!  - Smart dock: LOCATIONCHANGE hooked for the FOREGROUND process only (re-targeted on every
//!    focus change) + MINIMIZESTART/END -> slide away / genie, no polling
//!  - Power setting notification -> battery; NotifyNetworkConnectivityHintChange -> network
//!  - Clock timer: once per minute.
//!
//! Animation: high-resolution waitable timer synced to the refresh rate, ONLY while something moves.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::Networking::WinSock::NL_NETWORK_CONNECTIVITY_HINT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::*;
use windows::Win32::System::Shutdown::*;
use windows::Win32::System::SystemServices::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::ui::backdrop::{self, Backdrop, GlassHost};
use crate::ui::appmenus::{self, Role};
use crate::ui::bar::{Bar, Seg};
use crate::config::{Config, DockDisplay, DockMode, Theme};
use crate::ui::dock::{Dock, Kind, Launch, RunWin};
use crate::ui::genie::Genie;
use crate::ui::preview::{self, Preview};
use crate::system::flyout::{self, Flyouts};
use crate::ui::gfx::{Gfx, Palette};
use crate::ui::icons;
use crate::ui::menu::{Mark, Menu, MenuEvent, MenuItem, Popup, Which};
use crate::ui::panel::{Ext, Panel, PanelKind};
use crate::system::shell;
use crate::system::sysinfo::{self, ProcCache};
use crate::util::log;

mod aim;
mod badge_glue;
mod bar_drag;
mod bar_glue;
mod bar_reveal;
mod bar_tips;
mod bars;
mod blank;
mod center_glue;
mod commands;
mod decide;
mod desk_glue;
mod desktop_glue;
mod displays;
#[cfg(aroot_dev)]
mod dev;
mod dispatch;
mod dock_glue;
mod dock_visit;
mod drop;
mod flyouts;
mod game_mode;
mod genie_glue;
pub(crate) mod glass_glue;
mod hooks;
mod icon_watch;
mod jump_glue;
mod live_glue;
pub(crate) mod msgstats;
mod menus;
mod missed;
mod mission_glue;
mod notify_glue;
mod play_on;
mod player;
mod pour_glue;
pub use notify_glue::NOTIFY_TAKEOVER;
mod session;
mod settings_glue;
mod settings_preview;
mod shell_glue;
mod smart_dock;
mod stack_glue;
mod status_glue;
mod switcher_glue;
mod traffic_glue;
mod tray_glue;
mod unibody;
mod view;
mod welcome_glue;
mod winstyle_glue;

#[cfg(aroot_dev)]
pub use dev::render_menus;
#[cfg(aroot_dev)]
pub use bars::render_displays;
pub use hooks::ctrl_hwnd;
use bar_glue::panel_kind;
use commands::global_command;
use drop::{DockDrop, OpenWith};
use stack_glue::StackState;
use flyouts::visible_flyout_candidates;
use game_mode::covers_monitor;
use hooks::{addr_cb, loc_event, moving, net_cb, netif_cb, route_cb, win_event, CTRL_HWND, FILL_PENDING, GAME, LOC_PENDING, MIN_EVENT_TICK, MOVING, PLATES_PENDING, RESCAN_PENDING};
#[cfg(aroot_dev)]
use menus::{app_menu, window_menu};

const ROLE_DOCK_BG: isize = 1;
const ROLE_DOCK_FG: isize = 2;
const ROLE_BAR_BG: isize = 3;
const ROLE_BAR_FG: isize = 4;
const ROLE_MENU_BG: isize = 5;
const ROLE_MENU_FG: isize = 6;
const ROLE_PANEL_BG: isize = 7;
const ROLE_PANEL_FG: isize = 8;
const ROLE_GENIE: isize = 9;
const ROLE_GENIE_MATTE: isize = 12;
const ROLE_PREVIEW_BG: isize = 10;
const ROLE_PREVIEW_FG: isize = 11;
const ROLE_SUBMENU_BG: isize = 13;
/// The Settings window (a normal, activatable top-level window).
pub const ROLE_SETTINGS: isize = 15;
const ROLE_SUBMENU_FG: isize = 14;
/// The menu bar's travel copy and its hidden owner (see `Bar::travel_hwnd`).
const ROLE_BAR_TRAVEL: isize = 18;
/// Invisible trigger strip on another monitor's bottom edge (`dock_visit.rs`).
const ROLE_DOCK_EDGE: isize = 19;
/// Black cover of a second screen that is off while unused (`blank.rs`).
const ROLE_SCREEN_OFF: isize = 20;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_FOREGROUND: u32 = WM_APP + 1;
const WM_APP_RESCAN: u32 = WM_APP + 2;
const WM_APP_APPBAR: u32 = WM_APP + 3;
const WM_APP_NET: u32 = WM_APP + 4;
/// An interface, route or address changed: the link to the internet is read again.
const WM_APP_NETIF: u32 = WM_APP + 15;
/// The game window own fullscreen detection watches was hidden or cloaked (`hooks.rs`).
const WM_APP_FULLSCREEN: u32 = WM_APP + 150;
const WM_APP_FLYOUT: u32 = WM_APP + 5;
/// The foreground window moved/resized (coalesced: at most one in the queue).
const WM_APP_LOCATION: u32 = WM_APP + 6;
/// Traffic light plates (ADR-024): a top-level window was shown / hidden, or a plate's window
/// went (coalesced): the plates are synced a moment later.
const WM_APP_PLATES: u32 = WM_APP + 153;
/// wParam 1 = minimize started, 0 = restored; lParam = window.
const WM_APP_MINIMIZE: u32 = WM_APP + 7;
/// A window was dropped after a move/resize drag (lParam = window).
const WM_APP_MOVESIZE: u32 = WM_APP + 8;
/// A top-level window that reaches the menu bar was shown or hidden (coalesced).
const WM_APP_BARCHECK: u32 = WM_APP + 9;
/// The virtual-desktop switcher appeared (wParam 1) or went away (0).
const WM_APP_VDSWITCH: u32 = WM_APP + 90;
/// Liquid Glass lost its GPU device (posted from `liquid`): restart it and recover the glass.
pub const WM_APP_LIQUID_LOST: u32 = WM_APP + 91;
/// Small glass turned light or dark with what is behind it (`GlassHost::set_adaptive`):
/// wParam 1 = dark, lParam = the glass window.
pub const WM_APP_GLASS_TONE: u32 = WM_APP + 240;
pub const WM_APP_QUIT: u32 = WM_APP + 10;
/// wParam: 0 = battery, 1 = Wi-Fi, 2 = Control Center, 3 = Calendar, anything else = close.
pub const WM_APP_PANEL: u32 = WM_APP + 11;
/// `aroot --menu`: wParam = which menu, lParam = 1 + row whose submenu to open (0 = none).
pub const WM_APP_MENU: u32 = WM_APP + 12;
/// `aroot --tray-list / --tray-click / --menu-test` (see main.rs). Results go to the log.
pub const WM_APP_TEST: u32 = WM_APP + 13;
/// `aroot --screenshot`: the screen with the liquid glass on it -> shots\screen.png.
pub const WM_APP_SHOT: u32 = WM_APP + 14;
/// Results from the panel workers / system callbacks are waiting (`controls::take_results`).
const WM_APP_PANEL_ASYNC: u32 = crate::system::controls::WM_APP_PANEL_ASYNC;
/// The status panel couldn't be activated: watch for outside clicks / focus changes while open.
const TIMER_PANEL_WATCH: usize = 40;
/// Traffic light plates: sync once a burst of window events settled (one shot).
const TIMER_PLATES: usize = 41;

const TIMER_RESCAN: usize = 2;
const TIMER_RESCAN_LATE: usize = 3;
const TIMER_CLOCK: usize = 4;
const TIMER_GAME1: usize = 5;
const TIMER_GAME2: usize = 6;
const TIMER_RELAYOUT: usize = 7;
const TIMER_KEYS: usize = 8;
const TIMER_PANEL_LOAD: usize = 9;
const TIMER_PANEL_REFRESH: usize = 10;
const TIMER_PANEL_BRIGHT: usize = 11;
const TIMER_FLYOUT: usize = 12;
const TIMER_REVEAL: usize = 13;
const TIMER_CONCEAL: usize = 14;
const TIMER_PREVIEW: usize = 15;
const TIMER_PREVIEW_HIDE: usize = 16;
/// Drop the genie's GPU device a while after the last animation (the driver keeps ~90 MB).
const TIMER_GPU_IDLE: usize = 18;
/// `aroot --menu ... --peek`: close the peeked menu again.
const TIMER_MENU_PEEK: usize = 19;
/// Unibody menu bar: look at a window that just met the bar again while it repaints.
const TIMER_FILL: usize = 21;
const TIMER_FILL2: usize = 22;
const TIMER_FILL3: usize = 23;
const TIMER_FILL_CHECK: usize = 24;
/// A window dropped under the menu bar: look again once Windows' own snap has settled.
const TIMER_MOVE_END: usize = 25;
/// While the desktop switcher is up: ends the reveal if its HIDE event never comes.
const TIMER_VDSWITCH: usize = 26;
/// Location changes come faster than frames: the pass after a recent one waits for this.
const TIMER_LOCATION: usize = 27;
/// config.ini is written once a burst of changes (a slider, a drag of pins) has settled.
const TIMER_SAVE: usize = 28;
/// The pointer rests on another monitor's trigger strip: the Dock comes over.
const TIMER_VISIT: usize = 29;
/// The Dock moved to another display (`dock_mode=always`): its reserved room follows.
const TIMER_DOCK_ROOM: usize = 31;
/// The pointer crosses other icons on its way to the open preview card (`aim.rs`).
const TIMER_AIM: usize = 340;
/// Network interfaces settled after a change: read the internet link again.
const TIMER_NETIF: usize = 30;
/// A game on another display than the chosen one, or gone: look again (`play_on.rs`).
const TIMER_PLAY_ON: usize = 32;
const SAVE_DELAY_MS: u32 = 500;

/// Keyboard access (HIG Ctrl+F2 / Ctrl+F3): Ctrl+Alt+F2 = menu bar, Ctrl+Alt+F3 = Dock.
/// `RegisterHotKey`, not a hook; unregistered while a game is in front.
const HOTKEY_MENUBAR: i32 = 0xA201;
const HOTKEY_DOCK: i32 = 0xA202;

/// Hover time on a running app before its window previews appear (ms).
const PREVIEW_DELAY_MS: u32 = 380;

// ---- menu commands
const CMD_LAUNCH: u32 = 1;
const CMD_TOGGLE_PIN: u32 = 2;
const CMD_CLOSE_ALL: u32 = 3;
const CMD_EMPTY_TRASH: u32 = 5;
const CMD_SHOW_IN_EXPLORER: u32 = 9;
const CMD_APP_ABOUT: u32 = 20;
const CMD_HIDE_APP: u32 = 21;
const CMD_HIDE_OTHERS: u32 = 22;
const CMD_SHOW_ALL: u32 = 23;
const CMD_QUIT_APP: u32 = 24;
const CMD_MINIMIZE: u32 = 25;
const CMD_ZOOM: u32 = 26;
const CMD_CLOSE_WINDOW: u32 = 27;
const CMD_MINIMIZE_ALL: u32 = 28;
const CMD_BRING_ALL: u32 = 29;
const CMD_LOGIN_ITEM: u32 = 30;
const CMD_SHOW_APP_WINDOWS: u32 = 31;
const CMD_HIDE_ITEM: u32 = 32;
const CMD_HIDE_OTHERS_ITEM: u32 = 33;
const CMD_CENTER: u32 = 34;
const CMD_TILE_LEFT: u32 = 35;
const CMD_TILE_RIGHT: u32 = 36;
const CMD_TILE_FILL: u32 = 37;
const CMD_TRAY_CLICK: u32 = 40;
const CMD_TRAY_PIN: u32 = 41;
const CMD_TRAY_SETTINGS: u32 = 42;
const CMD_TRAY_MENU: u32 = 43;
const CMD_DOCK_SETTINGS: u32 = 204;
const CMD_ADD_GAME: u32 = 230;
/// A choice in a System Settings pop-up button (data = its index).
const CMD_SETTINGS_PICK: u32 = 233;
const CMD_STACK_OPEN: u32 = 231;
const CMD_STACK_FOLDER: u32 = 232;
const CMD_RECENT: u32 = 120;
const CMD_RECENT_CLEAR: u32 = 121;
const CMD_ABOUT: u32 = 100;
const CMD_SETTINGS: u32 = 101;
const CMD_TASKMGR: u32 = 102;
const CMD_STORE: u32 = 103;
const CMD_SLEEP: u32 = 110;
const CMD_RESTART: u32 = 111;
const CMD_SHUTDOWN: u32 = 112;
const CMD_LOCK: u32 = 113;
const CMD_LOGOFF: u32 = 114;
/// aroot's Force Quit window (CMD_TASKMGR is its Alt alternate).
const CMD_FORCE_QUIT: u32 = 115;
const CMD_EDIT_CONFIG: u32 = 200;
const CMD_RELOAD: u32 = 201;
/// Open config.ini itself (Settings > Workflow > All aroot settings).
const CMD_EDIT_CONFIG_FILE: u32 = 205;
const CMD_ABOUT_AROOT: u32 = 206;
/// Show config.ini in File Explorer (the logo menu, when it couldn't be read).
const CMD_SHOW_CONFIG: u32 = 207;
const CMD_AUTOSTART: u32 = 202;
const CMD_WELCOME: u32 = 519;
const CMD_QUIT: u32 = 203;
const CMD_TOGGLE_SQUIRCLE: u32 = 210;
const CMD_TOGGLE_MAGNIFY: u32 = 211;
const CMD_GLASS_CLEAR: u32 = 212;
const CMD_GLASS_NORMAL: u32 = 213;
const CMD_GLASS_TINTED: u32 = 214;
const CMD_MODE_SMART: u32 = 215;
const CMD_MODE_ALWAYS: u32 = 216;
const CMD_MODE_AUTOHIDE: u32 = 217;
const CMD_TOGGLE_GENIE: u32 = 218;
const CMD_TOGGLE_PREVIEWS: u32 = 219;
const CMD_SCALE_EFFECT: u32 = 220;
const CMD_SHAPE_ORIGINAL: u32 = 221;
/// Window > Mission Control (ui/mission).
const CMD_MISSION: u32 = 245;
/// A recent document in a Dock menu (data = its index in `jump`).
const CMD_JUMP: u32 = 246;
const CMD_WIN_BASE: u32 = 1000;

/// Work that came in during game mode, done once when it ends (nothing runs while it lasts).
#[derive(Default)]
struct Pending {
    /// Windows came or went: the dock's window list.
    rescan: bool,
    /// Resolution, DPI or monitors changed (also a resume).
    display: bool,
    /// WM_SETTINGCHANGE / power change: appearance, accent, transparency, battery saver.
    look: bool,
    wallpaper: bool,
    /// Tray icons changed.
    tray: bool,
    /// The AppBars must be placed again (ABN_POSCHANGED).
    appbars: bool,
    /// Explorer restarted (TaskbarCreated): register the AppBars again.
    taskbar: bool,
    /// The `--ui-hide` time ran out.
    restore_ui: bool,
    /// Finished background loads (dock icons, liquid edge) to take in.
    icons: bool,
    lens: bool,
    /// Reload Aroot changed the Liquid Glass settings: start it with the new ones.
    liquid: bool,
    /// The network changed: the menu bar reads the link again once the game is gone.
    net: bool,
}

/// Where the front app's menus come from (ui/appmenus.rs).
#[derive(Clone, Copy, PartialEq, Default)]
enum MenuSrc {
    /// Unknown app (or a game: nothing of it is read).
    #[default]
    Fallback,
    /// This window's own Win32 menu bar.
    Mirror(HWND),
    Profile(appmenus::Profile),
}

/// The menu bar's view of the front app.
#[derive(Default)]
struct AppMenus {
    src: MenuSrc,
    /// Windows that Hide / Hide Others minimized: Show All brings back only these (macOS).
    hidden: Vec<HWND>,
}

#[derive(Clone)]
enum MenuCtx {
    Item(String),
    DockBg,
    Bar(Seg),
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static ANIM: Cell<bool> = const { Cell::new(false) };
    /// Frames were asked for since the last one was drawn (its "nothing moves" is out of date).
    static ASKED: Cell<bool> = const { Cell::new(false) };
    /// The message loop that runs the animation frames has started (`run`).
    static LOOP: Cell<bool> = const { Cell::new(false) };
    /// Pace frames to DWM compositions (vsync) instead of the timer (genie running).
    static VSYNC: Cell<bool> = const { Cell::new(false) };
    /// Animation frame period: refresh rate of the display the frames follow, capped by `max_fps`
    /// (the timer's pace when no compositor clock or vblank ticks).
    static PERIOD: Cell<Duration> = const { Cell::new(Duration::from_micros(8333)) };
    /// Compositor ticks per animation frame (1 = every refresh; 2 when `max_fps` is below the
    /// refresh rate: an even 1-in-2, never an uneven mix of 1 and 2).
    static DIVISOR: Cell<u32> = const { Cell::new(1) };
    /// Actions that must run outside the App borrow (e.g. confirmation dialogs).
    static DEFERRED: RefCell<Vec<Box<dyn FnOnce()>>> = RefCell::new(Vec::new());
}

fn defer(f: impl FnOnce() + 'static) {
    DEFERRED.with(|d| d.borrow_mut().push(Box::new(f)));
}

/// Files dragged over the dock (the current drag).
#[derive(Default)]
struct DropState {
    /// The dragged files (from DragEnter).
    files: Vec<String>,
    /// Modifier keys of that drag (MK_SHIFT / MK_CONTROL: move / copy into a folder).
    keys: u32,
    /// Where they were last (screen).
    at: Option<(i32, i32)>,
    /// Every dragged file can be pinned (an app, a shortcut or a folder): a gap takes them.
    pinnable: bool,
    /// What each dock item opens dropped files with (by item key).
    open: HashMap<String, Option<OpenWith>>,
    /// Is a folder on the same volume as the dragged files (by folder)?
    same_vol: HashMap<String, bool>,
}

/// Unibody menu bar: what met the bar at the last check, each window's colours from its last
/// sample (the frame they were taken at, one colour per column), and a window on its way to the
/// Dock (minimize started) that no longer counts.
#[derive(Default)]
struct FillState {
    sig: Vec<crate::ui::barfill::Span>,
    cache: HashMap<isize, (RECT, Vec<crate::ui::barfill::Rgba>)>,
    skip: isize,
    /// The window whose drag just ended (TIMER_MOVE_END checks it).
    move_end: isize,
}

/// Windows' desktop switcher on screen: its window and the 100 ms checks so far.
#[derive(Default)]
struct VdSwitch {
    on: bool,
    switcher: isize,
    ticks: u32,
}

/// Event sources registered with the system, undone in `cleanup`.
struct SysHooks {
    msg_shellhook: u32,
    msg_taskbar_created: u32,
    hooks: Vec<HWINEVENTHOOK>,
    power_notify: Vec<HPOWERNOTIFY>,
    net_handle: HANDLE,
    /// Interface, route and address change notifications (`CancelMibChangeNotify2`).
    netif_handles: Vec<HANDLE>,
    /// LOCATIONCHANGE hook for the foreground process: (hook, pid).
    loc_hook: Option<(HWINEVENTHOOK, u32)>,
}

pub struct App {
    gfx: Gfx,
    cfg: Config,
    mon: RECT,
    scale: f32,
    pal: Palette,
    dock: Dock,
    bar: Option<Bar>,
    /// The menu bars of the other displays (`menubar_displays = all`, ADR-028); empty with `main`.
    bars: Vec<bars::ExtraBar>,
    /// `with_bar` is running for this bar (0 = the main one): it is in place as `bar`.
    bar_at: Option<usize>,
    /// The bar of the display in use (None: a display without one), only with several bars.
    active_bar: Option<usize>,
    menu: Menu,
    /// Last click on a tray icon in the menu bar (a second one soon after = double click).
    bar_tray_click: Option<(u64, Instant)>,
    /// Recent Items shown by the last logo menu (menu data indexes into it).
    recent: Vec<String>,
    /// The Settings window while it is open.
    settings: Option<crate::ui::settings::Settings>,
    /// Exe names offered by Settings > Games > Add Running App… (menu data indexes into it).
    game_candidates: Vec<String>,
    /// Magnification to come back to when it is switched on again.
    last_mag: f32,
    /// Files being dragged over the dock.
    drop: DropState,
    /// Which dock paths are folders (stacks), looked up once when they joined the dock (on a
    /// worker, `sync_folders`): no disk access per click or per drag step.
    folders: HashMap<String, bool>,
    /// The open Dock stack and its icons.
    stack: StackState,
    /// What the shell says about icons and the Recycle Bin.
    icon_watch: icon_watch::IconWatch,
    /// The pointer's way to the open preview card.
    aim: aim::Aim,
    /// The Dock's picture sliding out where it was called away from (made on first use).
    ghost: Option<crate::ui::dock_ghost::DockGhost>,
    jump: jump_glue::Jump,
    /// Last launch from the dock (item key, when): a double click doesn't start a second copy.
    last_launch: Option<(String, Instant)>,
    /// The item menu was opened from the dock's keyboard focus (Esc goes back to it).
    dock_kbd_menu: Option<usize>,
    /// `--menu-test`: the next pick is only logged, not run.
    test_dry: bool,
    panel: Panel,
    panel_seg: Option<Seg>,
    bright_armed: bool,
    dock_was_moving: bool,
    fly: Flyouts,
    _backdrop: Option<Backdrop>,
    menu_ctx: Option<MenuCtx>,
    procs: ProcCache,
    game_mode: bool,
    abn_fullscreen: bool,
    /// The shell's fullscreen report as the menu bar and as the Dock got it: they may be on
    /// different displays, and one's "left" says nothing about the other's (`abn_fullscreen` = any).
    abn_by: [bool; 2],
    /// An app (not a game) is fullscreen on the dock's monitor: the menu bar is away and the
    /// Dock comes up over it from the bottom edge (macOS full screen). See `game_mode.rs`.
    full_app: Option<isize>,
    /// The menu bar over an app in full screen (ADR-032).
    reveal: bar_reveal::BarReveal,
    /// A status item or tray icon on its way to another place (Alt + drag).
    bar_drag: Option<bar_drag::BarDrag>,
    tips: bar_tips::BarTips,
    /// The menu bar's live capsule and the timer (ADR-046).
    live: live_glue::LiveState,
    /// The link to the internet (menu bar network icon, Ethernet row in the Wi‑Fi panel).
    link: Option<crate::system::netlink::Link>,
    /// During a game: the Dock visits another monitor (its rect and scale).
    dock_away: Option<(RECT, f32)>,
    /// The Dock's own display when that is not the menu bar's (`dock_display`, ADR-036).
    dock_own: Option<(RECT, f32)>,
    /// `dock_display=follow`: the display the Dock was last called to, by its id (kept while that
    /// one is unplugged). None = with the menu bar.
    dock_spot: Option<String>,
    /// The Dock slides away here and comes up on this display next.
    dock_goes: Option<RECT>,
    /// An app (not a game) is in full screen on `dock_own` (`full_app` is the menu bar's display).
    dock_full: Option<isize>,
    /// Trigger strips on the other monitors' bottom edges.
    edges: Vec<dock_visit::Edge>,
    /// The trigger strip the pointer rests on (TIMER_VISIT pending).
    visit_wait: Option<usize>,
    /// Monitors other than the primary: last use and the cover while off (`screen_off_min`).
    screens: Vec<blank::Screen>,
    /// The displays of the last layout (`displays.rs`).
    seen: displays::Seen,
    /// Work deferred while game mode lasts.
    pend: Pending,
    /// config.ini has changes not written yet (TIMER_SAVE).
    cfg_dirty: bool,
    /// The last step of a Settings slider drag, applied on the next frame (at most once a frame).
    pending_setting: Option<crate::ui::settings::Act>,
    /// The Settings pop-up button whose menu is open (its pick is `act.with_index(k)`).
    settings_popup: Option<crate::ui::settings::Act>,
    /// The menu bar extras (status items, extension) must be read again from the workflow.
    extras_dirty: bool,
    last_fg: HWND,
    pending_keys: Vec<u16>,
    /// Event sources registered with the system (hooks, notifications, window messages).
    sys: SysHooks,
    cleaned_up: bool,
    // ---- smart dock
    /// The active window overlaps the dock area (smart mode).
    cover: bool,
    /// Liquid edge: a window other than the foreground one lies under the dock (full scans on
    /// window events; the foreground window's own moves are checked alone).
    lens_others: bool,
    /// Unibody menu bar (ui/barfill.rs).
    fill: FillState,
    /// Windows' desktop switcher (the bar waits behind it).
    vd: VdSwitch,
    /// The user pulled the dock up from the bottom edge.
    revealed: bool,
    /// Last known on-screen rect of app windows (where a genie starts / lands).
    rects: HashMap<isize, (RECT, RECT)>,
    genie: Genie,
    preview: Preview,
    /// Dock item the pointer rests on, waiting for its previews.
    preview_wait: Option<String>,
    /// The glass between a popup and the Dock it pours out of (`pour_glue.rs`).
    pour: pour_glue::PourState,
    dock_bg_visible: bool,
    /// `--ui-hide N` is running: nothing shows the dock or bar (or reserves their space) until
    /// its timer ends.
    ui_hidden: bool,
    last_location: Option<Instant>,
    /// Foreground window and whether its exe is on the games list (see evaluate_game_mode).
    game_listed: Option<(isize, bool)>,
    /// apply_palette runs for one step of a Glass slider drag (see there).
    palette_drag: bool,
    /// Daily-workflow features (src/features).
    wf: crate::features::Workflow,
    /// The front app's menus (source, windows hidden by Hide).
    amenu: AppMenus,
}

// ---------------------------------------------------------------- window creation

/// Class of every aroot window.
pub const MAIN_CLASS: PCWSTR = w!("arootWnd");
/// Title of the control window (dock fg, receives WM_APP_*); `--quit` / `--panel` find it by
/// class + title, since the other aroot windows ignore those messages.
pub const CTRL_TITLE: PCWSTR = w!("aroot.control");
const CLASS: PCWSTR = MAIN_CLASS;

unsafe fn register_class() {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst.into(),
        hCursor: crate::ui::gfx::arrow_cursor(),
        hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
        lpszClassName: CLASS,
        ..Default::default()
    };
    RegisterClassExW(&wc);
}

unsafe fn create(ex: WINDOW_EX_STYLE, owner: Option<HWND>, role: isize, activatable: bool) -> Result<HWND> {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let mut ex = ex | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
    if !activatable {
        ex |= WS_EX_NOACTIVATE;
    }
    let hwnd = CreateWindowExW(ex, CLASS, w!("aroot"), WS_POPUP, 0, 0, 1, 1, owner, None, Some(hinst.into()), None)?;
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, role);
    shell::exclude_from_peek(hwnd);
    Ok(hwnd)
}

/// Where the menu bar and the Dock live: the primary, or the free display while a game fills
/// the primary (ADR-026).
fn home_monitor() -> (RECT, f32) {
    game_mode::stage_home().filter(|h| dock_visit::monitor_exists(h.0)).unwrap_or_else(primary_monitor)
}

fn primary_monitor() -> (RECT, f32) {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(hmon, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (mi.rcMonitor, dx as f32 / 96.0)
    }
}

fn want_dark(cfg: &Config) -> bool {
    match cfg.theme {
        Theme::Dark => true,
        Theme::Light => false,
        Theme::Auto => shell::system_dark_mode(),
    }
}

impl App {
    unsafe fn new() -> Result<App> {
        let cfg = Config::load();
        // A frame-rate trace session left by a crash (ADR-026): stopped (nothing without one).
        crate::system::perf::etw::stop_stale();
        // Traffic light plates (ADR-024): caption colours and hidden caption buttons a crashed
        // session left on other apps' windows go back before any plate is made.
        let n = crate::ui::traffic_plate::restore_marked();
        if n > 0 {
            log(&format!("traffic lights: {n} window(s) left marked by an earlier session put back"));
        }
        if cfg.eco_mode {
            shell::enable_eco_mode();
        }
        register_class();
        crate::ui::gfx::set_font(cfg.font_inter);
        let gfx = Gfx::new()?;
        let (mon, scale) = primary_monitor();
        crate::ui::appearance::set_motion_override(cfg.reduce_motion);
        let pal = Palette::new(want_dark(&cfg), cfg.glass_tint, cfg.accent);
        shell::set_menu_theme(pal.dark);
        backdrop::set_tint(cfg.glass_tint);
        crate::ui::liquid::set_prism(cfg.glass_prism);
        crate::ui::apptile::set_style(cfg.icon_style);
        crate::ui::apptile::set_uniform(cfg.squircle_icons);
        crate::ui::appearance::set_highlight(cfg.highlight);

        // Composition blur (antialiased rounded corners). On failure -> DWM accent fallback.
        let bd = match Backdrop::new() {
            Ok(b) => Some(b),
            Err(e) => {
                log(&format!("Composition unavailable, using fallback blur: {e:?}"));
                None
            }
        };
        // Liquid Glass (screen capture + GPU) starts only after the first game-mode evaluation,
        // below: never while a game runs (safety rule 5). The hosts start on DWM glass.
        let glass_ex = if bd.is_some() { backdrop::EX_STYLE } else { WINDOW_EX_STYLE(0) };
        let glass = |role: isize| -> Result<GlassHost> {
            let h = create(glass_ex, None, role, false)?;
            Ok(GlassHost::new(bd.as_ref(), h, pal.dark))
        };

        let mut dock_host = glass(ROLE_DOCK_BG)?;
        dock_host.set_look(backdrop::Look::Dock);
        dock_host.set_adaptive(true);
        let dock_fg = create(WS_EX_LAYERED, Some(dock_host.hwnd), ROLE_DOCK_FG, false)?;
        CTRL_HWND.store(dock_fg.0 as isize, Ordering::Relaxed);
        crate::ui::traffic_plate::set_notify(dock_fg, WM_APP_PLATES);
        let _ = SetWindowTextW(dock_fg, CTRL_TITLE);
        let mut dock = Dock::new(&gfx, dock_host, dock_fg)?;
        dock.squircle = cfg.squircle_icons;
        dock.set_pins(&cfg.pins);

        let bar = if cfg.menubar {
            Some(bars::new_bar(&gfx, bd.as_ref(), pal.dark)?)
        } else {
            None
        };

        let menu_host = glass(ROLE_MENU_BG)?;
        let menu_fg = create(WS_EX_LAYERED, Some(menu_host.hwnd), ROLE_MENU_FG, true)?;
        // The submenu never takes the focus: the keyboard stays with the root menu.
        let sub_host = glass(ROLE_SUBMENU_BG)?;
        let sub_fg = create(WS_EX_LAYERED, Some(sub_host.hwnd), ROLE_SUBMENU_FG, false)?;
        let menu = Menu::new(Popup::new(&gfx, menu_host, menu_fg)?, Popup::new(&gfx, sub_host, sub_fg)?);

        let panel_host = glass(ROLE_PANEL_BG)?;
        let panel_fg = create(WS_EX_LAYERED, Some(panel_host.hwnd), ROLE_PANEL_FG, true)?;
        let panel = Panel::new(&gfx, panel_host, panel_fg)?;

        let preview_host = glass(ROLE_PREVIEW_BG)?;
        let preview_fg = create(WS_EX_LAYERED, Some(preview_host.hwnd), ROLE_PREVIEW_FG, false)?;
        let preview = Preview::new(&gfx, preview_host, preview_fg)?;

        // Genie overlays (click-through): a per-pixel-alpha one for the warp, and one for DWM
        // thumbnails (capture view + zoom fallback). That one has no redirection bitmap: it waits
        // behind the active window all the time, and a bitmap of its size (up to a whole screen)
        // would sit in DWM for nothing; thumbnails render on it all the same, and everything
        // outside them is see-through (tested on Win11 26200).
        let genie_hwnd = create(WS_EX_LAYERED | WS_EX_TRANSPARENT, None, ROLE_GENIE, false)?;
        let snap_hwnd = create(WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT, None, ROLE_GENIE, false)?;
        let _ = SetLayeredWindowAttributes(snap_hwnd, COLORREF(0), 255, LWA_ALPHA);
        // Off-screen, never visible: windows are matted in it (true alpha of translucent apps).
        let matte_hwnd = create(WINDOW_EX_STYLE(0), None, ROLE_GENIE_MATTE, false)?;
        // GPU genie: DirectComposition content (no redirection bitmap). Click-through needs
        // WS_EX_LAYERED with WS_EX_TRANSPARENT; with a constant alpha (never UpdateLayeredWindow)
        // DComp and Windows.UI.Composition content still render (tested on Win11 26200).
        let gpu_hwnd = create(WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT, None, ROLE_GENIE, false)?;
        let _ = SetLayeredWindowAttributes(gpu_hwnd, COLORREF(0), 255, LWA_ALPHA);
        // The genie passes over the dock: the liquid glass must not see it.
        // Test only (AROOT_GENIE_VISIBLE=1): screen recordings see the genie (the glass then sees it too).
        if std::env::var_os("AROOT_GENIE_VISIBLE").is_none() {
            for h in [genie_hwnd, snap_hwnd, gpu_hwnd] {
                crate::ui::liquid::exclude(h);
            }
        }
        let mut genie = Genie::new(genie_hwnd, snap_hwnd, matte_hwnd, gpu_hwnd);
        if let Some(bd) = &bd {
            genie.set_compositor(bd.compositor());
            // Blur under the capture view of see-through apps (Terminal acrylic): with it, the
            // view looks like the real window, and its screen read is the genie's first frame.
            let h = create(backdrop::EX_STYLE | WS_EX_LAYERED | WS_EX_TRANSPARENT, None, ROLE_GENIE, false)?;
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
            let mut view = GlassHost::new(Some(bd), h, pal.dark);
            view.set_look(backdrop::Look::Plain);
            genie.set_view_glass(view);
        }
        if cfg.genie {
            shell::disable_min_animation();
        }

        let mut app = App {
            gfx,
            cfg,
            mon,
            scale,
            pal,
            dock,
            bar,
            bars: Vec::new(),
            bar_at: None,
            active_bar: Some(0),
            menu,
            bar_tray_click: None,
            recent: Vec::new(),
            settings: None,
            game_candidates: Vec::new(),
            last_mag: 1.75,
            drop: DropState::default(),
            folders: HashMap::new(),
            stack: StackState::default(),
            icon_watch: Default::default(),
            aim: Default::default(),
            ghost: None,
            jump: jump_glue::Jump::default(),
            last_launch: None,
            dock_kbd_menu: None,
            test_dry: false,
            panel,
            panel_seg: None,
            bright_armed: false,
            dock_was_moving: true,
            fly: Flyouts::default(),
            _backdrop: bd,
            menu_ctx: None,
            procs: ProcCache::default(),
            game_mode: false,
            abn_fullscreen: false,
            abn_by: [false; 2],
            full_app: None,
            reveal: Default::default(),
            bar_drag: None,
            tips: Default::default(),
            live: Default::default(),
            link: None,
            dock_away: None,
            dock_own: None,
            dock_spot: None,
            dock_goes: None,
            dock_full: None,
            edges: Vec::new(),
            visit_wait: None,
            screens: Vec::new(),
            seen: Default::default(),
            pend: Pending::default(),
            cfg_dirty: false,
            pending_setting: None,
            settings_popup: None,
            extras_dirty: true,
            last_fg: HWND::default(),
            pending_keys: Vec::new(),
            sys: SysHooks {
                msg_shellhook: RegisterWindowMessageW(w!("SHELLHOOK")),
                msg_taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
                hooks: Vec::new(),
                power_notify: Vec::new(),
                net_handle: HANDLE::default(),
                netif_handles: Vec::new(),
                loc_hook: None,
            },
            cleaned_up: false,
            cover: false,
            lens_others: false,
            fill: FillState::default(),
            vd: VdSwitch::default(),
            revealed: false,
            rects: HashMap::new(),
            genie,
            preview,
            preview_wait: None,
            pour: Default::default(),
            dock_bg_visible: true,
            ui_hidden: false,
            last_location: None,
            game_listed: None,
            palette_drag: false,
            wf: crate::features::Workflow::new(dock_fg),
            amenu: AppMenus::default(),
        };

        if crate::system::solo::left_dark() {
            // A previous session ended without turning the displays on again (ADR-051).
            crate::system::solo::light_up();
        }
        // A Dock that follows starts where it was.
        app.dock_spot = app.cfg.dock_last.clone().filter(|_| app.cfg.dock_display == DockDisplay::Follow);
        if app.cfg.hide_taskbar {
            shell::hide_taskbar();
        } else if shell::taskbar_state_saved() {
            // A previous session hid the taskbar and couldn't put it back (crash, Explorer restart).
            shell::restore_taskbar();
        }
        app.register_appbars();
        app.sync_tray_host();
        // Registering the AppBars can make Explorer show its taskbars again (two monitors).
        app.one_shot(TIMER_RESCAN_LATE, 1500);
        // (Not baked first when Liquid Glass is about to take over the edge.)
        let liquid_soon = app.cfg.liquid_glass && app._backdrop.is_some();
        app.dock.lens.set_enabled(!liquid_soon && app.lens_wanted());
        app.sync_folders();
        app.seen = displays::Seen::now();
        app.layout_all();
        // Space is reserved before the windows are looked at (it would be anyway in a moment).
        crate::system::appbar::flush(Duration::from_millis(600));
        app.update_wallpaper_tone();
        // Window style (ADR-021): undo what a session that ended without cleaning up left on
        // other apps' windows; the rescan below styles them again if the setting is on.
        let cfg = &app.cfg;
        crate::system::winstyle::recover(&|n| cfg.protect(n));
        app.rescan();

        crate::ui::textsize::watch(dock_fg);
        let _ = RegisterShellHookWindow(dock_fg);
        // The dock takes dropped files (open with an app, move to Trash, copy into a folder).
        if windows::Win32::System::Ole::OleInitialize(None).is_ok() {
            let dt: windows::Win32::System::Ole::IDropTarget = DockDrop { _p: () }.into();
            if let Err(e) = windows::Win32::System::Ole::RegisterDragDrop(dock_fg, &dt) {
                log(&format!("dock drop target: {e}"));
            }
            app.edge_drop_targets();
        }
        app.watch_icons();
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        app.sys.hooks.push(SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(win_event), 0, 0, flags));
        app.sys.hooks.push(SetWinEventHook(EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED, None, Some(win_event), 0, 0, flags));
        // Windows flyouts (Quick Settings, Notifications) appear via ShowWindow.
        app.sys.hooks.push(SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(win_event), 0, 0, flags));
        // A window that reaches the menu bar going away (closed, hidden): the unibody fill.
        app.sys.hooks.push(SetWinEventHook(EVENT_OBJECT_HIDE, EVENT_OBJECT_HIDE, None, Some(win_event), 0, 0, flags));
        // Minimize/restore of any window (rare events): genie + smart dock.
        app.sys.hooks.push(SetWinEventHook(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND, None, Some(win_event), 0, 0, flags));
        // End of a move/resize drag (rare): a title bar dropped under the menu bar goes back below it.
        app.sys.hooks.push(SetWinEventHook(EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND, None, Some(win_event), 0, 0, flags));

        if let Some(bar) = &mut app.bar {
            bar.show_percent = app.cfg.battery_percent;
            bar.tray_mono = app.cfg.tray_monochrome;
            bar.order = crate::ui::barorder::order(&app.cfg.extras_order);
            bar.update_battery();
            for guid in [&GUID_BATTERY_PERCENTAGE_REMAINING, &GUID_ACDC_POWER_SOURCE, &GUID_POWER_SAVING_STATUS] {
                if let Ok(h) = RegisterPowerSettingNotification(HANDLE(bar.fg.0), guid, DEVICE_NOTIFY_WINDOW_HANDLE) {
                    app.sys.power_notify.push(h);
                }
            }
            let mut h = HANDLE::default();
            let _ = NotifyNetworkConnectivityHintChange(Some(net_cb), None, true, &mut h);
            app.sys.net_handle = h;
            // The link itself: an interface going up or down, the default route and the
            // addresses coming and going. The hint above follows late or, with nothing left to
            // connect to, not at all.
            let af = windows::Win32::Networking::WinSock::AF_UNSPEC;
            let mut hs = [HANDLE::default(); 3];
            let _ = NotifyIpInterfaceChange(af, Some(netif_cb), None, false, &mut hs[0]);
            let _ = NotifyRouteChange2(af, Some(route_cb), std::ptr::null(), false, &mut hs[1]);
            let _ = NotifyUnicastIpAddressChange(af, Some(addr_cb), None, false, &mut hs[2]);
            app.sys.netif_handles = hs.into_iter().filter(|h| !h.is_invalid()).collect();
            app.update_link();
            // The Focus item: shown while a Windows Focus session is on.
            crate::system::devices::focus_watch_bar(true);
        }

        app.arm_clock();
        app.register_hotkeys(true);
        app.session_start();
        app.on_foreground();
        app.sync_dock_comp();
        // Liquid Glass now that game mode is decided: with a game in front or on another display
        // it waits (`pend.liquid`) until the game is gone; else the hosts move onto it.
        if liquid_soon {
            app.start_liquid();
            if crate::ui::liquid::active() && app.recover_glass() {
                app.retarget_location_hook();
            }
        }
        // Windows flyouts that were already open before aroot started.
        for h in visible_flyout_candidates() {
            app.check_flyout_hwnd(h);
        }
        app.live_start();
        // on_foreground() may already have entered game mode (aroot started while a game is in
        // front): then stay hidden; leaving game mode shows everything.
        if !app.game_mode {
            app.show_all(true);
        }
        // Notifications: balloons, banner place, today's dates (after game mode was decided).
        app.notify_start();
        app.dock.start_intro();
        app.update_dock_visibility();
        app.start_anim();
        app.render_all();
        // Shell mode (ADR-022): ready signal, crash counter, login items, work area.
        app.shell_ready();
        crate::system::health::check("start");
        app.welcome_start();
        Ok(app)
    }

    fn arm_clock(&self) {
        unsafe {
            let st = windows::Win32::System::SystemInformation::GetLocalTime();
            let ms = 60_000 - (st.wSecond as u32 * 1000 + st.wMilliseconds as u32) + 50;
            SetTimer(Some(self.dock.fg), TIMER_CLOCK, ms, None);
        }
    }

    fn one_shot(&self, id: usize, ms: u32) {
        unsafe {
            SetTimer(Some(self.dock.fg), id, ms, None);
        }
    }

    fn kill(&self, id: usize) {
        unsafe {
            let _ = KillTimer(Some(self.dock.fg), id);
        }
    }

    /// config.ini changed: written once the burst has settled (TIMER_SAVE), not per change.
    fn save_cfg(&mut self) {
        self.cfg_dirty = true;
        self.one_shot(TIMER_SAVE, SAVE_DELAY_MS);
    }

    /// Write pending changes now (quit, log-off, reload, restart, opening the file).
    fn flush_cfg(&mut self) {
        if std::mem::take(&mut self.cfg_dirty) {
            self.kill(TIMER_SAVE);
            // (Never a value that is only previewed.)
            self.preview_swap();
            self.cfg.save();
            self.preview_swap();
        }
    }

    fn cleanup(&mut self) {
        if self.cleaned_up {
            return;
        }
        self.cleaned_up = true;
        self.session_stop();
        // Displays that are off for a game come back first (ADR-051).
        crate::system::solo::give_back_now();
        self.hide_tip();
        self.sync_strips();
        self.unwatch_icons();
        crate::ui::traffic_plate::destroy_all();
        // The game stats panel and its frame-rate trace session (ADR-026): stopped now, not
        // left running with the process gone.
        if crate::ui::perf::is_shown() {
            crate::ui::perf::hide();
            crate::system::perf::etw::stop_stale();
        }
        // Quit, log-off, restart: the last changes reach config.ini.
        self.flush_cfg();
        self.pending_setting = None;
        self.wf.cleanup();
        unsafe {
            for h in self.sys.hooks.drain(..) {
                let _ = UnhookWinEvent(h);
            }
            for h in self.sys.power_notify.drain(..) {
                let _ = UnregisterPowerSettingNotification(h);
            }
            for h in std::iter::once(self.sys.net_handle).chain(self.sys.netif_handles.drain(..)) {
                if !h.is_invalid() {
                    let _ = CancelMibChangeNotify2(h);
                }
            }
            let _ = DeregisterShellHookWindow(self.dock.fg);
            if let Some((h, _)) = self.sys.loc_hook.take() {
                let _ = UnhookWinEvent(h);
            }
        }
        self.genie.cancel_all();
        self.register_hotkeys(false);
        self.close_settings();
        crate::system::tray::stop();
        crate::system::toasts::stop();
        shell::restore_min_animation();
        self.preview.hide();
        self.menu.hide_now();
        self.pour_end();
        self.panel.hide();
        self.remove_appbars();
        // (An Explorer that does not answer drops them by itself once this process is gone.)
        crate::system::appbar::flush(Duration::from_secs(2));
        shell::restore_taskbar();
        self.shell_cleanup();
        // Other apps' windows as they were before Window style (ADR-021).
        crate::system::winstyle::revert_all();
        self.show_all(false);
        crate::ui::desktop::close();
        // Everything is back: the taskbar's guard has nothing left to do (ADR-030).
        crate::system::guard::clean_quit();
    }

    /// WM_ENDSESSION. `close_app`: an installer closes this app (Restart Manager) and the session
    /// goes on. Aroot ends either way: a process left without windows would keep the next start
    /// from running.
    fn end_session(&mut self, close_app: bool) {
        self.cleanup();
        if close_app && crate::shell::is_shell() {
            // The session needs a shell.
            crate::shell::explorer_on_exit();
        }
        unsafe { PostQuitMessage(0) };
    }
}

/// Re-read the display refresh rate (it changes with the power plan, a new primary
/// monitor or a mode switch) and apply the `max_fps` cap.
fn set_frame_period(max_fps: u32) {
    crate::ui::motion::displays_changed();
    pace_frames(max_fps);
}

/// The frame period for the display the frames follow now (`motion::follow`).
fn pace_frames(max_fps: u32) {
    let hz = crate::ui::motion::pace_hz().max(30);
    let div = if max_fps == 0 { 1 } else { hz.div_ceil(max_fps.max(30)).max(1) };
    DIVISOR.with(|d| d.set(div));
    PERIOD.with(|p| p.set(Duration::from_secs_f64(div as f64 / hz as f64)));
}

/// Something of ours outside `App` moves with the animation frames (glass that turns light or dark):
/// they run from now on. false = there is no frame loop (developer tools) or a game runs.
pub(crate) fn want_frames() -> bool {
    // (Nor behind the lock screen: `session`.)
    if !LOOP.with(|l| l.get()) || game_mode() || session::away() {
        return false;
    }
    ANIM.with(|a| a.set(true));
    ASKED.with(|a| a.set(true));
    true
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| match a.try_borrow_mut() {
        Ok(mut g) => g.as_mut().map(f),
        Err(_) => None,
    })
}

fn run_deferred() {
    loop {
        let jobs: Vec<Box<dyn FnOnce()>> = DEFERRED.with(|d| std::mem::take(&mut *d.borrow_mut()));
        if jobs.is_empty() {
            break;
        }
        for j in jobs {
            j();
        }
    }
}

/// Run `f` once the handler that is at work now is done (`run_deferred`).
unsafe fn when_free(hwnd: HWND, f: impl FnOnce() + 'static) {
    let first = DEFERRED.with(|d| d.borrow().is_empty());
    defer(f);
    if first {
        // A wake-up in case nothing else comes: once the handler is done, any message runs the
        // queue.
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    }
}

enum Outcome {
    Handled(Option<LRESULT>),
    Busy,
    NotReady,
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let role = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if role == 0 {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    if role == ROLE_GENIE_MATTE {
        // Handled here (also while the app is busy capturing): paints itself, may be wider than the screen.
        match msg {
            WM_GETMINMAXINFO => {
                if let Some(mmi) = (lp.0 as *mut MINMAXINFO).as_mut() {
                    mmi.ptMaxTrackSize = POINT { x: 32000, y: 32000 };
                }
                return LRESULT(0);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                crate::ui::genie::paint_matte(hwnd, hdc);
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
    // Genie overlays never take the mouse (they are layered + transparent too; this also covers
    // our own windows underneath, which share the thread). Handled here: also while the app is busy.
    if role == ROLE_GENIE && msg == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    // The Dock's visuals (ADR-049) come and go with its window, whoever shows or hides that.
    if role == ROLE_DOCK_FG && msg == WM_SHOWWINDOW {
        crate::ui::dock::comp::follow(wp.0 != 0);
    }
    // Menus and panels hang under the menu bar; their shadow margin reaches over
    // it. Over the bar they let the mouse through to it (same thread), so sliding to (or clicking)
    // the next title works everywhere along the bar, not only beside the open menu.
    if msg == WM_NCHITTEST && matches!(role, ROLE_MENU_FG | ROLE_SUBMENU_FG | ROLE_PANEL_FG) {
        let (x, y) = ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
        if crate::ui::bar::over_bar(x, y) {
            return LRESULT(HTTRANSPARENT as isize);
        }
    }
    if msg == WM_MOUSEACTIVATE && role != ROLE_MENU_FG && role != ROLE_PANEL_FG && role != ROLE_SETTINGS {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    let out = APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut g) => match g.as_mut() {
            Some(app) => Outcome::Handled(app.handle(hwnd, role, msg, wp, lp)),
            None => Outcome::NotReady,
        },
        Err(_) => Outcome::Busy,
    });
    match out {
        Outcome::Handled(r) => {
            run_deferred();
            r.unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp))
        }
        Outcome::Busy => {
            // Re-entrant (e.g. SetWindowPos sends synchronous messages): our own messages wait
            // until the running handler is done (`run_deferred`). Never posted back: a modal loop
            // running meanwhile would only take them again at once and spin.
            if msg >= WM_APP {
                when_free(hwnd, move || {
                    if IsWindow(Some(hwnd)).as_bool() {
                        wndproc(hwnd, msg, wp, lp);
                    }
                });
                LRESULT(0)
            } else if msg == WM_TIMER {
                LRESULT(0)
            } else if msg == WM_ACTIVATE && role == ROLE_MENU_FG && (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                // Close the menu once the running handler finishes.
                defer(|| {
                    with_app(|a| a.close_menu(false));
                });
                LRESULT(0)
            } else if msg == WM_ACTIVATE && role == ROLE_PANEL_FG && (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                defer(|| {
                    with_app(|a| a.close_panel(false));
                });
                LRESULT(0)
            } else {
                // Windows' own news (displays, theme, power, end of session): noted.
                missed::note(hwnd, role, msg, wp, lp).unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp))
            }
        }
        // Still starting: what changes meanwhile counts once everything is there.
        Outcome::NotReady => missed::note(hwnd, role, msg, wp, lp).unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp)),
    }
}

/// Whether game mode is on (everything hidden, no work); readable from any thread.
#[cfg_attr(not(aroot_local), allow(dead_code))] // read by local extensions
pub fn game_mode() -> bool {
    hooks::GAME.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn run() {
    let app = match unsafe { App::new() } {
        Ok(a) => a,
        Err(e) => {
            log(&format!("failed to start: {e:?}"));
            shell::restore_taskbar();
            crate::system::guard::clean_quit();
            unsafe {
                MessageBoxW(None, &HSTRING::from(format!("Aroot failed to start:\n{e}")), w!("Aroot"), MB_ICONERROR);
            }
            return;
        }
    };
    set_frame_period(app.cfg.max_fps);
    APP.with(|a| *a.borrow_mut() = Some(app));

    unsafe {
        let timer = CreateWaitableTimerExW(None, PCWSTR::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
            .or_else(|_| CreateWaitableTimerExW(None, PCWSTR::null(), 0, TIMER_ALL_ACCESS.0))
            .unwrap_or_default();
        let mut msg = MSG::default();
        let mut next = Instant::now();
        let mut resting = true;
        LOOP.with(|l| l.set(true));
        'outer: loop {
            if ANIM.with(|a| a.get()) {
                // (Also when `want_frames` started them: no step over the time at rest.)
                if std::mem::take(&mut resting) {
                    with_app(|a| a.dock.reset_clock(PERIOD.with(|p| p.get()).as_secs_f32()));
                }
                // Not while a game runs (the Dock visiting another display, ADR-025): no HighQoS,
                // no compositor clock boost.
                crate::ui::motion::high_qos(!game_mode());
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        break 'outer;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let now = Instant::now();
                if now >= next {
                    crate::ui::motion::frame_begin();
                    // (Before the frame: what `frame` itself starts at its end counts too.)
                    ASKED.with(|a| a.set(false));
                    let more = with_app(|a| a.frame()).unwrap_or(true);
                    crate::ui::motion::frame_end();
                    run_deferred();
                    // Composition commits the frame's visual changes (glass size, clip, liquid
                    // surface) from the dispatcher queue: run it now, so they reach the same DWM
                    // frame as the layered windows pushed above (else the glass trails the
                    // icons by one refresh while the dock magnifies).
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        if msg.message == WM_QUIT {
                            break 'outer;
                        }
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    let period = PERIOD.with(|p| p.get());
                    crate::ui::motion::prof_frame(now, period);
                    // (A message handled just now may have started something.)
                    if !more && !ASKED.with(|a| a.get()) {
                        ANIM.with(|a| a.set(false));
                        VSYNC.with(|v| v.set(false));
                        crate::ui::motion::high_qos(false);
                        crate::ui::motion::prof_idle();
                        continue;
                    }
                    // Genie: wait for the next display frame, so every frame lands on its own vsync
                    // (paced on its display's vblank below when another monitor is faster).
                    if VSYNC.with(|v| v.get()) && !crate::ui::motion::vblank_pacing() && with_app(|a| a.genie.pace()).unwrap_or(false) {
                        next = Instant::now();
                        continue;
                    }
                    // Everything else: on the compositor clock too (even steps on any refresh
                    // rate), or on the vblank of the display in use when a faster monitor drives the
                    // clock. Messages that come in meanwhile wait at most one refresh.
                    let div = DIVISOR.with(|d| d.get());
                    let mut ticked = true;
                    for _ in 0..div {
                        if !crate::ui::motion::wait_frame(40) {
                            ticked = false;
                            break;
                        }
                    }
                    if ticked {
                        next = Instant::now();
                        continue;
                    }
                    next += period;
                    if next < now {
                        next = now + period;
                    }
                }
                if !ANIM.with(|a| a.get()) {
                    continue;
                }
                // Wait for the next frame OR a new message (whichever comes first).
                let wait = next.saturating_duration_since(Instant::now());
                let due = -((wait.as_nanos() / 100) as i64).max(1);
                if !timer.is_invalid() && SetWaitableTimer(timer, &due, 0, None, None, false).is_ok() {
                    MsgWaitForMultipleObjectsEx(Some(&[timer]), 1000, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                } else {
                    std::thread::sleep(wait);
                }
            } else {
                next = Instant::now();
                resting = true;
                // At rest (also when game mode stopped the frames from outside the loop).
                crate::ui::motion::high_qos(false);
                if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    break;
                }
                msgstats::note(&msg);
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if !timer.is_invalid() {
            let _ = CloseHandle(timer);
        }
    }
    let app = APP.with(|a| a.borrow_mut().take());
    if let Some(mut app) = app {
        app.cleanup();
    }
    crate::ui::release();
    // Close the capture sessions now: from a thread-local destructor during process exit
    // they deadlock (the process then never finishes exiting).
    crate::ui::liquid::shutdown();
}
