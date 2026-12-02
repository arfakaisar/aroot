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
use crate::config::{Config, DockMode, Theme};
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
const ROLE_STRIP_BG: isize = 16;
const ROLE_STRIP_FG: isize = 17;
const ROLE_SUBMENU_FG: isize = 14;
/// The menu bar's travel copy and its hidden owner (see `Bar::travel_hwnd`).
const ROLE_BAR_TRAVEL: isize = 18;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_FOREGROUND: u32 = WM_APP + 1;
const WM_APP_RESCAN: u32 = WM_APP + 2;
const WM_APP_APPBAR: u32 = WM_APP + 3;
const WM_APP_NET: u32 = WM_APP + 4;
const WM_APP_FLYOUT: u32 = WM_APP + 5;
/// The foreground window moved/resized (coalesced: at most one in the queue).
const WM_APP_LOCATION: u32 = WM_APP + 6;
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
const CMD_AUTOSTART: u32 = 202;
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
const CMD_WIN_BASE: u32 = 1000;

// ---- keystrokes of aroot's own menu items (the front app's menus press their keys through
// appmenus::CMD_APP_KEYS, with the keys packed into the item, see ui/appmenus.rs)
const WIN: u16 = 0x5B;

fn key_combo(cmd: u32) -> Option<Vec<u16>> {
    let k = |v: &[u16]| Some(v.to_vec());
    match cmd {
        335 => k(&[WIN, b'Z' as u16]),
        _ => None,
    }
}

static CTRL_HWND: AtomicIsize = AtomicIsize::new(0);
/// A WM_APP_BARCHECK is already queued.
static FILL_PENDING: AtomicBool = AtomicBool::new(false);

/// A WM_APP_LOCATION is already queued (window drags fire hundreds of events per second).
static LOC_PENDING: AtomicBool = AtomicBool::new(false);

/// A window is in its move/size loop (MOVESIZESTART .. MOVESIZEEND): it can't be minimized
/// meanwhile, so the genie's capture view isn't re-placed on every step.
static MOVING: AtomicBool = AtomicBool::new(false);

pub fn ctrl_hwnd() -> HWND {
    HWND(CTRL_HWND.load(Ordering::Relaxed) as *mut _)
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
    /// Pace frames to DWM compositions (vsync) instead of the timer (genie running).
    static VSYNC: Cell<bool> = const { Cell::new(false) };
    /// Animation frame period: refresh rate of the primary monitor, capped by `max_fps`.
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

pub struct App {
    gfx: Gfx,
    cfg: Config,
    mon: RECT,
    scale: f32,
    pal: Palette,
    dock: Dock,
    bar: Option<Bar>,
    menu: Menu,
    /// The tray overflow strip under the menu bar.
    strip: crate::ui::traystrip::TrayStrip,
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
    /// Files being dragged over the dock (from DragEnter).
    drop_files: Vec<String>,
    /// Modifier keys of that drag (MK_SHIFT / MK_CONTROL: move / copy into a folder).
    drop_keys: u32,
    /// Every dragged file can be pinned (an app, a shortcut or a folder): a gap takes them.
    drop_pinnable: bool,
    /// What each dock item opens dropped files with (by item key, for the current drag).
    drop_open: HashMap<String, Option<OpenWith>>,
    /// A press on this stack's icon closed its open list: the click doesn't open it again.
    skip_click: Option<String>,
    /// Last launch from the dock (item key, when): a double click doesn't start a second copy.
    last_launch: Option<(String, Instant)>,
    /// The item menu was opened from the dock's keyboard focus (Esc goes back to it).
    dock_kbd_menu: Option<usize>,
    /// `--menu-test`: the next pick is only logged, not run.
    test_dry: bool,
    /// The open Dock stack: its folder and the files its menu lists (menu data indexes into it).
    stack_dir: String,
    stack_paths: Vec<String>,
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
    dirty_while_hidden: bool,
    last_fg: HWND,
    pending_keys: Vec<u16>,
    msg_shellhook: u32,
    msg_taskbar_created: u32,
    hooks: Vec<HWINEVENTHOOK>,
    power_notify: Vec<HPOWERNOTIFY>,
    net_handle: HANDLE,
    cleaned_up: bool,
    // ---- smart dock
    /// The active window overlaps the dock area (smart mode).
    cover: bool,
    /// Liquid edge: a window other than the foreground one lies under the dock (full scans on
    /// window events; the foreground window's own moves are checked alone).
    lens_others: bool,
    /// Unibody menu bar (ui/barfill.rs): what met the bar at the last check, each window's
    /// colours from its last sample (the frame they were taken at, one colour per column), and a
    /// window on its way to the Dock (minimize started) that no longer counts.
    fill_sig: Vec<crate::ui::barfill::Span>,
    fill_cache: HashMap<isize, (RECT, Vec<crate::ui::barfill::Rgba>)>,
    fill_skip: isize,
    /// The window whose drag just ended (TIMER_MOVE_END checks it).
    move_end: isize,
    /// Windows' desktop switcher is on screen (the bar waits behind it).
    vd_switch: bool,
    vd_switcher: isize,
    vd_ticks: u32,
    /// The user pulled the dock up from the bottom edge.
    revealed: bool,
    /// LOCATIONCHANGE hook for the foreground process: (hook, pid).
    loc_hook: Option<(HWINEVENTHOOK, u32)>,
    /// Last known on-screen rect of app windows (where a genie starts / lands).
    rects: HashMap<isize, (RECT, RECT)>,
    genie: Genie,
    preview: Preview,
    /// Dock item the pointer rests on, waiting for its previews.
    preview_wait: Option<String>,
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
        if cfg.eco_mode {
            shell::enable_eco_mode();
        }
        register_class();
        let gfx = Gfx::new()?;
        let (mon, scale) = primary_monitor();
        crate::ui::appearance::set_motion_override(cfg.reduce_motion);
        let pal = Palette::new(want_dark(&cfg), cfg.glass_tint, cfg.accent);
        shell::set_menu_theme(pal.dark);
        crate::features::capture::set_dark(pal.dark);
        backdrop::set_tint(cfg.glass_tint);

        // Composition blur (antialiased rounded corners). On failure -> DWM accent fallback.
        let bd = match Backdrop::new() {
            Ok(b) => Some(b),
            Err(e) => {
                log(&format!("Composition unavailable, using fallback blur: {e:?}"));
                None
            }
        };
        // Liquid Glass: live refraction of what is behind the glass (before any host attaches).
        if let (Some(b), true) = (&bd, cfg.liquid_glass) {
            crate::ui::liquid::start(&b.compositor(), cfg.liquid_fps, false);
        }
        let glass_ex = if bd.is_some() { backdrop::EX_STYLE } else { WINDOW_EX_STYLE(0) };
        let glass = |role: isize| -> Result<GlassHost> {
            let h = create(glass_ex, None, role, false)?;
            Ok(GlassHost::new(bd.as_ref(), h, pal.dark))
        };

        let mut dock_host = glass(ROLE_DOCK_BG)?;
        dock_host.set_look(backdrop::Look::Dock);
        let dock_fg = create(WS_EX_LAYERED, Some(dock_host.hwnd), ROLE_DOCK_FG, false)?;
        CTRL_HWND.store(dock_fg.0 as isize, Ordering::Relaxed);
        let _ = SetWindowTextW(dock_fg, CTRL_TITLE);
        let mut dock = Dock::new(&gfx, dock_host, dock_fg)?;
        dock.squircle = cfg.squircle_icons;
        dock.set_pins(&cfg.pins);

        let bar = if cfg.menubar {
            let mut host = glass(ROLE_BAR_BG)?;
            host.set_look(backdrop::Look::Bar);
            let fg = create(WS_EX_LAYERED, Some(host.hwnd), ROLE_BAR_FG, false)?;
            let mut b = Bar::new(&gfx, host, fg)?;
            // Travel copy: owned (never in Alt-Tab or Task View) by a hidden window that is no
            // glass host (Liquid Glass would exclude it from capture), and not a tool window.
            let owner = create(WINDOW_EX_STYLE(0), None, ROLE_BAR_TRAVEL, false)?;
            let travel = create(WS_EX_LAYERED | WS_EX_TRANSPARENT, Some(owner), ROLE_BAR_TRAVEL, false)?;
            let ex = GetWindowLongW(travel, GWL_EXSTYLE) as u32;
            SetWindowLongW(travel, GWL_EXSTYLE, (ex & !WS_EX_TOOLWINDOW.0) as i32);
            shell::include_in_peek(travel);
            b.travel_hwnd = travel;
            Some(b)
        } else {
            None
        };

        let menu_host = glass(ROLE_MENU_BG)?;
        let menu_fg = create(WS_EX_LAYERED, Some(menu_host.hwnd), ROLE_MENU_FG, true)?;
        // The submenu never takes the focus: the keyboard stays with the root menu.
        let sub_host = glass(ROLE_SUBMENU_BG)?;
        let sub_fg = create(WS_EX_LAYERED, Some(sub_host.hwnd), ROLE_SUBMENU_FG, false)?;
        let menu = Menu::new(Popup::new(&gfx, menu_host, menu_fg)?, Popup::new(&gfx, sub_host, sub_fg)?);
        let strip_host = glass(ROLE_STRIP_BG)?;
        let strip_fg = create(WS_EX_LAYERED, Some(strip_host.hwnd), ROLE_STRIP_FG, false)?;
        let strip = crate::ui::traystrip::TrayStrip::new(&gfx, strip_host, strip_fg)?;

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
            menu,
            strip,
            bar_tray_click: None,
            recent: Vec::new(),
            settings: None,
            game_candidates: Vec::new(),
            last_mag: 1.75,
            drop_files: Vec::new(),
            drop_keys: 0,
            drop_pinnable: false,
            drop_open: HashMap::new(),
            skip_click: None,
            last_launch: None,
            dock_kbd_menu: None,
            test_dry: false,
            stack_dir: String::new(),
            stack_paths: Vec::new(),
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
            dirty_while_hidden: false,
            last_fg: HWND::default(),
            pending_keys: Vec::new(),
            msg_shellhook: RegisterWindowMessageW(w!("SHELLHOOK")),
            msg_taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            hooks: Vec::new(),
            power_notify: Vec::new(),
            net_handle: HANDLE::default(),
            cleaned_up: false,
            cover: false,
            lens_others: false,
            fill_sig: Vec::new(),
            fill_cache: HashMap::new(),
            fill_skip: 0,
            move_end: 0,
            vd_switch: false,
            vd_switcher: 0,
            vd_ticks: 0,
            revealed: false,
            loc_hook: None,
            rects: HashMap::new(),
            genie,
            preview,
            preview_wait: None,
            dock_bg_visible: true,
            ui_hidden: false,
            last_location: None,
            game_listed: None,
            palette_drag: false,
            wf: crate::features::Workflow::new(dock_fg),
            amenu: AppMenus::default(),
        };

        if app.cfg.hide_taskbar {
            shell::hide_taskbar();
        } else if shell::taskbar_state_saved() {
            // A previous session hid the taskbar and couldn't put it back (crash, Explorer restart).
            shell::restore_taskbar();
        }
        app.register_appbars();
        app.sync_tray_host();
        app.dock.lens.set_enabled(app.cfg.dock_lens && app.pal.opaque.is_none() && !crate::ui::liquid::active());
        app.layout_all();
        app.update_wallpaper_tone();
        app.rescan();

        let _ = RegisterShellHookWindow(dock_fg);
        // The dock takes dropped files (open with an app, move to Trash, copy into a folder).
        if windows::Win32::System::Ole::OleInitialize(None).is_ok() {
            let dt: windows::Win32::System::Ole::IDropTarget = DockDrop { _p: () }.into();
            if let Err(e) = windows::Win32::System::Ole::RegisterDragDrop(dock_fg, &dt) {
                log(&format!("dock drop target: {e}"));
            }
        }
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        app.hooks.push(SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(win_event), 0, 0, flags));
        app.hooks.push(SetWinEventHook(EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED, None, Some(win_event), 0, 0, flags));
        // Windows flyouts (Quick Settings, Notifications) appear via ShowWindow.
        app.hooks.push(SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(win_event), 0, 0, flags));
        // A window that reaches the menu bar going away (closed, hidden): the unibody fill.
        app.hooks.push(SetWinEventHook(EVENT_OBJECT_HIDE, EVENT_OBJECT_HIDE, None, Some(win_event), 0, 0, flags));
        // Minimize/restore of any window (rare events): genie + smart dock.
        app.hooks.push(SetWinEventHook(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND, None, Some(win_event), 0, 0, flags));
        // End of a move/resize drag (rare): a title bar dropped under the menu bar goes back below it.
        app.hooks.push(SetWinEventHook(EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND, None, Some(win_event), 0, 0, flags));

        if let Some(bar) = &mut app.bar {
            bar.show_percent = app.cfg.battery_percent;
            bar.update_battery();
            for guid in [&GUID_BATTERY_PERCENTAGE_REMAINING, &GUID_ACDC_POWER_SOURCE] {
                if let Ok(h) = RegisterPowerSettingNotification(HANDLE(bar.fg.0), guid, DEVICE_NOTIFY_WINDOW_HANDLE) {
                    app.power_notify.push(h);
                }
            }
            let mut h = HANDLE::default();
            let _ = NotifyNetworkConnectivityHintChange(Some(net_cb), None, true, &mut h);
            app.net_handle = h;
        }

        app.arm_clock();
        app.register_hotkeys(true);
        app.on_foreground();
        // Windows flyouts that were already open before aroot started.
        for h in visible_flyout_candidates() {
            app.check_flyout_hwnd(h);
        }
        // on_foreground() may already have entered game mode (aroot started while a game is in
        // front): then stay hidden; leaving game mode shows everything.
        if !app.game_mode {
            app.show_all(true);
        }
        app.dock.start_intro();
        app.update_dock_visibility();
        app.start_anim();
        app.render_all();
        Ok(app)
    }

    // ------------------------------------------------------------ layout

    fn shell_windows(&self) -> Vec<HWND> {
        let mut v = vec![self.dock.bg, self.dock.fg];
        if let Some(b) = &self.bar {
            if b.glass {
                v.push(b.bg);
            }
            v.push(b.fg);
            v.push(b.travel_hwnd);
        }
        v
    }

    fn is_own(&self, h: HWND) -> bool {
        let v = [
            self.dock.bg,
            self.dock.fg,
            self.menu.root.bg,
            self.menu.root.fg,
            self.menu.sub.bg,
            self.menu.sub.fg,
            self.strip.bg,
            self.strip.fg,
            self.panel.bg,
            self.panel.fg,
            self.genie.hwnd,
            self.genie.snap_hwnd,
            self.genie.matte_hwnd,
            self.genie.gpu_hwnd,
            self.preview.bg,
            self.preview.fg,
        ];
        // No allocation: this runs several times per window event.
        v.contains(&h)
            || self.bar.as_ref().is_some_and(|b| h == b.bg || h == b.fg || h == b.travel_hwnd)
            || crate::ui::spotlight::owns(h)
            || crate::ui::dialog::owns(h)
    }

    fn register_appbars(&self) {
        if self.ui_hidden {
            return;
        }
        if let Some(b) = &self.bar {
            shell::appbar_register(b.fg, WM_APP_APPBAR);
        }
        shell::appbar_register(self.dock.bg, WM_APP_APPBAR);
    }

    fn set_appbar_positions(&self) {
        if let Some(b) = &self.bar {
            shell::appbar_set(b.fg, true, self.mon, b.h);
        }
        // Only "always" reserves space; smart/auto-hide let windows use the full height
        // and the dock slides over or away instead.
        let reserve = if self.cfg.dock_mode == DockMode::Always { self.dock.geo.reserve() } else { 0 };
        shell::appbar_set(self.dock.bg, false, self.mon, reserve);
    }

    fn layout_all(&mut self) {
        let (mon, scale) = primary_monitor();
        self.mon = mon;
        self.scale = scale;
        self.dock.configure(&self.gfx, mon, scale, self.cfg.icon_size, self.cfg.magnification);
        if let Some(b) = &mut self.bar {
            b.glass = self.cfg.menubar_glass;
            b.configure(&self.gfx, mon, scale, self.cfg.menubar_height, &self.cfg.logo_image);
            let (x, y, w, h) = (b.x, b.y, b.w, b.h);
            b.host.invalidate();
            b.host.place(x, y, w, h, 0.0, true);
        }
        self.set_appbar_positions();
        self.fill_sig.clear();
        self.bar_fill(true);
    }

    fn update_wallpaper_tone(&mut self) {
        let dark = self.pal.dark;
        let Some(b) = &mut self.bar else { return };
        if b.glass {
            b.light_text = dark;
            b.tone_key.clear();
            return;
        }
        // Re-run only when what lies under the bar changed (file, fit mode, colour, size);
        // solid-colour desktops and every WallpaperStyle are handled in icons::ToneRequest.
        let (mw, mh) = (self.mon.right - self.mon.left, self.mon.bottom - self.mon.top);
        let req = icons::ToneRequest::current(shell::wallpaper_path(), mw, mh, b.h);
        if req.key == b.tone_key {
            return;
        }
        b.tone_key = req.key.clone();
        b.tone_gen += 1;
        if b.tone_gen == 1 {
            // Startup: decide before the first paint.
            b.light_text = crate::ui::bar::light_text_for(req.luminance(), None);
        } else {
            // Decode off the UI thread; the answer arrives as WM_APP_TONE.
            icons::spawn_tone(req, self.dock.fg, icons::WM_APP_TONE, b.tone_gen);
        }
    }

    fn show_all(&self, show: bool) {
        if show && self.ui_hidden {
            return;
        }
        for h in self.shell_windows() {
            // The dock's glass stays hidden while the dock itself is (smart / auto-hide).
            let off = !show || (h == self.dock.bg && !self.dock_bg_visible);
            unsafe {
                let _ = ShowWindow(h, if off { SW_HIDE } else { SW_SHOWNOACTIVATE });
            }
        }
        if let Some(b) = &self.bar {
            if !b.glass {
                unsafe {
                    let _ = ShowWindow(b.bg, SW_HIDE);
                }
            }
        }
    }

    fn render_dock(&mut self) {
        if self.game_mode {
            self.dirty_while_hidden = true;
            return;
        }
        self.dock.render(&self.gfx, &self.pal);
        // The render may have baked a new icon (fade-in): keep frames coming until it is done.
        if self.dock.icon_fading() {
            self.start_anim();
        }
    }

    fn render_bar(&mut self) {
        if self.game_mode {
            self.dirty_while_hidden = true;
            return;
        }
        if let Some(b) = &mut self.bar {
            b.extras = self.wf.bar_extras();
            b.clock_dot = self.wf.clock_dot();
            b.render(&self.gfx, &self.pal);
            if b.animating() {
                self.start_anim();
            }
        }
    }

    fn render_all(&mut self) {
        self.render_dock();
        self.render_bar();
    }

    fn start_anim(&mut self) {
        if !self.game_mode && !ANIM.with(|a| a.get()) {
            self.dock.reset_clock();
            ANIM.with(|a| a.set(true));
        }
    }

    /// One animation frame. false = animation finished.
    fn frame(&mut self) -> bool {
        if self.game_mode {
            return false;
        }
        let (_, picked) = self.menu.frame(&self.gfx, &self.pal);
        if let Some(MenuEvent::Pick { cmd, data, secondary }) = picked {
            self.finish_pick(cmd, data, secondary);
        }
        let fading = self.menu.animating() | self.panel.fade_step(&self.gfx, &self.pal) | self.preview.fade_step() | self.strip.fade_step();
        // Menu bar: the highlight capsule gliding / fading, titles fading in.
        let bar_moving = self.bar.as_mut().is_some_and(|b| b.tick());
        if bar_moving {
            self.render_bar();
        }
        let fading = fading | bar_moving;
        let (moving, structure) = self.dock.tick();
        if structure {
            self.relayout_dock();
        }
        // Only redraw the dock when it moves itself (not while a menu fades).
        if moving || structure || self.dock_was_moving {
            self.render_dock();
        }
        self.dock_was_moving = moving;
        // Hidden and at rest: switch the blur window off (no DWM blur work at all).
        if self.dock.fully_hidden() && self.dock_bg_visible {
            self.dock_bg_visible = false;
            unsafe {
                let _ = ShowWindow(self.dock.bg, SW_HIDE);
            }
        }
        let mut genie = self.genie.active();
        if genie {
            for h in self.genie.step() {
                shell::activate_window(h);
            }
            genie = self.genie.active();
            if !genie {
                // Done: get the capture view ready behind the (new) active window again.
                self.evaluate_cover();
                self.bar_fill(true);
                self.one_shot(TIMER_GPU_IDLE, 8000);
            }
        }
        // A fullscreen report that came in during the genie: decide now that it is gone (also
        // when it ended through abort()/cancel_all() rather than step()).
        if !genie {
            self.recheck_deferred_fullscreen();
        }
        // The genie paces itself to the display (vsync) instead of the frame timer.
        VSYNC.with(|v| v.set(genie));
        moving || fading || genie
    }

    /// The genie is over (however it ended): re-check game mode for a fullscreen report it
    /// deferred, a little later, so a report caused by the overlay itself has been withdrawn.
    fn recheck_deferred_fullscreen(&mut self) {
        if self.genie.take_deferred_fullscreen() {
            self.one_shot(TIMER_GAME1, 300);
        }
    }

    // ------------------------------------------------------------ smart dock

    fn should_hide_dock(&self) -> bool {
        let menu_on_dock = self.menu.is_open() && matches!(self.menu_ctx, Some(MenuCtx::Item(_)) | Some(MenuCtx::DockBg));
        if menu_on_dock || self.preview.open {
            return false;
        }
        match self.cfg.dock_mode {
            DockMode::Always => false,
            DockMode::Smart => self.cover && !self.revealed,
            DockMode::AutoHide => !self.revealed,
        }
    }

    fn update_dock_visibility(&mut self) {
        if self.ui_hidden {
            return;
        }
        let hide = self.should_hide_dock();
        if !self.dock.set_hidden(hide) {
            return;
        }
        if !hide && !self.dock_bg_visible {
            self.dock_bg_visible = true;
            if !self.game_mode {
                unsafe {
                    let _ = ShowWindow(self.dock.bg, SW_SHOWNOACTIVATE);
                }
            }
        }
        if hide {
            self.kill(TIMER_PREVIEW);
            self.preview_wait = None;
        }
        self.start_anim();
    }

    /// Smart mode: does the active window overlap the dock? Also caches its rect for the genie.
    /// A window of the front app moved or changed size (coalesced, see WM_APP_LOCATION).
    fn on_location(&mut self) {
        self.kill(TIMER_LOCATION);
        self.last_location = Some(Instant::now());
        if !self.game_mode {
            self.evaluate_cover();
            self.lens_check(false);
            self.bar_fill(false);
        }
    }

    fn evaluate_cover(&mut self) {
        let cover = self.compute_cover();
        if cover != self.cover {
            self.cover = cover;
            if !cover {
                self.revealed = false;
                self.kill(TIMER_CONCEAL);
            }
            self.update_dock_visibility();
        }
    }

    fn compute_cover(&mut self) -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_invalid() || self.is_own(fg) || sysinfo::is_shell_window(fg) {
                return false;
            }
            let root = GetAncestor(fg, GA_ROOT);
            let root = if root.is_invalid() { fg } else { root };
            if !IsWindowVisible(root).as_bool() || IsIconic(root).as_bool() || sysinfo::is_cloaked(root) {
                return false;
            }
            let mut wr = RECT::default();
            if GetWindowRect(root, &mut wr).is_err() || wr.left <= -30000 {
                return false;
            }
            // Visible frame (without the invisible resize borders).
            let mut fr = wr;
            let _ = DwmGetWindowAttribute(root, DWMWA_EXTENDED_FRAME_BOUNDS, &mut fr as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32);
            self.remember_rect(root, wr, fr);
            // Genie: have the capture view waiting behind the active window (no blink on minimize).
            let in_dock = self.dock.find_by_hwnd(root).is_some();
            if crate::util::debug() {
                log(&format!("cover: fg {:?} in_dock={in_dock}", root.0));
            }
            if self.genie_enabled() && !self.game_mode && in_dock && !MOVING.load(Ordering::Relaxed) {
                let radius = self.corner_radius(root, fr);
                self.genie.prepare(root, wr, fr, radius);
            }
            if self.cfg.dock_mode != DockMode::Smart || self.flyout_place(root).is_some() {
                return false;
            }
            let mut z = self.dock.rest_bounds();
            z.bottom = self.mon.bottom;
            fr.left < z.right && fr.right > z.left && fr.top < z.bottom && fr.bottom > z.top
        }
    }

    /// Unibody menu bar (vault: Architecture/Menu Bar over Windows): find what meets the bar and
    /// give the bar its colours. `sample` = read the screen row again even for windows whose
    /// colours are known (an app repaints after activation, theme changes). Event-driven only;
    /// nothing in game mode, no process handles (z-order walk + one BitBlt of one row).
    fn bar_fill(&mut self, sample: bool) {
        let Some((bx, bw, bottom)) = self.bar.as_ref().map(|b| (b.x, b.w, b.y + b.h)) else { return };
        // While desktops slide the bar stays clear (see `start_vd_switch`).
        if self.game_mode || self.vd_switch {
            return;
        }
        if !self.cfg.menubar_match || self.pal.hc {
            self.fill_sig.clear();
            if self.bar.as_mut().is_some_and(|b| b.set_fill(None, false)) {
                self.render_bar();
                self.start_anim();
            }
            return;
        }
        let row = bottom + (2.0 * self.scale).round().max(2.0) as i32;
        let mon = RECT { left: bx, right: bx + bw, ..self.mon };
        let occluders = [self.menu.root.fg, self.menu.root.bg, self.menu.sub.fg, self.menu.sub.bg, self.strip.fg, self.strip.bg, self.panel.fg, self.panel.bg, self.preview.fg, self.preview.bg].map(|h| h.0 as isize);
        let (skip, me) = (self.fill_skip, unsafe { GetCurrentProcessId() });
        let occ = |h: HWND| occluders.contains(&(h.0 as isize)) && unsafe { IsWindowVisible(h).as_bool() };
        let ign = |h: HWND| h.0 as isize == skip || sysinfo::window_pid(h) == me;
        let (spans, covered) = crate::ui::barfill::layout(mon, bottom, row, &occ, &ign);
        let changed = spans != self.fill_sig;
        if crate::util::debug() {
            log(&format!("fill: sample={sample} spans={:?} covered={covered:?}", spans.iter().map(|s| (s.hwnd, s.x0, s.x1, s.frame.top)).collect::<Vec<_>>()));
        }
        let missing = spans.iter().any(|sp| self.fill_cache.get(&sp.hwnd).is_none_or(|c| c.0 != sp.frame));
        // Nothing meets the bar: no sampling at all (the clear bar keeps the wallpaper's tone).
        // Never sample while a genie plays over the screen (it would be in the row).
        if (sample || missing) && !spans.is_empty() && !self.genie.active() {
            if let Some(px) = crate::ui::barfill::sample_row(bx, row, bw) {
                let radius = (24.0 * self.scale).round() as i32;
                for sp in &spans {
                    let c = crate::ui::barfill::span_colors(&px, sp, radius);
                    if !c.is_empty() {
                        self.fill_cache.insert(sp.hwnd, (sp.frame, c));
                    }
                }
            }
            if self.fill_cache.len() > 64 {
                self.fill_cache.retain(|&k, _| unsafe { IsWindow(Some(HWND(k as *mut _))).as_bool() });
            }
        }
        // No window meets the bar: no column buffer (this runs on every drag step).
        let mut cols = if spans.is_empty() { Vec::new() } else { vec![[0f32; 4]; bw.max(1) as usize] };
        let mut any = false;
        for sp in &spans {
            let Some((_, c)) = self.fill_cache.get(&sp.hwnd) else { continue };
            let n = (sp.x1 - sp.x0) as usize;
            // Moved or resized since its sample: same width keeps its columns, a solid colour
            // stretches; anything else waits for the next sample.
            let solid = c.windows(2).all(|p| p[0] == p[1]);
            if c.len() != n && !solid {
                continue;
            }
            // The bar is system chrome: it joins only a window of the same appearance (dark
            // window in Dark Mode, light window in Light Mode). A white app under a dark system
            // keeps the clear bar, as macOS does, instead of a glaring white strip.
            if !crate::ui::barfill::fits_appearance(c, self.pal.dark) {
                continue;
            }
            for (i, x) in (sp.x0..sp.x1).enumerate() {
                if let Some(slot) = cols.get_mut(x as usize) {
                    *slot = if c.len() == n { c[i] } else { c[0] };
                }
            }
            any = true;
        }
        self.fill_sig = spans;
        if self.bar.as_mut().is_some_and(|b| b.set_fill(any.then_some(cols), false)) {
            self.render_bar();
            self.start_anim();
        }
        // Something new met the bar (or left it): it may still be painting, look again shortly.
        if changed && !self.fill_sig.is_empty() {
            self.one_shot(TIMER_FILL, 90);
            self.one_shot(TIMER_FILL2, 350);
            self.one_shot(TIMER_FILL3, 900);
        }
    }

    /// Windows' desktop switcher came up (seen as SHOW or as the foreground window): the bar
    /// waits behind it, invisible; a 100 ms check (only while it is up) sees it go.
    fn start_vd_switch(&mut self, h: HWND) {
        if self.game_mode || h.is_invalid() || (self.vd_switch && self.vd_switcher == h.0 as isize) {
            return;
        }
        if crate::util::debug() {
            log(&format!("desktop switcher up {:?}", h.0));
        }
        self.vd_switch = true;
        self.vd_switcher = h.0 as isize;
        self.vd_ticks = 0;
        // Both desktops slide with the travel copy (one window, the same pixels on both): no app
        // menus on it; it keeps the colour of the desktop being left (Arfa's choice 2026-12-03),
        // and the new desktop's colour fades in on arrival.
        if let Some(b) = &mut self.bar {
            b.set_travel(true);
        }
        self.render_bar();
        self.start_anim();
        self.one_shot(TIMER_VDSWITCH, 100);
    }

    /// The desktop switcher is gone: take the new desktop's colours (the row under the bar showed
    /// sliding desktops until now), then slide the bar back in.
    fn end_vd_switch(&mut self) {
        if !std::mem::take(&mut self.vd_switch) {
            return;
        }
        if crate::util::debug() {
            log("desktop switcher gone: the bar takes over from its travel copy");
        }
        if let Some(b) = &mut self.bar {
            b.set_travel(false);
        }
        self.fill_sig.clear();
        self.bar_fill(true);
        self.render_bar();
        self.start_anim();
    }

    /// A window was dropped after a drag. If its title bar ended up under the menu bar, move it
    /// down to the bar's edge (on macOS a title bar never sits under the menu bar). Then check
    /// the unibody fill (it may have been snapped).
    fn on_move_end(&mut self, h: HWND) {
        if self.game_mode {
            return;
        }
        let Some((bx, bw, bottom)) = self.bar.as_ref().map(|b| (b.x, b.w, b.y + b.h)) else { return };
        if h.is_invalid() {
            return;
        }
        unsafe {
            let root = GetAncestor(h, GA_ROOT);
            let root = if root.is_invalid() { h } else { root };
            let ex = WINDOW_EX_STYLE(GetWindowLongW(root, GWL_EXSTYLE) as u32);
            let movable = !root.is_invalid()
                && sysinfo::window_pid(root) != GetCurrentProcessId()
                && IsWindowVisible(root).as_bool()
                && !IsZoomed(root).as_bool()
                && !IsIconic(root).as_bool()
                && !IsWindowArranged(root).as_bool()
                && !ex.contains(WS_EX_TOOLWINDOW);
            let mut wr = RECT::default();
            if movable && GetWindowRect(root, &mut wr).is_ok() {
                let mut fr = wr;
                let _ = DwmGetWindowAttribute(root, DWMWA_EXTENDED_FRAME_BOUNDS, &mut fr as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32);
                let under = fr.left < bx + bw && fr.right > bx && fr.top < bottom && fr.top >= self.mon.top - 8 && fr.bottom > bottom;
                if under {
                    let dy = bottom - fr.top;
                    let _ = SetWindowPos(root, None, wr.left, wr.top + dy, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS);
                }
            }
        }
        self.bar_fill(false);
    }

    /// Liquid edge: is anything but the wallpaper under the dock? `full` = scan every window
    /// (window shown/hidden/created/destroyed, focus change); otherwise only the foreground
    /// window moved (its coalesced LOCATIONCHANGE): one rect check against the cached rest.
    fn lens_check(&mut self, full: bool) {
        if self.game_mode || !self.dock.lens.active() {
            return;
        }
        let zone = self.dock.lens_zone();
        let fg = unsafe {
            let f = GetForegroundWindow();
            let root = GetAncestor(f, GA_ROOT);
            if root.is_invalid() { f } else { root }
        };
        if full {
            self.lens_others = crate::ui::lens::windows_over(zone, fg);
        }
        let covered = self.lens_others || crate::ui::lens::window_over(fg, zone);
        if self.dock.lens.set_covered(covered) {
            self.start_anim();
        }
    }

    fn remember_rect(&mut self, h: HWND, r: RECT, frame: RECT) {
        if self.rects.len() > 256 {
            self.rects.retain(|&k, _| unsafe { IsWindow(Some(HWND(k as *mut _))).as_bool() });
        }
        self.rects.insert(h.0 as isize, (r, frame));
    }

    /// Follow position changes of the foreground app only (re-targeted on focus change).
    fn retarget_location_hook(&mut self) {
        let fg = unsafe { GetForegroundWindow() };
        let wanted = self.cfg.dock_mode == DockMode::Smart || self.cfg.genie || self.dock.lens.enabled() || (self.bar.is_some() && self.cfg.menubar_match);
        let pid = if self.game_mode || !wanted || fg.is_invalid() || self.is_own(fg) {
            0
        } else {
            sysinfo::window_pid(fg)
        };
        if self.loc_hook.map(|(_, p)| p) == Some(pid) || (pid == 0 && self.loc_hook.is_none()) {
            return;
        }
        if let Some((h, _)) = self.loc_hook.take() {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
        if pid != 0 {
            let h = unsafe { SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, None, Some(loc_event), pid, 0, WINEVENT_OUTOFCONTEXT) };
            if !h.is_invalid() {
                self.loc_hook = Some((h, pid));
            }
        }
    }

    /// Where a window really is on screen (minimized windows: where it will come back):
    /// (window rect, visible frame, frame known). The frame is only known for windows seen while
    /// visible; otherwise it is the window rect.
    fn window_rects(&self, h: HWND) -> Option<(RECT, RECT, bool)> {
        if let Some(&(r, f)) = self.rects.get(&(h.0 as isize)) {
            return Some((r, f, true));
        }
        let r = self.window_rect_placement(h)?;
        Some((r, r, false))
    }

    /// Everything the genie needs to know about where a window is (or comes back to).
    fn genie_place(&self, h: HWND) -> Option<crate::ui::genie::Place> {
        let (win, frame, frame_known) = self.window_rects(h)?;
        Some(crate::ui::genie::Place { win, frame, frame_known, radius: self.corner_radius(h, frame) })
    }

    fn window_rect_placement(&self, h: HWND) -> Option<RECT> {
        unsafe {
            let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            GetWindowPlacement(h, &mut wp).ok()?;
            let hmon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(hmon, &mut mi);
            if (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0 {
                return Some(mi.rcWork);
            }
            // rcNormalPosition is in workspace coordinates.
            let (dx, dy) = (mi.rcWork.left - mi.rcMonitor.left, mi.rcWork.top - mi.rcMonitor.top);
            let r = wp.rcNormalPosition;
            Some(RECT { left: r.left + dx, top: r.top + dy, right: r.right + dx, bottom: r.bottom + dy })
        }
    }

    /// Windows 11 corner radius of a window frame, on its own monitor and at that monitor's scale
    /// (DWM rounds the composed window, so a DPI-unaware app gets scaled corners too). None when
    /// it is maximized (or comes back maximized) or spans its monitor.
    fn corner_radius(&self, h: HWND, frame: RECT) -> f32 {
        unsafe {
            let hmon = MonitorFromRect(&frame, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(hmon, &mut mi);
            let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            let maximized = IsZoomed(h).as_bool()
                || (IsIconic(h).as_bool() && GetWindowPlacement(h, &mut wp).is_ok() && (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0);
            if maximized || (frame.left <= mi.rcMonitor.left && frame.right >= mi.rcMonitor.right) {
                return 0.0;
            }
            let (mut dx, mut dy) = (0u32, 0u32);
            let dpi = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
                dx
            } else {
                windows::Win32::UI::HiDpi::GetDpiForWindow(h)
            };
            if dpi > 0 {
                8.0 * dpi as f32 / 96.0
            } else {
                8.0 * self.scale
            }
        }
    }

    /// Dock target of a genie: the app's icon, or the pill while the dock is away.
    fn genie_target(&self, h: HWND) -> RECT {
        if self.dock.wants_hidden() {
            return self.dock.pill_screen_rect();
        }
        match self.dock.find_by_hwnd(h) {
            Some(i) => self.dock.item_rest_rect(i),
            None => {
                let b = self.dock.rest_bounds();
                let c = (b.left + b.right) / 2;
                let sz = self.dock.geo.base as i32 / 2;
                RECT { left: c - sz, top: b.top + 4, right: c + sz, bottom: b.bottom - 4 }
            }
        }
    }

    fn on_minimize_event(&mut self, start: bool, h: HWND) {
        if crate::util::debug() {
            let late = unsafe { windows::Win32::System::SystemInformation::GetTickCount() }.wrapping_sub(MIN_EVENT_TICK.load(Ordering::Relaxed));
            log(&format!("minimize event start={start} hwnd={:?} class={} late={late} ms", h.0, sysinfo::class_name(h)));
        }
        if h.is_invalid() || self.is_own(h) {
            if start {
                self.genie.unreveal(h);
            }
            return;
        }
        // Unibody bar: a window leaving fades the bar back at once (with the genie, not after
        // it); one coming back gets its colours from the cache, so no clear frame flashes.
        self.fill_skip = if start { h.0 as isize } else { 0 };
        self.bar_fill(false);
        if self.game_mode {
            // No genie while a game runs, and whatever snapshot this window had is stale now.
            if start {
                self.genie.unreveal(h);
            }
            self.genie.forget(h);
            return;
        }
        if !start {
            // Back on screen (the dock's own restore, Alt+Tab, the app itself): snapshot is stale,
            // and a genie of it still on its way would play over the real window.
            self.genie.restored(h);
            self.evaluate_cover();
            return;
        }
        let t_event = Instant::now();
        // Win+M / "Hide Others": one genie for the burst, the rest just go (no 30-55 ms capture
        // each on this thread, no cancelled animation). They pour back out normally on restore.
        let burst = self.genie.note_minimize();
        let mut genie = self.genie_enabled() && !self.genie.animating(h);
        if genie && burst {
            if crate::util::debug() {
                log(&format!("genie: {:?} minimized in a burst: no genie", h.0));
            }
            genie = false;
        }
        if genie && self.dock.find_by_hwnd(h).is_none() {
            if crate::util::debug() {
                log(&format!("genie: {:?} '{}' not in dock", h.0, sysinfo::window_title(h)));
            }
            genie = false;
        }
        if genie {
            // GPU renderer builds on a worker thread while the window is captured. The idle
            // release is armed right away, so the device never stays if no animation follows.
            self.genie.prewarm();
            self.one_shot(TIMER_GPU_IDLE, 8000);
        }
        let place = if genie { self.genie_place(h) } else { None };
        // Snapshot first (before the dock moves), while the window's last frame is still exact.
        match &place {
            Some(p) => {
                self.genie.capture(h, p);
            }
            // The hook may have shown the waiting capture view: no genie, so take it away.
            None => self.genie.unreveal(h),
        }
        // The window left: the dock comes back first, so the genie lands on a real icon.
        self.evaluate_cover();
        let Some(place) = place else {
            if genie {
                log("genie: no rect");
            }
            return;
        };
        let target = self.genie_target(h);
        if self.genie.start(h, &place, target, true, self.dock.fg) {
            self.start_anim();
        }
        if crate::util::debug() {
            log(&format!("genie: event -> started in {:.1} ms", t_event.elapsed().as_secs_f32() * 1000.0));
        }
    }

    /// Minimize `h` (its dock icon clicked) with the genie started from the live window first (see
    /// `Genie::minimize_live`, which also minimizes it). false = not done: the caller minimizes it
    /// and the minimize event plays the genie as usual (genie off, aroot's UI over the window, ...).
    fn minimize_with_genie(&mut self, h: HWND) -> bool {
        if !self.genie_enabled() || self.game_mode || self.genie.animating(h) {
            return false;
        }
        unsafe {
            if IsIconic(h).as_bool() || !IsWindowVisible(h).as_bool() || sysinfo::is_cloaked(h) {
                return false;
            }
        }
        let Some(place) = self.genie_place(h) else { return false };
        // The window is read from the screen: none of aroot's own surfaces may be over it.
        let overlaps = |r: RECT| r.left < place.frame.right && r.right > place.frame.left && r.top < place.frame.bottom && r.bottom > place.frame.top;
        let mut dock = self.dock.rest_bounds();
        // Magnified icons and the label above the hovered one.
        dock.top -= (self.dock.geo.base * (self.dock.geo.mag - 1.0)).max(0.0) as i32 + (48.0 * self.scale) as i32;
        let mut ours = vec![dock];
        unsafe {
            let mut popups = vec![self.menu.root.fg, self.menu.sub.fg, self.panel.fg, self.preview.fg, self.preview.bg];
            if let Some(b) = &self.bar {
                popups.push(b.fg);
            }
            for w in popups {
                let mut r = RECT::default();
                if IsWindowVisible(w).as_bool() && GetWindowRect(w, &mut r).is_ok() {
                    ours.push(r);
                }
            }
        }
        if ours.into_iter().any(overlaps) {
            return false;
        }
        self.genie.prewarm();
        self.one_shot(TIMER_GPU_IDLE, 8000);
        let target = self.genie_target(h);
        if !self.genie.minimize_live(h, &place, target, self.dock.fg) {
            return false;
        }
        self.start_anim();
        true
    }

    /// Bring a minimized window back out of its dock icon (genie), then focus it.
    fn restore_with_genie(&mut self, h: HWND) -> bool {
        if !self.genie_enabled() || self.game_mode || unsafe { !IsIconic(h).as_bool() } {
            return false;
        }
        let Some(place) = self.genie_place(h) else { return false };
        self.genie.prewarm();
        self.one_shot(TIMER_GPU_IDLE, 8000);
        let target = self.genie_target(h);
        if self.genie.start(h, &place, target, false, self.dock.fg) {
            self.start_anim();
            true
        } else {
            false
        }
    }

    fn cursor_local(&self) -> (f32, f32) {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        ((p.x - self.dock.geo.ov_x) as f32, (p.y - self.dock.geo.ov_y) as f32)
    }

    /// Pointer over the shown dock (incl. the room magnified icons and labels use).
    fn cursor_over_dock(&self) -> bool {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        if self.preview.contains_screen(p) {
            return true;
        }
        let b = self.dock.rest_bounds();
        let lift = (self.dock.geo.base * (self.dock.geo.mag - 1.0)).max(0.0) as i32 + (8.0 * self.scale) as i32;
        p.x >= b.left - (24.0 * self.scale) as i32 && p.x <= b.right + (24.0 * self.scale) as i32 && p.y >= b.top - lift && p.y <= self.mon.bottom
    }

    /// While revealed over a window: keep checking (2x/s) until the pointer has left.
    fn arm_conceal(&self, ms: u32) {
        if self.revealed {
            self.one_shot(TIMER_CONCEAL, ms);
        }
    }

    // ------------------------------------------------------------ window previews

    fn open_preview(&mut self, i: usize) {
        let it = &self.dock.items[i];
        if !self.cfg.window_previews || it.windows.is_empty() || self.menu.is_open() || self.dock.wants_hidden() {
            return;
        }
        let key = it.key.clone();
        let wins = it.windows.clone();
        let (cx, _) = self.dock.item_anchor(i);
        // Just above the magnified icon (it grows ~mag-1 of its size while hovered).
        let lift = (self.dock.geo.base * (self.dock.geo.mag - 1.0) * 0.6).max(0.0);
        let bottom = self.dock.top_screen() - (lift + 8.0 * self.scale) as i32;
        if self.preview.show(&self.gfx, &self.pal, &key, &wins, cx, bottom, self.mon, self.scale) {
            self.dock.preview_open = true;
            self.render_dock();
            self.start_anim();
        } else if self.dock.preview_open {
            // Switching to an app whose windows can't be previewed closed the old card.
            self.close_preview();
        }
    }

    fn close_preview(&mut self) {
        self.kill(TIMER_PREVIEW_HIDE);
        if self.preview.open || self.dock.preview_open {
            self.preview.hide();
            self.dock.preview_open = false;
            self.render_dock();
            self.update_dock_visibility();
            self.arm_conceal(400);
        }
    }

    fn preview_mouse(&mut self, msg: u32, x: f32, y: f32) {
        match msg {
            WM_MOUSEMOVE => {
                self.kill(TIMER_PREVIEW_HIDE);
                if !self.preview.tracking {
                    self.preview.tracking = true;
                    Self::track_leave(self.preview.fg);
                }
                self.preview.on_move(&self.gfx, &self.pal, x, y);
            }
            WM_MOUSELEAVE => {
                self.preview.on_leave(&self.gfx, &self.pal);
                self.one_shot(TIMER_PREVIEW_HIDE, 260);
            }
            WM_LBUTTONUP => match self.preview.hit(x, y) {
                Some(preview::Hit::Window(h)) => {
                    self.close_preview();
                    if !self.restore_with_genie(h) {
                        shell::activate_window(h);
                    }
                }
                Some(preview::Hit::Close(h)) => {
                    shell::close_window(h);
                    self.close_preview();
                }
                None => {}
            },
            WM_MBUTTONUP => {
                if let Some(preview::Hit::Window(h)) = self.preview.hit(x, y) {
                    shell::close_window(h);
                    self.close_preview();
                }
            }
            _ => {}
        }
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

    // ------------------------------------------------------------ running windows

    fn rescan(&mut self) {
        if self.game_mode {
            self.dirty_while_hidden = true;
            return;
        }
        // The window list changed: drop genie snapshots of windows that are gone (one closed
        // while minimized gets no other event).
        self.genie.prune_dead();
        let cfg = &self.cfg;
        let mut wins = Vec::new();
        self.procs.begin_pass();
        for h in sysinfo::enum_app_windows() {
            let pid = sysinfo::window_pid(h);
            let info = self.procs.info(pid, |n| cfg.protect(n));
            let lname = info.name.to_lowercase();
            // Browser web apps (PWAs) group by their own AUMID, like on the taskbar.
            let web_app = sysinfo::web_app_aumid(h, &lname).and_then(|a| {
                let src = format!("shell:AppsFolder\\{a}");
                sysinfo::shell_display_name_cached(&src).map(|name| (a, src, name))
            });
            let w = if lname == "applicationframehost.exe" {
                match sysinfo::window_aumid(h) {
                    Some(a) => {
                        let src = format!("shell:AppsFolder\\{a}");
                        let name = sysinfo::shell_display_name_cached(&src).unwrap_or_else(|| sysinfo::window_title(h));
                        RunWin { hwnd: h, key: a.to_lowercase(), launch: Launch::Aumid(a), icon_src: src, name }
                    }
                    None => continue,
                }
            } else if let Some((a, src, name)) = web_app {
                RunWin { hwnd: h, key: a.to_lowercase(), launch: Launch::Aumid(a), icon_src: src, name }
            } else if let Some(a) = info.aumid.clone() {
                let src = format!("shell:AppsFolder\\{a}");
                let name = sysinfo::shell_display_name_cached(&src)
                    .or_else(|| info.path.as_deref().map(sysinfo::exe_display_name))
                    .unwrap_or_else(|| info.name.clone());
                RunWin { hwnd: h, key: a.to_lowercase(), launch: Launch::Aumid(a), icon_src: src, name }
            } else if let Some(p) = info.path.clone() {
                RunWin { hwnd: h, key: p.to_lowercase(), name: sysinfo::exe_display_name(&p), icon_src: p.clone(), launch: Launch::Path(p) }
            } else {
                let stem = sysinfo::file_stem(&info.name);
                RunWin { hwnd: h, key: format!("name:{lname}"), launch: Launch::None, icon_src: String::new(), name: stem }
            };
            wins.push(w);
        }
        if self.dock.apply_windows(wins) {
            self.relayout_dock();
            self.start_anim();
        }
        if crate::ui::dialog::force_quit_open() {
            crate::ui::dialog::update_force_quit(self.running_apps());
        }
        if crate::util::debug() {
            for it in &self.dock.items {
                log(&format!("item {:?} '{}' key={} wins={} leaving={}", it.kind, it.name, it.key, it.windows.len(), it.leaving));
            }
        }
        self.lens_check(true);
        self.bar_fill(false);
        self.render_dock();
    }

    fn relayout_dock(&mut self) {
        self.dock.configure(&self.gfx, self.mon, self.scale, self.cfg.icon_size, self.cfg.magnification);
    }

    // ------------------------------------------------------------ game mode

    fn evaluate_game_mode(&mut self) {
        let mut game = self.abn_fullscreen;
        unsafe {
            let fg = GetForegroundWindow();
            if !fg.is_invalid() && !self.is_own(fg) && !sysinfo::is_shell_window(fg) {
                // A window's process can't change while the window exists: look its name up
                // once per foreground window (this runs on each focus change and twice after).
                let listed = match self.game_listed {
                    Some((h, l)) if h == fg.0 as isize && IsWindow(Some(fg)).as_bool() => l,
                    _ => {
                        // New foreground: its pid may have been reused since the last snapshot.
                        self.procs.begin_pass();
                        let l = self.procs.name(sysinfo::window_pid(fg)).is_some_and(|n| self.cfg.is_game(&n.to_lowercase()));
                        self.game_listed = Some((fg.0 as isize, l));
                        l
                    }
                };
                if listed {
                    game = true;
                }
                if covers_monitor(fg) {
                    game = true;
                }
            } else if !fg.is_invalid() && sysinfo::is_shell_window(fg) {
                game = false;
            }
            if let Ok(q) = SHQueryUserNotificationState() {
                if q == QUNS_RUNNING_D3D_FULL_SCREEN || q == QUNS_PRESENTATION_MODE {
                    game = true;
                }
            }
        }
        if crate::util::debug() {
            let fg = unsafe { GetForegroundWindow() };
            log(&format!(
                "game-eval fg={:?} class={} own={} abn={} covers={} -> {}",
                fg.0,
                sysinfo::class_name(fg),
                self.is_own(fg),
                self.abn_fullscreen,
                covers_monitor(fg),
                game
            ));
        }
        self.set_game_mode(game);
    }

    fn set_game_mode(&mut self, on: bool) {
        if on == self.game_mode {
            return;
        }
        self.game_mode = on;
        self.wf.set_game_mode(on);
        if on {
            // Game in front: hide everything & stop drawing (0 CPU / 0 GPU). The genie ends
            // without bringing a restoring window forward (never in front of the game), and its
            // snapshots go: windows can change or move while the game runs.
            self.genie.abort();
            self.genie.clear_cache();
            // No wallpaper bakes while a game runs (one asked for meanwhile runs afterwards).
            self.dock.lens.set_paused(true);
            // A deferred fullscreen report is decided now (game mode is on).
            let _ = self.genie.take_deferred_fullscreen();
            // No GPU device while a game runs (nor screen capture, nor capture exclusion).
            self.genie.release_gpu();
            crate::ui::liquid::shutdown();
            self.close_preview();
            self.preview_wait = None;
            // A menu shortcut waiting to be sent (TIMER_KEYS) would reach the game: drop it.
            self.pending_keys.clear();
            // Nothing of ours wakes up while the game runs: the fill/move/desktop-switch timers
            // would only hit early returns.
            for t in [TIMER_REVEAL, TIMER_CONCEAL, TIMER_PREVIEW, TIMER_PREVIEW_HIDE, TIMER_KEYS, TIMER_FILL, TIMER_FILL2, TIMER_FILL3, TIMER_FILL_CHECK, TIMER_MOVE_END, TIMER_VDSWITCH, TIMER_LOCATION] {
                self.kill(t);
            }
            self.move_end = 0;
            if std::mem::take(&mut self.vd_switch) {
                if let Some(b) = &mut self.bar {
                    b.set_travel(false);
                }
            }
            self.retarget_location_hook();
            self.fill_sig.clear();
            if let Some(b) = &mut self.bar {
                b.set_fill(None, true);
            }
            self.close_menu(false);
            self.menu.hide_now();
            crate::ui::spotlight::hide_now();
            self.dock_keyboard(false);
            self.close_settings();
            crate::ui::dialog::close_all();
            self.close_strip();
            self.close_panel(false);
            self.panel.finish_close();
            self.fly.stop();
            self.kill(TIMER_FLYOUT);
            ANIM.with(|a| a.set(false));
            self.dock.on_leave();
            self.show_all(false);
            self.register_hotkeys(false);
        } else {
            if self.dirty_while_hidden {
                self.dirty_while_hidden = false;
                self.rescan();
            }
            self.update_app_name();
            self.register_hotkeys(true);
            // Recover the glass either way: `shutdown` took the brushes, and if Liquid can't
            // come back the hosts fall back to the DWM effect graph.
            crate::ui::liquid::restart();
            self.recover_glass();
            self.revealed = false;
            self.dock.lens.set_paused(false);
            self.lens_check(true);
            self.cover = self.compute_cover();
            self.retarget_location_hook();
            self.bar_fill(true);
            // No intro slide here: after every fullscreen video or game it read as a glitch.
            // The dock is simply back, as on macOS when leaving full screen.
            self.update_dock_visibility();
            self.render_all();
            self.show_all(true);
            self.start_anim();
        }
    }

    // ------------------------------------------------------------ event

    fn register_hotkeys(&self, on: bool) {
        unsafe {
            if on {
                let _ = RegisterHotKey(Some(self.dock.fg), HOTKEY_MENUBAR, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 0x71);
                let _ = RegisterHotKey(Some(self.dock.fg), HOTKEY_DOCK, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 0x72);
            } else {
                let _ = UnregisterHotKey(Some(self.dock.fg), HOTKEY_MENUBAR);
                let _ = UnregisterHotKey(Some(self.dock.fg), HOTKEY_DOCK);
            }
        }
        crate::ui::spotlight::register_hotkey(self.dock.fg, on, &self.cfg.spotlight_hotkey);
    }

    fn on_hotkey(&mut self, id: i32) {
        if self.game_mode {
            return;
        }
        match id {
            HOTKEY_MENUBAR if self.bar.is_some() => {
                self.update_app_name();
                self.open_bar_menu(Seg::Logo);
                self.menu.on_key(&self.gfx, &self.pal, VK_HOME);
            }
            HOTKEY_DOCK => self.dock_keyboard(true),
            crate::ui::spotlight::HOTKEY_ID => self.toggle_spotlight(),
            _ => {}
        }
    }

    /// Spotlight (src/ui/spotlight.rs): the menu bar magnifier, Help > Search… and the
    /// `spotlight_hotkey`. Never in game mode.
    fn open_spotlight(&mut self) {
        if self.game_mode {
            return;
        }
        self.close_menu(false);
        self.close_panel(false);
        self.close_strip();
        // Open windows become results (switch to / close), straight from the dock's list.
        let windows = self
            .dock
            .items
            .iter()
            .flat_map(|it| {
                it.windows.iter().map(move |&h| crate::system::search::WinEntry {
                    hwnd: h.0 as isize,
                    title: sysinfo::window_title(h),
                    app: it.name.clone(),
                    icon: it.icon_src.clone(),
                })
            })
            .filter(|w| !w.title.trim().is_empty())
            .collect();
        crate::ui::spotlight::open(&self.pal, self._backdrop.as_ref(), self.mon, self.scale, windows);
    }

    /// The dock's running apps (Force Quit's list; the dialog filters out games and Windows).
    fn running_apps(&self) -> Vec<crate::ui::dialog::RunningApp> {
        self.dock
            .items
            .iter()
            .filter(|it| !it.windows.is_empty())
            .map(|it| crate::ui::dialog::RunningApp { name: it.name.clone(), icon: it.icon_src.clone(), windows: it.windows.clone() })
            .collect()
    }

    /// About This PC, Force Quit, the Restart / Shut Down / Log Out alert (ui/dialog.rs), asked
    /// for with `dialog::request`. Never in game mode.
    fn open_dialog(&mut self, kind: usize) {
        if self.game_mode {
            return;
        }
        let apps = if kind == crate::ui::dialog::DLG_FORCE_QUIT { self.running_apps() } else { Vec::new() };
        let guard = crate::ui::dialog::Guard { games: self.cfg.games.clone(), all: self.cfg.is_unreadable() };
        crate::ui::dialog::open(kind, &self.pal, self._backdrop.as_ref(), self.mon, self.scale, apps, guard);
    }

    fn toggle_spotlight(&mut self) {
        if crate::ui::spotlight::is_open() {
            crate::ui::spotlight::close();
        } else {
            self.open_spotlight();
        }
    }

    /// Full keyboard access to the Dock (Ctrl+Alt+F3): ←/→ move the focus ring, Return opens,
    /// ↑ or the Menu key shows the item's menu, Esc leaves.
    fn dock_keyboard(&mut self, on: bool) {
        if on == self.dock.kbd.is_some() {
            return;
        }
        unsafe {
            let ex = GetWindowLongPtrW(self.dock.fg, GWL_EXSTYLE) as u32;
            let ex = if on { ex & !WS_EX_NOACTIVATE.0 } else { ex | WS_EX_NOACTIVATE.0 };
            SetWindowLongPtrW(self.dock.fg, GWL_EXSTYLE, ex as isize);
        }
        if on {
            if self.dock.items.is_empty() {
                return;
            }
            self.dock.kbd = Some(0);
            if self.dock.wants_hidden() {
                self.revealed = true;
                self.update_dock_visibility();
            }
            unsafe {
                let _ = SetForegroundWindow(self.dock.fg);
                let _ = SetFocus(Some(self.dock.fg));
            }
        } else {
            self.dock.kbd = None;
            self.arm_conceal(300);
        }
        self.render_dock();
        self.start_anim();
    }

    fn dock_key(&mut self, vk: VIRTUAL_KEY) {
        let Some(cur) = self.dock.kbd else { return };
        let n = self.dock.items.len();
        if n == 0 {
            self.dock_keyboard(false);
            return;
        }
        let cur = cur.min(n - 1);
        match vk {
            VK_LEFT => self.dock.kbd = Some((cur + n - 1) % n),
            VK_TAB if unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0 => self.dock.kbd = Some((cur + n - 1) % n),
            VK_RIGHT | VK_TAB => self.dock.kbd = Some((cur + 1) % n),
            VK_HOME => self.dock.kbd = Some(0),
            VK_END => self.dock.kbd = Some(n - 1),
            VK_RETURN | VK_SPACE => {
                // Ctrl+Return: a new instance (like a middle click).
                let new_instance = vk == VK_RETURN && unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                self.dock_keyboard(false);
                self.restore_focus();
                self.click_item(cur, new_instance);
                return;
            }
            VK_UP | VK_APPS => {
                let (ax, _) = self.dock.item_anchor(cur);
                let b = self.dock.rest_bounds();
                let (x, y) = ((ax - self.dock.geo.ov_x) as f32, ((b.top + b.bottom) / 2 - self.dock.geo.ov_y) as f32);
                self.dock_menu(x, y);
                self.menu.on_key(&self.gfx, &self.pal, VK_HOME);
                // Esc in that menu comes back here (see `menu_event`).
                self.dock_kbd_menu = Some(cur);
                return;
            }
            VK_ESCAPE => {
                self.dock_keyboard(false);
                self.restore_focus();
                return;
            }
            _ => return,
        }
        self.render_dock();
        self.start_anim();
    }

    // ------------------------------------------------------------ checks (CLI, nothing on screen)

    /// Items, anchor, up, center and context of a menu by its CLI code (see main.rs `--menu`).
    fn menu_spec(&mut self, code: usize) -> Option<(Vec<MenuItem>, (i32, i32), bool, bool, MenuCtx)> {
        match code {
            k @ (0..=6 | 8..=10 | 40..=59) => {
                let seg = self.bar_seg_for_code(k)?;
                let items = match seg {
                    Seg::Extra(i) => self.extra_menu(i as usize),
                    Seg::TrayMore => self.tray_menu_items(),
                    s => self.bar_menu_items(s),
                };
                let x = self.bar_menu_x(seg);
                let y = self.bar.as_ref().map(|b| b.y + b.h + (2.0 * self.scale) as i32).unwrap_or(self.mon.top);
                Some((items, (x, y), false, false, MenuCtx::Bar(seg)))
            }
            7 => {
                let b = self.dock.rest_bounds();
                let (x, y) = ((b.right - self.dock.geo.ov_x - 6) as f32, ((b.top + b.bottom) / 2 - self.dock.geo.ov_y) as f32);
                let (items, anchor, ctx) = self.dock_menu_spec(x, y);
                Some((items, anchor, true, true, ctx))
            }
            k if k >= 100 && k - 100 < self.dock.items.len() => {
                let (ax, _) = self.dock.item_anchor(k - 100);
                let b = self.dock.rest_bounds();
                let (x, y) = ((ax - self.dock.geo.ov_x) as f32, ((b.top + b.bottom) / 2 - self.dock.geo.ov_y) as f32);
                let (items, anchor, ctx) = self.dock_menu_spec(x, y);
                Some((items, anchor, true, true, ctx))
            }
            _ => None,
        }
    }

    fn on_test(&mut self, op: usize, arg: isize) {
        let post = |h: HWND, msg: u32, x: f32, y: f32| unsafe {
            let lp = ((y as i32 as u32 & 0xFFFF) << 16) | (x as i32 as u32 & 0xFFFF);
            let _ = PostMessageW(Some(h), msg, WPARAM(if msg == WM_LBUTTONDOWN { 1 } else { 0 }), LPARAM(lp as isize));
        };
        match op {
            1 => {
                for (k, ic) in crate::system::tray::all_icons().iter().enumerate() {
                    log(&format!(
                        "tray[{k}] id={} name='{}' exe={} ver={} cb={:#x} owner={:?} uid={} hidden={} px={} promoted={} shown={}",
                        ic.id,
                        ic.name(),
                        ic.exe,
                        ic.version,
                        ic.callback,
                        ic.owner.0,
                        ic.uid,
                        ic.hidden,
                        ic.pixels.is_some(),
                        ic.promoted,
                        self.tray_shown(ic)
                    ));
                }
            }
            2..=4 => {
                let all = crate::system::tray::all_icons();
                if let Some(ic) = all.get(arg.max(0) as usize) {
                    let at = POINT { x: self.mon.right - 200, y: self.bar.as_ref().map(|b| b.y + b.h).unwrap_or(30) };
                    log(&format!("tray-test: {} '{}'", ["left", "right", "double"][op - 2], ic.name()));
                    match op {
                        2 => crate::system::tray::click(ic.id, false, at),
                        3 => crate::system::tray::click(ic.id, true, at),
                        _ => crate::system::tray::double_click(ic.id, at),
                    }
                }
            }
            5 => {
                let code = (arg >> 16) as usize;
                let row = ((arg >> 8) & 0xFF) as usize;
                let sub = (arg & 0xFF) as usize;
                let Some((items, anchor, up, center, ctx)) = self.menu_spec(code) else {
                    log("menu-test: no such menu");
                    return;
                };
                self.close_menu(false);
                self.menu.hide_now();
                self.menu.peek = true;
                self.menu.offset_x = -30000;
                self.menu_ctx = Some(ctx);
                self.menu.show(&self.gfx, &self.pal, items, anchor, up, center, self.mon, self.scale);
                self.menu.peek = false;
                self.menu.offset_x = 0;
                self.test_dry = true;
                self.start_anim();
                let labels = self.menu.labels(Which::Root);
                log(&format!("menu-test: menu {code} rows {labels:?}"));
                let Some((x, y)) = self.menu.row_center(Which::Root, row) else {
                    log("menu-test: no such row");
                    return;
                };
                let h = self.menu.root.fg;
                post(h, WM_MOUSEMOVE, x, y);
                if sub > 0 {
                    // After the move has opened the submenu: click its row (op 6).
                    unsafe {
                        let _ = PostMessageW(Some(self.dock.fg), WM_APP_TEST, WPARAM(6), LPARAM((sub - 1) as isize));
                    }
                } else {
                    post(h, WM_LBUTTONDOWN, x, y);
                    post(h, WM_LBUTTONUP, x, y);
                }
            }
            7 => {
                // Restore a minimized window through the genie, as its dock icon would (tests).
                let h = HWND(arg as *mut _);
                if !self.restore_with_genie(h) {
                    log("genie-test: no restore genie for that window");
                    crate::system::shell::activate_window(h);
                }
            }
            6 => {
                let labels = self.menu.labels(Which::Sub);
                log(&format!("menu-test: submenu rows {labels:?}"));
                match self.menu.row_center(Which::Sub, arg.max(0) as usize) {
                    Some((x, y)) if self.menu.sub.open => {
                        let h = self.menu.sub.fg;
                        post(h, WM_MOUSEMOVE, x, y);
                        post(h, WM_LBUTTONDOWN, x, y);
                        post(h, WM_LBUTTONUP, x, y);
                    }
                    _ => log("menu-test: submenu not open / no such row"),
                }
            }
            8 => {
                // Where a window's dock icon rests (demo scripts point at it).
                let r = self.genie_target(HWND(arg as *mut _));
                let b = self.dock.rest_bounds();
                log(&format!("dock-test: icon {} {} {} {} dock {} {} {} {}", r.left, r.top, r.right, r.bottom, b.left, b.top, b.right, b.bottom));
                if let Some(bar) = &self.bar {
                    log(&format!("dock-test: bar y {}..{} {}", bar.y, bar.y + bar.h, bar.seg_list()));
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ stacks (pinned folders)

    /// Dock item `i` is a pinned folder (its click shows a stack list).
    fn is_stack(&self, i: usize) -> bool {
        matches!((&self.dock.items[i].kind, &self.dock.items[i].launch), (Kind::Pinned, Launch::Path(p)) if std::path::Path::new(p).is_dir())
    }

    fn stack_menu(&mut self, i: usize, dir: &str) {
        use crate::ui::menu::MenuIcon;
        let entries = shell::stack_entries(dir, 14);
        let px = (16.0 * self.scale).round() as i32;
        let mut items: Vec<MenuItem> = entries
            .iter()
            .enumerate()
            .map(|(k, (name, path))| {
                let mut it = MenuItem::new(name.clone(), CMD_STACK_OPEN).data(k as isize);
                if let Some(p) = icons::load(path, px) {
                    it = it.icon(MenuIcon::Image(std::sync::Arc::new(p)));
                }
                it
            })
            .collect();
        if items.is_empty() {
            items.push(MenuItem::new("No Items", 0).enabled(false));
        }
        items.push(MenuItem::sep());
        let name = self.dock.items[i].name.clone();
        items.push(MenuItem::new(format!("Open “{name}” in File Explorer"), CMD_STACK_FOLDER));
        self.stack_dir = dir.to_string();
        self.stack_paths = entries.into_iter().map(|(_, p)| p).collect();
        let gap = (10.0 * self.scale) as i32;
        let (ax, ay) = self.dock.item_anchor(i);
        self.menu_ctx = Some(MenuCtx::Item(self.dock.items[i].key.clone()));
        self.menu.show(&self.gfx, &self.pal, items, (ax, ay - gap), true, true, self.mon, self.scale);
        self.start_anim();
    }

    // ------------------------------------------------------------ drag and drop onto the dock

    /// The program that opens files dropped on item `i`: its exe (a .lnk pin is resolved) or,
    /// for a Store app, its AUMID. Cached per drag (resolving a shortcut reads it from disk).
    fn open_with(&mut self, i: usize) -> Option<OpenWith> {
        let key = self.dock.items[i].key.clone();
        if let Some(v) = self.drop_open.get(&key) {
            return v.clone();
        }
        let v = match self.dock.items[i].launch.clone() {
            Launch::Aumid(a) => Some(OpenWith::Aumid(a)),
            Launch::Path(p) if p.to_lowercase().ends_with(".exe") => Some(OpenWith::Exe(p)),
            Launch::Path(p) if p.to_lowercase().ends_with(".lnk") => match sysinfo::resolve_lnk(&p) {
                Some(t) if t.to_lowercase().ends_with(".exe") => Some(OpenWith::Exe(t)),
                // A Store app's shortcut resolves to its AUMID (never a path).
                Some(t) if !t.contains('\\') && t.contains('!') => Some(OpenWith::Aumid(t)),
                _ => None,
            },
            _ => None,
        };
        self.drop_open.insert(key, v.clone());
        v
    }

    /// What the dock does with files dropped on item `i` (None = refuses them).
    fn drop_effect(&mut self, i: Option<usize>) -> windows::Win32::System::Ole::DROPEFFECT {
        use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE};
        let Some(i) = i else { return DROPEFFECT_NONE };
        if self.drop_files.is_empty() {
            return DROPEFFECT_NONE;
        }
        let it = &self.dock.items[i];
        match (it.kind, it.launch.clone()) {
            (Kind::Trash, _) => DROPEFFECT_MOVE,
            (_, Launch::Path(p)) if std::path::Path::new(&p).is_dir() => {
                // Like Explorer: same volume moves, another volume copies; Shift / Ctrl force it.
                let (shift, ctrl) = (self.drop_keys & MK_SHIFT.0 != 0, self.drop_keys & MK_CONTROL.0 != 0);
                if shift || (!ctrl && shell::same_volume(&self.drop_files[0], &p)) {
                    DROPEFFECT_MOVE
                } else {
                    DROPEFFECT_COPY
                }
            }
            _ if self.open_with(i).is_some() => DROPEFFECT_COPY,
            _ => DROPEFFECT_NONE,
        }
    }

    /// Where dragged files would land at dock-local (x, y), and the drop effect. Over the
    /// middle of an icon that takes them: that icon; elsewhere on the dock, apps and folders
    /// are pinned at the gap (macOS "drag into the Dock to add").
    fn drop_at(&mut self, x: f32, y: f32) -> (DropAt, windows::Win32::System::Ole::DROPEFFECT) {
        use windows::Win32::System::Ole::{DROPEFFECT_LINK, DROPEFFECT_NONE};
        if self.drop_files.is_empty() {
            return (DropAt::None, DROPEFFECT_NONE);
        }
        let Some((over, slot)) = self.dock.drop_spot(x, y) else { return (DropAt::None, DROPEFFECT_NONE) };
        if let Some((i, frac)) = over {
            let eff = self.drop_effect(Some(i));
            let middle = (0.25..=0.75).contains(&frac);
            if eff != DROPEFFECT_NONE && (middle || !self.drop_pinnable || self.dock.items[i].kind == Kind::Trash) {
                return (DropAt::Item(i), eff);
            }
        }
        if self.drop_pinnable {
            (DropAt::Gap(slot), DROPEFFECT_LINK)
        } else {
            (DropAt::None, DROPEFFECT_NONE)
        }
    }

    fn dock_drop(&mut self, ev: DropEv) -> windows::Win32::System::Ole::DROPEFFECT {
        use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_NONE};
        if self.game_mode {
            return DROPEFFECT_NONE;
        }
        match ev {
            DropEv::Enter(files, x, y) => {
                self.drop_open.clear();
                self.drop_pinnable = !files.is_empty()
                    && files.len() <= 16
                    && files.iter().all(|f| {
                        let l = f.to_lowercase();
                        l.ends_with(".exe") || l.ends_with(".lnk") || std::path::Path::new(f).is_dir()
                    });
                self.drop_files = files;
                if self.dock.wants_hidden() {
                    // Dragging to the hidden dock brings it up (macOS).
                    self.revealed = true;
                    self.update_dock_visibility();
                }
                self.dock_drop(DropEv::Over(x, y))
            }
            DropEv::Over(x, y) => {
                let (lx, ly) = ((x - self.dock.geo.ov_x) as f32, (y - self.dock.geo.ov_y) as f32);
                self.dock.on_move(lx, ly);
                let (at, eff) = self.drop_at(lx, ly);
                self.dock.drop_hl = match at {
                    DropAt::Item(i) => Some(i),
                    _ => None,
                };
                self.dock.drop_gap = match at {
                    DropAt::Gap(k) => Some(k),
                    _ => None,
                };
                self.render_dock();
                self.start_anim();
                eff
            }
            DropEv::Leave => {
                self.drop_files.clear();
                self.drop_open.clear();
                self.dock.drop_hl = None;
                self.dock.drop_gap = None;
                self.dock.on_leave();
                self.render_dock();
                self.arm_conceal(400);
                self.start_anim();
                DROPEFFECT_NONE
            }
            DropEv::Drop(x, y) => {
                let (lx, ly) = ((x - self.dock.geo.ov_x) as f32, (y - self.dock.geo.ov_y) as f32);
                let (at, mut eff) = self.drop_at(lx, ly);
                let files = std::mem::take(&mut self.drop_files);
                self.dock.drop_hl = None;
                self.dock.drop_gap = None;
                match at {
                    DropAt::Item(i) => {
                        let it = &self.dock.items[i];
                        let (kind, launch) = (it.kind, it.launch.clone());
                        match (kind, launch) {
                            // Done on a worker after this returns: the source must not delete the
                            // files for a "move" before they got there, so it is told "copy".
                            (Kind::Trash, _) => {
                                shell::file_op(files, None, shell::FileOp::Trash, self.dock.fg);
                                eff = DROPEFFECT_COPY;
                            }
                            (_, Launch::Path(p)) if std::path::Path::new(&p).is_dir() => {
                                let op = if eff == DROPEFFECT_COPY { shell::FileOp::Copy } else { shell::FileOp::Move };
                                shell::file_op(files, Some(p), op, self.dock.fg);
                                eff = DROPEFFECT_COPY;
                            }
                            _ => {
                                match self.open_with(i) {
                                    // Open the files with this app (each quoted).
                                    Some(OpenWith::Exe(p)) => {
                                        let args = files.iter().map(|f| format!("\"{f}\"")).collect::<Vec<_>>().join(" ");
                                        defer(move || {
                                            shell::shell_open(&p, Some(&args));
                                        });
                                    }
                                    Some(OpenWith::Aumid(a)) => shell::open_files_with_app(a, files),
                                    None => {}
                                }
                                self.dock.start_bounce(i, false);
                            }
                        }
                    }
                    DropAt::Gap(k) => {
                        let mut at = k;
                        for f in &files {
                            at = self.dock.insert_pin(f, at);
                        }
                        self.cfg.pins = self.dock.pin_specs();
                        self.cfg.save();
                        self.relayout_dock();
                        // Running windows of a newly pinned app move onto its pin.
                        self.one_shot(TIMER_RESCAN, 150);
                    }
                    DropAt::None => {}
                }
                self.drop_open.clear();
                self.dock.on_leave();
                self.render_dock();
                self.arm_conceal(600);
                self.start_anim();
                eff
            }
        }
    }

    // ------------------------------------------------------------ Settings window

    fn open_settings(&mut self, pane: crate::ui::settings::Pane) {
        if self.game_mode {
            return;
        }
        if let Some(st) = &mut self.settings {
            st.pane = pane;
            self.refresh_settings(false);
            shell::activate_window(self.settings.as_ref().map(|s| s.hwnd).unwrap_or_default());
            return;
        }
        match crate::ui::settings::Settings::open(&self.gfx, pane, self.mon, self.scale, self.pal.dark) {
            Ok(st) => {
                let h = st.hwnd;
                self.settings = Some(st);
                self.refresh_settings(true);
                unsafe {
                    let _ = ShowWindow(h, SW_SHOWNORMAL);
                }
                shell::activate_window(h);
            }
            Err(e) => log(&format!("settings window: {e}")),
        }
    }

    fn close_settings(&mut self) {
        if let Some(mut st) = self.settings.take() {
            st.close();
        }
    }

    fn refresh_settings(&mut self, center: bool) {
        let extra = crate::ui::settings::Extra { autostart: shell::autostart_enabled() };
        let dark = self.pal.dark;
        if let Some(st) = &mut self.settings {
            unsafe {
                let d: BOOL = dark.into();
                let _ = DwmSetWindowAttribute(st.hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &d as *const _ as *const _, 4);
            }
            st.refresh(&self.gfx, &self.cfg, &extra, self.mon, center);
        }
    }

    fn settings_outcome(&mut self, out: crate::ui::settings::Outcome) {
        use crate::ui::settings::Outcome;
        match out {
            Outcome::None => {}
            Outcome::Close => self.close_settings(),
            Outcome::Pane => self.refresh_settings(false),
            Outcome::Set(a, fin) => {
                self.apply_setting(a, fin);
                self.refresh_settings(false);
            }
        }
    }

    /// One Settings control changed. Everything applies at once (no OK/Apply, HIG).
    fn apply_setting(&mut self, a: crate::ui::settings::Act, fin: bool) {
        use crate::config::{Accent, Theme, Tri};
        use crate::ui::settings::Act;
        match a {
            Act::Theme(k) => {
                self.cfg.theme = [Theme::Auto, Theme::Light, Theme::Dark][k.min(2) as usize];
                self.cfg.save();
                self.apply_palette();
            }
            Act::Accent(k) => {
                self.cfg.accent = [Accent::Auto, Accent::System, Accent::Blue][k.min(2) as usize];
                self.cfg.save();
                self.apply_palette();
            }
            Act::Glass(v) => {
                self.cfg.glass_tint = (v * 100.0).round() / 100.0;
                if fin {
                    self.cfg.save();
                }
                self.palette_drag = !fin;
                self.apply_palette();
                self.palette_drag = false;
            }
            Act::ReduceMotion(k) => {
                self.cfg.reduce_motion = [Tri::Auto, Tri::On, Tri::Off][k.min(2) as usize];
                self.cfg.save();
                self.apply_palette();
            }
            Act::Autostart => shell::set_autostart(!shell::autostart_enabled()),
            Act::HideTaskbar => {
                self.cfg.hide_taskbar = !self.cfg.hide_taskbar;
                self.cfg.save();
                if self.cfg.hide_taskbar {
                    shell::hide_taskbar();
                } else {
                    shell::restore_taskbar();
                }
                self.sync_tray_host();
                self.refresh_tray();
                self.render_bar();
            }
            Act::TrayHost => {
                self.cfg.tray_host = !self.cfg.tray_host;
                self.cfg.save();
                self.sync_tray_host();
                self.refresh_tray();
                self.render_bar();
            }
            Act::IconSize(v) => {
                self.cfg.icon_size = v.round();
                self.relayout_dock();
                self.render_dock();
                self.start_anim();
                if fin {
                    self.cfg.save();
                    self.set_appbar_positions();
                }
            }
            Act::MagOn => {
                if self.cfg.magnification > 1.01 {
                    self.last_mag = self.cfg.magnification;
                    self.cfg.magnification = 1.0;
                } else {
                    self.cfg.magnification = self.last_mag.max(1.2);
                }
                self.save_and_apply();
            }
            Act::Mag(v) => {
                self.cfg.magnification = (v * 100.0).round() / 100.0;
                self.last_mag = self.cfg.magnification;
                self.relayout_dock();
                self.render_dock();
                if fin {
                    self.cfg.save();
                }
            }
            Act::DockMode(k) => {
                let cmd = [CMD_MODE_SMART, CMD_MODE_ALWAYS, CMD_MODE_AUTOHIDE][k.min(2) as usize];
                self.command(cmd, 0, &MenuCtx::DockBg);
            }
            Act::Reveal(v) => {
                self.cfg.reveal_delay_ms = v.clamp(0.0, 2000.0) as u32;
                if fin {
                    self.cfg.save();
                }
            }
            Act::Minimize(k) => self.command(if k == 0 { CMD_TOGGLE_GENIE } else { CMD_SCALE_EFFECT }, 0, &MenuCtx::DockBg),
            Act::Previews => self.command(CMD_TOGGLE_PREVIEWS, 0, &MenuCtx::DockBg),
            Act::Squircle(k) => {
                self.cfg.squircle_icons = k == 1;
                self.save_and_apply();
            }
            Act::MenuBar => {
                self.cfg.menubar = !self.cfg.menubar;
                self.cfg.save();
                // The menu bar's windows are built once at startup: a fresh instance takes over.
                self.restart();
            }
            Act::BarSize(k) => {
                self.cfg.menubar_height = [22.0, 24.0, 28.0][k.min(2) as usize];
                self.cfg.save();
                self.layout_all();
                self.update_wallpaper_tone();
                self.render_all();
            }
            Act::BarMatch => {
                self.cfg.menubar_match = !self.cfg.menubar_match;
                self.cfg.save();
                self.retarget_location_hook();
                self.bar_fill(true);
            }
            Act::BarGlass => {
                self.cfg.menubar_glass = !self.cfg.menubar_glass;
                self.cfg.save();
                self.layout_all();
                self.show_all(!self.game_mode);
                self.update_wallpaper_tone();
                self.render_bar();
            }
            Act::BatteryPct => {
                self.cfg.battery_percent = !self.cfg.battery_percent;
                self.cfg.save();
                if let Some(b) = &mut self.bar {
                    b.show_percent = self.cfg.battery_percent;
                }
                self.render_bar();
            }
            Act::RemoveGame(i) => {
                if i < self.cfg.games.len() {
                    self.cfg.games.remove(i);
                    self.cfg.save();
                    self.game_listed = None;
                }
            }
            Act::AddGame => self.add_game_menu(),
            Act::EditConfig => defer(|| global_command(CMD_EDIT_CONFIG_FILE)),
            Act::EditWorkflow => defer(|| {
                crate::features::settings::ensure_file();
                shell::shell_open(&crate::features::settings::path().to_string_lossy(), None);
            }),
            Act::OpenFolder => {
                let d = crate::config::dir().to_string_lossy().into_owned();
                defer(move || {
                    shell::shell_open(&d, None);
                });
            }
        }
    }

    /// Settings > Games > Add Running App…: exe names of running apps with a window, from the
    /// Toolhelp snapshot (names only: a game is never opened, Safety rule 3).
    fn add_game_menu(&mut self) {
        let Some(anchor) = self.settings.as_ref().and_then(|s| s.add_chip_screen()) else { return };
        let mut names: Vec<String> = Vec::new();
        self.procs.begin_pass();
        for h in sysinfo::enum_app_windows() {
            if let Some(n) = self.procs.name(sysinfo::window_pid(h)) {
                let n = n.to_lowercase();
                if !names.contains(&n) && !self.cfg.games.contains(&n) && n != "explorer.exe" && n != "applicationframehost.exe" {
                    names.push(n);
                }
            }
        }
        names.sort();
        let mut items: Vec<MenuItem> = names.iter().enumerate().map(|(k, n)| MenuItem::new(n.clone(), CMD_ADD_GAME).data(k as isize)).collect();
        if items.is_empty() {
            items.push(MenuItem::new("No Other Running Apps", 0).enabled(false));
        }
        self.game_candidates = names;
        self.menu_ctx = Some(MenuCtx::DockBg);
        self.menu.show(&self.gfx, &self.pal, items, (anchor.x, anchor.y), false, false, self.mon, self.scale);
        self.start_anim();
    }

    // ------------------------------------------------------------ tray host (ADR-009)

    /// Tray hosting is on while the Windows taskbar is hidden and the menu bar exists.
    fn sync_tray_host(&mut self) {
        let want = self.cfg.tray_host && self.cfg.hide_taskbar && self.bar.is_some();
        if want && !crate::system::tray::running() {
            crate::system::tray::start(self.dock.fg, (16.0 * self.scale).round() as i32);
        } else if !want && crate::system::tray::running() {
            crate::system::tray::stop();
            self.refresh_tray();
        }
    }

    /// Is this tray icon shown in the menu bar? Pinned by the user, or shown on the Windows
    /// taskbar ("promoted") and not taken out by the user.
    fn tray_shown(&self, ic: &crate::system::tray::TrayIcon) -> bool {
        self.cfg.tray_pins.contains(&ic.pin_key) || (ic.promoted && !self.cfg.tray_hidden.contains(&ic.pin_key))
    }

    /// (in the menu bar, in order; in the overflow menu).
    fn tray_split(&self) -> (Vec<crate::system::tray::TrayIcon>, Vec<crate::system::tray::TrayIcon>) {
        let all = crate::system::tray::icons();
        let (mut shown, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|ic| self.tray_shown(ic));
        let pos = |ic: &crate::system::tray::TrayIcon| self.cfg.tray_pins.iter().position(|p| *p == ic.pin_key).unwrap_or(usize::MAX);
        shown.sort_by_key(|ic| (pos(ic), ic.id));
        (shown, rest)
    }

    /// Take the tray icons into the bar. true = what the bar shows changed (ids, pixels via
    /// `gen`, or the overflow chevron).
    fn refresh_tray(&mut self) -> bool {
        let (shown, rest) = self.tray_split();
        let running = crate::system::tray::running();
        let Some(b) = &mut self.bar else { return false };
        let drawn = shown.iter().filter(|ic| ic.pixels.is_some()).count();
        let same = b.tray.len() == drawn && b.tray.iter().zip(shown.iter().filter(|ic| ic.pixels.is_some())).all(|(a, ic)| a.id == ic.id && a.gen == ic.gen);
        let more = running && (!rest.is_empty() || drawn > 0);
        if same && more == b.tray_more {
            return false;
        }
        b.tray = shown
            .into_iter()
            .filter_map(|ic| ic.pixels.clone().map(|px| crate::ui::bar::BarTray { id: ic.id, gen: ic.gen, px }))
            .collect();
        b.tray_more = running && (!rest.is_empty() || !b.tray.is_empty());
        true
    }

    /// Icons for the overflow strip: everything not in the menu bar (or that didn't fit).
    fn strip_icons(&self) -> Vec<crate::ui::traystrip::StripIcon> {
        let (shown, rest) = self.tray_split();
        let dropped: Vec<u64> = self.bar.as_ref().map(|b| b.tray_dropped.clone()).unwrap_or_default();
        shown
            .iter()
            .filter(|ic| dropped.contains(&ic.id))
            .chain(rest.iter())
            .filter_map(|ic| {
                ic.pixels.clone().map(|px| crate::ui::traystrip::StripIcon { id: ic.id, px, name: ic.name(), pinned: self.tray_shown(ic) })
            })
            .collect()
    }

    fn strip_place(&self) -> (i32, i32) {
        match &self.bar {
            Some(b) => (b.seg_screen_right(Seg::TrayMore) + (6.0 * self.scale) as i32, b.y + b.h + (4.0 * self.scale) as i32),
            None => (self.mon.right - 8, self.mon.top + 30),
        }
    }

    fn toggle_strip(&mut self) {
        if self.strip.open {
            self.close_strip();
            return;
        }
        self.close_menu(false);
        self.close_panel(false);
        let icons = self.strip_icons();
        let (right, top) = self.strip_place();
        self.strip.show(&self.gfx, &self.pal, icons, right, top, self.mon, self.scale, true);
        if let Some(b) = &mut self.bar {
            b.active = Some(Seg::TrayMore);
        }
        self.render_bar();
        self.start_anim();
    }

    fn close_strip(&mut self) {
        if !self.strip.open {
            return;
        }
        self.strip.hide();
        if let Some(b) = &mut self.bar {
            if b.active == Some(Seg::TrayMore) {
                b.active = None;
            }
        }
        self.render_bar();
    }

    fn strip_mouse(&mut self, msg: u32, x: f32, y: f32) {
        use crate::ui::traystrip::StripEv;
        match self.strip.on_mouse(&self.gfx, &self.pal, msg, x, y) {
            StripEv::None => {}
            // A single click stays open (a double click may follow); the strip closes when the
            // app's window comes to the front.
            StripEv::Click(id, at) => crate::system::tray::click(id, false, at),
            StripEv::Double(id, at) => {
                crate::system::tray::dbl(id, at);
                self.close_strip();
            }
            StripEv::Right(id, at) => {
                self.close_strip();
                crate::system::tray::click(id, true, at);
            }
            StripEv::TogglePin(id) => {
                self.toggle_tray_pin(id);
                let icons = self.strip_icons();
                let (right, top) = self.strip_place();
                self.strip.show(&self.gfx, &self.pal, icons, right, top, self.mon, self.scale, true);
            }
            StripEv::More(at) => {
                self.close_strip();
                let items = self.tray_menu_items();
                self.menu_ctx = Some(MenuCtx::Bar(Seg::TrayMore));
                if let Some(b) = &mut self.bar {
                    b.active = Some(Seg::TrayMore);
                }
                self.menu.show(&self.gfx, &self.pal, items, (at.x, at.y + (4.0 * self.scale) as i32), false, false, self.mon, self.scale);
                self.render_bar();
                self.start_anim();
            }
        }
    }

    fn toggle_tray_pin(&mut self, id: u64) {
        let Some(ic) = crate::system::tray::icons().into_iter().find(|ic| ic.id == id) else { return };
        let key = ic.pin_key.clone();
        if self.tray_shown(&ic) {
            self.cfg.tray_pins.retain(|p| *p != key);
            if ic.promoted && !self.cfg.tray_hidden.contains(&key) {
                self.cfg.tray_hidden.push(key);
            }
        } else {
            self.cfg.tray_hidden.retain(|p| *p != key);
            if !self.cfg.tray_pins.contains(&key) {
                self.cfg.tray_pins.push(key);
            }
        }
        self.cfg.save();
        self.refresh_tray();
        self.render_bar();
    }

    /// The strip's "…" menu: which icons show in the menu bar (checkmarks), and Windows' page.
    fn tray_menu_items(&self) -> Vec<MenuItem> {
        use crate::ui::menu::MenuIcon;
        let (shown, rest) = self.tray_split();
        let mut all: Vec<_> = shown.iter().chain(rest.iter()).collect();
        all.sort_by_key(|ic| ic.name().to_lowercase());
        let mut v = vec![MenuItem::header("Show in Menu Bar")];
        for ic in all {
            let mut it = MenuItem::new(ic.name(), CMD_TRAY_PIN).data(ic.id as isize).checked(self.tray_shown(ic));
            if let Some(px) = &ic.pixels {
                it = it.icon(MenuIcon::Image(px.clone()));
            }
            v.push(it);
        }
        if v.len() == 1 {
            v.push(MenuItem::new("No Icons", 0).enabled(false));
        }
        v.push(MenuItem::sep());
        v.push(MenuItem::new("Taskbar Settings…", CMD_TRAY_SETTINGS));
        v
    }

    fn on_foreground(&mut self) {
        // Stay the first Shell_TrayWnd (event-driven, never a timer: Safety rule 6).
        crate::system::tray::reassert();
        let fg = unsafe { GetForegroundWindow() };
        if sysinfo::is_desktop_switcher(fg) {
            self.start_vd_switch(fg);
        }
        // An app came to the front (often because of a tray click): the strip has done its job.
        if self.strip.open {
            let fg = unsafe { GetForegroundWindow() };
            if !fg.is_invalid() && !self.is_own(fg) {
                self.close_strip();
            }
        }
        if self.cfg.hide_taskbar && shell::taskbar_visible() {
            shell::hide_taskbar();
        }
        self.evaluate_game_mode();
        self.one_shot(TIMER_GAME1, 1000);
        self.one_shot(TIMER_GAME2, 3500);
        if !self.game_mode {
            self.retarget_location_hook();
            self.evaluate_cover();
            self.lens_check(true);
            self.check_flyout();
            if self.update_app_name() {
                self.render_bar();
            }
            // Active and inactive title bars differ: look again once the new front app repainted.
            self.bar_fill(false);
            self.one_shot(TIMER_FILL, 90);
        }
    }

    /// Is a Windows flyout in front? (Quick Settings, Notifications, Search)
    fn flyout_place(&mut self, fg: HWND) -> Option<flyout::Place> {
        if fg.is_invalid() || self.is_own(fg) {
            return None;
        }
        let procs = &mut self.procs;
        flyout::classify(fg, || procs.name(sysinfo::window_pid(fg)))
    }

    fn check_flyout(&mut self) {
        let fg = unsafe { GetForegroundWindow() };
        // Focus moving inside a flyout that is already being placed: nothing to do.
        if matches!(self.fly.active, Some((a, _)) if a == fg) {
            return;
        }
        if self.flyout_place(fg).is_some() {
            self.check_flyout_hwnd(fg);
        }
    }

    /// A window was shown / uncloaked: if it's a flyout, (re)start placing it — also when it
    /// is the same window as before (flyout hosts are reused, reopened ones need placing again).
    fn check_flyout_hwnd(&mut self, h: HWND) {
        let place = self.flyout_place(h);
        if place.is_some() && crate::util::debug() {
            let name = self.procs.name(sysinfo::window_pid(h)).unwrap_or_default();
            log(&format!("flyout? {:?} class={} proc={} -> {:?}", h.0, sysinfo::class_name(h), name, place));
        }
        if let Some(place) = place {
            self.fly.start(h, place);
            // Use the cached size right away (instant), then re-measure on the timer.
            self.adjust_flyout(false);
            // Measured before: wait for the slide-in animation before re-measuring.
            let first = if self.fly.known(h) { 450 } else { 40 };
            if self.fly.known(h) {
                self.fly.ticks = 5;
            }
            self.one_shot(TIMER_FLYOUT, first);
        }
    }

    fn flyout_visible(h: HWND) -> bool {
        unsafe { IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() && !sysinfo::is_cloaked(h) }
    }

    fn adjust_flyout(&mut self, measure: bool) {
        let Some((h, place)) = self.fly.active else { return };
        // The flyout's own monitor. Menu bar + dock live on the primary one only: elsewhere
        // just use that monitor's work area with a small margin (and its own DPI).
        if let Some((mon, work, s)) = flyout::monitor_of(h) {
            if mon != self.mon {
                let top = work.top + (8.0 * s) as i32;
                self.fly.adjust(h, place, work, top, s, measure);
                return;
            }
        }
        let top = match &self.bar {
            Some(b) => b.y + b.h + (6.0 * self.scale) as i32,
            None => self.mon.top + (8.0 * self.scale) as i32,
        };
        // Work area = screen minus menu bar & dock (flyouts never cover the dock).
        let mut area = self.mon;
        if self.cfg.dock_mode == DockMode::Always || !self.dock.wants_hidden() {
            area.bottom -= self.dock.geo.reserve();
        }
        self.fly.adjust(h, place, area, top, self.scale, measure);
    }

    fn update_app_name(&mut self) -> bool {
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_invalid() || self.is_own(fg) || self.flyout_place(fg).is_some() {
            return false;
        }
        let root = unsafe { GetAncestor(fg, GA_ROOTOWNER) };
        let root = if root.is_invalid() { fg } else { root };
        if !sysinfo::is_shell_window(root) && unsafe { !IsWindowVisible(root).as_bool() || sysinfo::is_cloaked(root) } {
            return false;
        }
        self.last_fg = root;
        let name = if sysinfo::is_shell_window(root) {
            "File Explorer".to_string()
        } else if let Some(i) = self.dock.find_by_hwnd(root) {
            self.dock.items[i].name.clone()
        } else {
            let pid = sysinfo::window_pid(root);
            let cfg = &self.cfg;
            let info = self.procs.info(pid, |n| cfg.protect(n));
            // A Store app's frame belongs to ApplicationFrameHost; its title is the app's name
            // ("Calculator", or "Photos - img.jpg": the app is the last part).
            let title = sysinfo::window_title(root);
            let store = info.name.eq_ignore_ascii_case("applicationframehost.exe");
            match &info.path {
                _ if store && !title.trim().is_empty() => title.rsplit(" - ").next().unwrap_or(&title).trim().to_string(),
                Some(p) => sysinfo::exe_display_name(p),
                None => sysinfo::file_stem(&info.name),
            }
        };
        let titles = self.update_menu_source();
        match &mut self.bar {
            Some(b) if b.app_name != name || titles => {
                b.app_name = name;
                true
            }
            _ => false,
        }
    }

    fn on_shellhook(&mut self, code: u32, hwnd: HWND) {
        match code {
            1 | 2 | 13 => {
                self.one_shot(TIMER_RESCAN, 100);
                self.one_shot(TIMER_RESCAN_LATE, 1500);
            }
            // HSHELL_FLASH: repeats while the window flashes; the dock bounces once per request.
            0x8006 => {
                let active = unsafe {
                    let fg = GetForegroundWindow();
                    fg == hwnd || GetAncestor(fg, GA_ROOTOWNER) == hwnd
                };
                if active {
                    return;
                }
                if let Some(i) = self.dock.find_by_hwnd(hwnd) {
                    // A hidden dock comes up for a moment so the bounce is seen (macOS).
                    if self.dock.wants_hidden() && !self.game_mode && !self.revealed {
                        self.revealed = true;
                        self.update_dock_visibility();
                        self.arm_conceal(2600);
                    }
                    if self.dock.start_bounce(i, true) {
                        self.render_dock();
                        self.start_anim();
                    }
                }
            }
            // HSHELL_WINDOWACTIVATED / HSHELL_RUDEAPPACTIVATED: the request is answered.
            4 | 0x8004 => {
                if self.dock.stop_attention_for(hwnd) {
                    self.render_dock();
                    self.start_anim();
                }
            }
            _ => {}
        }
    }

    fn on_timer(&mut self, id: usize) {
        match id {
            TIMER_FILL | TIMER_FILL2 | TIMER_FILL3 => {
                self.kill(id);
                self.bar_fill(true);
            }
            TIMER_FILL_CHECK => {
                self.kill(id);
                self.bar_fill(false);
            }
            TIMER_VDSWITCH => {
                // Only while a switch is under way (a swipe can be held): is the switcher still up?
                let h = HWND(self.vd_switcher as *mut _);
                let up = unsafe {
                    let mut c = 0u32;
                    IsWindow(Some(h)).as_bool()
                        && IsWindowVisible(h).as_bool()
                        && !(DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut c as *mut _ as *mut _, 4).is_ok() && c != 0)
                };
                self.vd_ticks += 1;
                if !up || self.vd_ticks > 100 {
                    self.kill(id);
                    self.end_vd_switch();
                }
            }
            TIMER_LOCATION => {
                self.kill(id);
                self.on_location();
            }
            TIMER_MOVE_END => {
                self.kill(id);
                let h = std::mem::take(&mut self.move_end);
                self.on_move_end(HWND(h as *mut _));
            }
            TIMER_GPU_IDLE => {
                self.kill(id);
                // Snapshots of windows closed while minimized (no destroy event reaches us).
                self.genie.prune_dead();
                if !self.genie.active() {
                    self.genie.release_gpu();
                } else {
                    // Still in use (its end re-arms this too): look again later.
                    self.one_shot(TIMER_GPU_IDLE, 8000);
                }
            }
            TIMER_MENU_PEEK => {
                self.kill(id);
                self.close_menu(false);
            }
            TIMER_RESCAN | TIMER_RESCAN_LATE => {
                self.kill(id);
                if self.genie.active() {
                    // A rescan takes tens of ms on this thread: never in the middle of a genie.
                    self.one_shot(id, 120);
                    return;
                }
                self.rescan();
                // Newly listed windows (just opened apps): get the capture view ready for them.
                if self.cfg.genie {
                    self.evaluate_cover();
                }
            }
            crate::features::TIMER_UI_SHOW => {
                self.kill(id);
                self.restore_ui();
            }
            TIMER_CLOCK => {
                self.arm_clock();
                self.wf.minute_tick();
                self.render_bar();
            }
            TIMER_GAME1 | TIMER_GAME2 => {
                self.kill(id);
                self.evaluate_game_mode();
            }
            TIMER_RELAYOUT => {
                self.kill(id);
                self.on_display_change();
            }
            TIMER_KEYS => {
                self.kill(id);
                let keys = std::mem::take(&mut self.pending_keys);
                if !keys.is_empty() && !self.game_mode {
                    // A chord ("Ctrl+K Ctrl+O") is several combos in a row.
                    for combo in keys.split(|&k| k == appmenus::KEY_SEP).filter(|c| !c.is_empty()) {
                        shell::send_combo(combo);
                    }
                }
            }
            TIMER_PANEL_LOAD => {
                self.kill(id);
                self.panel.load_slow(&self.gfx, &self.pal);
            }
            TIMER_PANEL_REFRESH => {
                self.kill(id);
                if self.panel.open {
                    self.panel.refresh(&self.gfx, &self.pal);
                    if let Some(ms) = self.panel.want_refresh.take() {
                        self.one_shot(TIMER_PANEL_REFRESH, ms);
                    }
                    if self.panel.take_anim() {
                        self.start_anim();
                    }
                }
            }
            TIMER_PANEL_BRIGHT => {
                self.kill(id);
                self.bright_armed = false;
                self.panel.flush_brightness();
            }
            TIMER_PANEL_WATCH => {
                // Only runs while a panel is open but could not be activated (see open_panel).
                let bar = self.bar.as_ref().map(|b| RECT { left: b.x, top: b.y, right: b.x + b.w, bottom: b.y + b.h });
                match self.panel.focus_tick(bar) {
                    crate::ui::panel::FocusTick::Keep => {}
                    crate::ui::panel::FocusTick::Stop => self.kill(id),
                    crate::ui::panel::FocusTick::Close => {
                        self.kill(id);
                        self.close_panel(false);
                    }
                }
            }
            TIMER_REVEAL => {
                self.kill(id);
                let (x, y) = self.cursor_local();
                if self.dock.wants_hidden() && !self.game_mode && self.dock.in_hot_zone(x, y) {
                    self.revealed = true;
                    self.update_dock_visibility();
                    self.arm_conceal(900);
                }
            }
            TIMER_CONCEAL => {
                self.kill(id);
                if !self.revealed {
                    return;
                }
                let menu_on_dock = self.menu.is_open() && matches!(self.menu_ctx, Some(MenuCtx::Item(_)) | Some(MenuCtx::DockBg));
                if self.cursor_over_dock() || menu_on_dock || self.preview.open {
                    self.arm_conceal(450);
                } else {
                    self.revealed = false;
                    self.update_dock_visibility();
                }
            }
            TIMER_PREVIEW => {
                self.kill(id);
                let Some(key) = self.preview_wait.take() else { return };
                if let Some(i) = self.dock.hovered() {
                    if self.dock.items[i].key == key {
                        self.open_preview(i);
                    }
                }
            }
            TIMER_PREVIEW_HIDE => {
                self.kill(id);
                let mut p = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut p);
                }
                let on_icon = self.dock.hovered().map(|i| self.dock.items[i].key == self.preview.key).unwrap_or(false);
                if !self.preview.contains_screen(p) && !on_icon {
                    self.close_preview();
                }
            }
            TIMER_FLYOUT => {
                self.kill(id);
                let Some((h, _)) = self.fly.active else { return };
                if !Self::flyout_visible(h) || self.game_mode {
                    // Cleared, so the next show of this (reused) window is placed again.
                    self.fly.stop();
                    return;
                }
                // Full PrintWindow measures only until the size is stable, then a cheap
                // window-rect check decides (see Flyouts::should_measure).
                let measure = self.fly.should_measure(h);
                self.adjust_flyout(measure);
                if let Some(next) = self.fly.next_delay() {
                    self.one_shot(TIMER_FLYOUT, next);
                }
            }
            _ => {}
        }
    }

    fn on_appbar(&mut self, code: u32, lp: isize) {
        match code {
            // While a genie runs the report might be its own overlay (it never covers a whole
            // monitor, but be safe): a foreground window really covering its monitor is a game now;
            // otherwise keep the report and decide shortly after the animation (see frame()).
            ABN_FULLSCREENAPP if lp != 0 && self.genie.active() => {
                self.abn_fullscreen = true;
                let fg = unsafe { GetForegroundWindow() };
                if !fg.is_invalid() && !self.is_own(fg) && covers_monitor(fg) {
                    self.evaluate_game_mode();
                } else {
                    self.genie.defer_fullscreen();
                }
            }
            ABN_FULLSCREENAPP => {
                self.abn_fullscreen = lp != 0;
                self.evaluate_game_mode();
            }
            ABN_POSCHANGED => self.set_appbar_positions(),
            _ => {}
        }
    }

    /// Resolution, DPI, refresh rate or monitor set changed (also after resume / DWM restart).
    fn on_display_change(&mut self) {
        set_frame_period(self.cfg.max_fps);
        // A new display / adapter state: the GPU genie gets another chance.
        self.genie.reset_gpu_failures();
        // Menus and previews are anchored to the old geometry: close them.
        self.close_menu(false);
        self.menu.hide_now();
        self.close_strip();
        self.close_preview();
        self.layout_all();
        // Tray icons are copied at the bar's pixel size: a new scale asks the apps again.
        crate::system::tray::set_icon_px((16.0 * self.scale).round() as i32);
        // Composition visuals can come back empty after a display or DWM reset.
        if let Some(b) = self._backdrop.as_ref() {
            b.rebuild_effects();
        }
        // New monitors / a reset device: the liquid renderer starts over.
        if !self.game_mode {
            crate::ui::liquid::restart();
        }
        self.recover_glass();
        if let Some(s) = self.panel_seg.filter(|_| self.panel.open) {
            // Re-anchor the open panel under its menu-bar icon at the new size.
            self.open_panel(s);
        }
        self.update_wallpaper_tone();
        self.cover = self.compute_cover();
        self.lens_check(true);
        self.update_dock_visibility();
        self.render_all();
        self.start_anim();
    }

    /// Give every glass host fresh composition objects (and the liquid renderer, if it runs).
    fn recover_glass(&mut self) {
        let bd = self._backdrop.as_ref();
        self.dock.host.recover(bd);
        if let Some(b) = &mut self.bar {
            b.host.recover(bd);
        }
        self.menu.recover(bd);
        self.strip.host.recover(bd);
        self.panel.host.recover(bd);
        self.preview.host.recover(bd);
        crate::ui::spotlight::recover(bd);
        crate::ui::dialog::recover(bd);
        self.genie.recover_glass(bd);
    }

    fn on_taskbar_created(&mut self) {
        // Our own tray host asked the apps to re-add their icons: nothing restarted.
        if crate::system::tray::own_broadcast_recent() {
            return;
        }
        if self.cfg.hide_taskbar {
            shell::hide_taskbar();
        } else if shell::taskbar_state_saved() {
            // A restore failed earlier because Explorer was restarting: finish it now.
            shell::restore_taskbar();
        }
        self.register_appbars();
        self.set_appbar_positions();
        unsafe {
            let _ = RegisterShellHookWindow(self.dock.fg);
        }
        self.one_shot(TIMER_RESCAN, 500);
    }

    /// Genie minimize/restore is on and Reduce Motion is off (HIG: with Reduce Motion, windows
    /// minimize without the warp; the system minimize animation stays off as well).
    fn genie_enabled(&self) -> bool {
        self.cfg.genie && !crate::ui::appearance::reduce_motion()
    }

    fn apply_palette(&mut self) {
        crate::ui::appearance::set_motion_override(self.cfg.reduce_motion);
        let was = (self.pal.dark, self.pal.hc, self.pal.opaque.is_some());
        self.pal = Palette::new(want_dark(&self.cfg), self.cfg.glass_tint, self.cfg.accent);
        // The window colours under the bar and the wallpaper tone only depend on the appearance:
        // the steps of a Glass slider drag (every mouse move lands here) don't redo them; its
        // release does.
        let appearance = !self.palette_drag || was != (self.pal.dark, self.pal.hc, self.pal.opaque.is_some());
        backdrop::set_tint(self.cfg.glass_tint);
        shell::set_menu_theme(self.pal.dark);
        crate::features::capture::set_dark(self.pal.dark);
        // Glass fallbacks (accent tint / solid fill when transparency is off) follow the theme.
        let dark = self.pal.dark;
        self.dock.host.set_dark(dark);
        if let Some(b) = &mut self.bar {
            b.host.set_dark(dark);
        }
        self.menu.set_dark(dark);
        self.strip.host.set_dark(dark);
        self.panel.host.set_dark(dark);
        self.preview.host.set_dark(dark);
        self.genie.set_glass_dark(dark);
        crate::ui::spotlight::set_palette(&self.pal);
        crate::ui::dialog::set_palette(&self.pal);
        // Liquid edge: only on real glass (not Reduce Transparency, solid or contrast themes).
        if self.dock.lens.set_enabled(self.cfg.dock_lens && self.pal.opaque.is_none() && !crate::ui::liquid::active()) {
            self.retarget_location_hook();
            self.lens_check(true);
            self.start_anim();
        }
        if appearance {
            self.update_wallpaper_tone();
            self.bar_fill(true);
        }
        self.render_all();
        if self.panel.open {
            self.panel.refresh(&self.gfx, &self.pal);
        }
        self.menu.render(&self.gfx, &self.pal);
        self.refresh_settings(false);
    }

    /// Hand over to a fresh instance (settings that are built once at startup). true = quitting.
    fn restart(&mut self) -> bool {
        if let Ok(exe) = std::env::current_exe() {
            if std::process::Command::new(exe).arg("--restarted").spawn().is_ok() {
                log("restarting for a setting that needs it");
                self.command(CMD_QUIT, 0, &MenuCtx::DockBg);
                return true;
            }
        }
        false
    }

    fn reload_config(&mut self) {
        let old_hide = self.cfg.hide_taskbar;
        let old_eco = self.cfg.eco_mode;
        let old_genie = self.cfg.genie;
        let old_menubar = self.cfg.menubar;
        self.game_listed = None;
        let new_cfg = Config::load();
        if new_cfg.is_unreadable() {
            // Defaults are not the user's settings: applying them could restart for the menu
            // bar, toggle the taskbar or replace the pins. Keep what we have.
            log("reload: config.ini unreadable, keeping the current settings");
            return;
        }
        if self.cfg.is_unreadable() {
            // Processes seen while the game list was unknown were never opened (name only):
            // query them again now that it is known.
            self.procs = ProcCache::default();
        }
        self.cfg = new_cfg;
        if self.cfg.menubar != old_menubar {
            // The menu bar's windows, appbar and notifications are built once at startup:
            // hand over to a fresh instance instead of rebuilding everything in place.
            if self.restart() {
                return;
            }
        }
        set_frame_period(self.cfg.max_fps);
        if self.cfg.genie != old_genie {
            if self.cfg.genie {
                shell::disable_min_animation();
            } else {
                self.genie.cancel_all();
                self.genie.clear_cache();
                self.genie.release_gpu();
                shell::restore_min_animation();
                self.recheck_deferred_fullscreen();
            }
        }
        if self.cfg.hide_taskbar && !old_hide {
            shell::hide_taskbar();
        } else if !self.cfg.hide_taskbar && old_hide {
            shell::restore_taskbar();
        }
        self.sync_tray_host();
        self.refresh_tray();
        if self.cfg.eco_mode != old_eco {
            shell::set_eco_mode(self.cfg.eco_mode);
        }
        if let Some(b) = &mut self.bar {
            b.show_percent = self.cfg.battery_percent;
        }
        self.dock.squircle = self.cfg.squircle_icons;
        self.dock.set_pins(&self.cfg.pins);
        self.layout_all();
        self.show_all(!self.game_mode);
        self.dock_bg_visible = true;
        self.rescan();
        self.apply_palette();
        self.apply_dock_mode();
        // spotlight_hotkey may have changed.
        self.register_hotkeys(!self.game_mode);
    }

    fn save_and_apply(&mut self) {
        self.cfg.save();
        self.dock.squircle = self.cfg.squircle_icons;
        self.relayout_dock();
        self.apply_palette();
        self.set_appbar_positions();
    }

    // ------------------------------------------------------------ mouse: dock

    fn track_leave(hwnd: HWND) {
        let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
        unsafe {
            let _ = TrackMouseEvent(&mut t);
        }
    }

    /// Mouse on the hidden dock: only the bottom-edge trigger is live.
    fn hidden_dock_mouse(&mut self, msg: u32, x: f32, y: f32) {
        match msg {
            WM_MOUSEMOVE => {
                if !self.dock.tracking {
                    self.dock.tracking = true;
                    Self::track_leave(self.dock.fg);
                }
                let hot = self.dock.in_hot_zone(x, y);
                if hot != self.dock.hot {
                    self.dock.hot = hot;
                    self.render_dock();
                    if hot {
                        self.one_shot(TIMER_REVEAL, self.cfg.reveal_delay_ms.max(1));
                    } else {
                        self.kill(TIMER_REVEAL);
                    }
                }
            }
            WM_MOUSELEAVE => {
                self.dock.tracking = false;
                self.kill(TIMER_REVEAL);
                if self.dock.hot {
                    self.dock.hot = false;
                    self.render_dock();
                }
            }
            // Clicking the pill brings the dock up at once.
            WM_LBUTTONDOWN if self.dock.in_hot_zone(x, y) => {
                self.kill(TIMER_REVEAL);
                self.revealed = true;
                self.update_dock_visibility();
                self.arm_conceal(900);
            }
            _ => {}
        }
    }

    fn dock_mouse(&mut self, msg: u32, x: f32, y: f32) {
        if msg == WM_LBUTTONUP {
            // A drag holds the mouse capture: always give it back on release.
            unsafe {
                if GetCapture() == self.dock.fg {
                    let _ = ReleaseCapture();
                }
            }
        }
        if self.dock.wants_hidden() && self.dock.fully_hidden() {
            // A drag cut short by the dock hiding: keep the new order.
            if msg == WM_LBUTTONUP && self.dock.take_order_dirty() {
                self.cfg.pins = self.dock.pin_specs();
                self.cfg.save();
            }
            self.hidden_dock_mouse(msg, x, y);
            return;
        }
        match msg {
            WM_MOUSEMOVE => {
                // Not re-armed mid-drag (the pointer is often off the dock then): the drop does it.
                if !self.dock.tracking && !self.dock.dragging() {
                    self.dock.tracking = true;
                    Self::track_leave(self.dock.fg);
                    // Pointer arrives on the dock: re-check the Recycle Bin state (off-thread).
                    self.dock.refresh_trash(false);
                }
                self.kill(TIMER_CONCEAL);
                if self.dock.on_move(x, y) {
                    // Drag-to-reorder started: keep the mouse even off the dock; no previews.
                    unsafe {
                        SetCapture(self.dock.fg);
                    }
                    self.kill(TIMER_PREVIEW);
                    self.preview_wait = None;
                    self.close_preview();
                }
                if !self.dock.dragging() {
                    self.update_preview_hover();
                }
                self.start_anim();
            }
            // TME_LEAVE is one-shot: the drag ignores this leave, the drop re-arms tracking.
            WM_MOUSELEAVE if self.dock.dragging() => self.dock.tracking = false,
            WM_MOUSELEAVE => {
                if !self.menu.is_open() {
                    self.dock.on_leave();
                }
                self.dock.tracking = false;
                self.kill(TIMER_PREVIEW);
                self.preview_wait = None;
                if self.preview.open {
                    self.one_shot(TIMER_PREVIEW_HIDE, 260);
                }
                self.arm_conceal(380);
                self.start_anim();
            }
            WM_LBUTTONDOWN => {
                // A press on the icon whose stack list is open only closes the list (macOS).
                self.skip_click = match (&self.menu_ctx, self.dock.item_at(x, y)) {
                    (Some(MenuCtx::Item(k)), Some(i)) if self.menu.is_open() && *k == self.dock.items[i].key && self.is_stack(i) => Some(k.clone()),
                    _ => None,
                };
                self.close_menu(false);
                self.kill(TIMER_PREVIEW);
                self.preview_wait = None;
                self.close_preview();
                self.dock.on_down(x, y);
                self.render_dock();
            }
            WM_LBUTTONUP => {
                let mut dropped = true;
                let was_drag = self.dock.dragging();
                match self.dock.on_up(x, y) {
                    crate::ui::dock::DockUp::Click(i) => {
                        dropped = false;
                        if self.skip_click.take().as_deref() != Some(self.dock.items[i].key.as_str()) {
                            self.click_item(i, false);
                        }
                    }
                    // Dragged off the dock: unpin (it fades out where it was dropped).
                    crate::ui::dock::DockUp::Remove(i) => self.toggle_pin(i),
                    crate::ui::dock::DockUp::Reordered => {
                        self.cfg.pins = self.dock.pin_specs();
                        self.cfg.save();
                    }
                    crate::ui::dock::DockUp::None => {}
                }
                if self.dock.take_order_dirty() {
                    self.cfg.pins = self.dock.pin_specs();
                    self.cfg.save();
                }
                if dropped {
                    // The pointer may have been released far from the dock.
                    self.dock.sync_mouse();
                    self.arm_conceal(450);
                }
                if was_drag {
                    // Leave tracking lapsed during the drag: re-arm it (a WM_MOUSELEAVE is
                    // posted at once if the pointer is already off the dock).
                    self.dock.tracking = true;
                    Self::track_leave(self.dock.fg);
                }
                self.render_dock();
                self.start_anim();
            }
            WM_MBUTTONUP => {
                if let Some(i) = self.dock.item_at(x, y) {
                    self.click_item(i, true);
                }
            }
            WM_RBUTTONUP => {
                self.close_preview();
                self.dock_menu(x, y);
            }
            _ => {}
        }
    }

    /// Hover on a running app: previews appear after a short rest; while a card is open,
    /// sliding to another running app switches the card at once (like macOS).
    fn update_preview_hover(&mut self) {
        if !self.cfg.window_previews {
            return;
        }
        let hovered = self.dock.hovered().filter(|&i| !self.dock.items[i].windows.is_empty());
        let key = hovered.map(|i| self.dock.items[i].key.clone());
        if self.preview.open {
            match (hovered, key) {
                (Some(i), Some(k)) if k != self.preview.key => self.open_preview(i),
                (Some(_), _) => self.kill(TIMER_PREVIEW_HIDE),
                // Slid onto an app without windows.
                _ if self.dock.hovered().is_some() => self.close_preview(),
                _ => {}
            }
            return;
        }
        if key != self.preview_wait {
            self.preview_wait = key;
            if self.preview_wait.is_some() {
                self.one_shot(TIMER_PREVIEW, PREVIEW_DELAY_MS);
            } else {
                self.kill(TIMER_PREVIEW);
            }
        }
    }

    fn launch(&mut self, i: usize) {
        let target = match self.dock.items[i].launch.clone() {
            Launch::Path(p) => Some(p),
            Launch::Aumid(a) => Some(format!("shell:AppsFolder\\{a}")),
            Launch::None => None,
        };
        let ok = target.is_some();
        if let Some(t) = target {
            defer(move || {
                shell::shell_open(&t, None);
            });
            self.last_launch = Some((self.dock.items[i].key.clone(), Instant::now()));
        }
        if ok && self.dock.items[i].kind != Kind::Trash {
            self.dock.start_bounce(i, false);
            self.start_anim();
        }
    }

    fn click_item(&mut self, i: usize, new_instance: bool) {
        // Clicking the icon answers an attention request.
        if self.dock.stop_attention(i) {
            self.render_dock();
            self.start_anim();
        }
        // A pinned folder is a stack: its newest files fan out as a list (macOS Downloads).
        if let (Kind::Pinned, Launch::Path(p)) = (self.dock.items[i].kind, self.dock.items[i].launch.clone()) {
            if !new_instance && std::path::Path::new(&p).is_dir() {
                self.stack_menu(i, &p);
                return;
            }
        }
        // Live z-order (most recent first): the list from the last rescan may be stale.
        let wins = crate::ui::dock::z_sorted(&self.dock.items[i].windows);
        if wins.is_empty() && !new_instance {
            // Still starting (bouncing, or launched a moment ago with Reduce Motion): a second
            // click (double-click habit) must not start a second copy.
            let recent = self.last_launch.as_ref().is_some_and(|(k, t)| *k == self.dock.items[i].key && t.elapsed() < Duration::from_millis(1500));
            if self.dock.launching(i) || recent {
                return;
            }
        }
        if wins.is_empty() || new_instance {
            self.launch(i);
            return;
        }
        unsafe {
            let fg = GetForegroundWindow();
            let root = GetAncestor(fg, GA_ROOTOWNER);
            let active = wins.contains(&fg) || wins.contains(&root);
            if active {
                if wins.len() == 1 {
                    // Genie first (taken from the live window); it minimizes the window behind it.
                    if !self.minimize_with_genie(wins[0]) {
                        shell::minimize_window(wins[0]);
                    }
                } else if let Some(next) = self.dock.next_window(i, &[fg, root]) {
                    // Several windows: each click brings up the next one (stable order, wraps).
                    if !self.restore_with_genie(next) {
                        shell::activate_window(next);
                    }
                }
            } else {
                let shown: Vec<HWND> = wins.iter().copied().filter(|&h| !IsIconic(h).as_bool()).collect();
                match shown.first().copied() {
                    // All its windows come forward, in their order, the last active on top (macOS;
                    // like Window > Bring All to Front).
                    Some(target) => {
                        for &h in shown.iter().skip(1).rev() {
                            shell::activate_window(h);
                        }
                        shell::activate_window(target);
                    }
                    // Everything minimized: the most recent window pours back out of the icon.
                    None => {
                        let target = wins[0];
                        if !self.restore_with_genie(target) {
                            shell::activate_window(target);
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ mouse: menu bar

    fn bar_mouse(&mut self, msg: u32, x: f32) {
        let Some(bar) = &mut self.bar else { return };
        let seg = bar.seg_at(x);
        match msg {
            WM_MOUSEMOVE => {
                if !bar.tracking {
                    bar.tracking = true;
                    Self::track_leave(bar.fg);
                }
                let _ = bar;
                // Tray apps hear nothing on hover: they are only messaged after a click (ADR-009).
                // A menu or status panel of the bar is open: sliding onto another item that opens
                // one switches at once (like macOS), menus and status panels alike, both ways.
                let cur = match (&self.menu_ctx, self.menu.is_open()) {
                    (Some(MenuCtx::Bar(c)), true) => Some(*c),
                    _ if self.panel.open => self.panel_seg,
                    _ => None,
                };
                if let (Some(cur), Some(s)) = (cur, seg) {
                    if s != cur && (s.is_menu() || panel_kind(s).is_some()) {
                        self.switch_bar_item(s);
                    }
                }
            }
            WM_MOUSELEAVE => {
                bar.tracking = false;
                if bar.pressed.take().is_some() {
                    self.render_bar();
                }
            }
            // Tray icons: right button = the app's own menu.
            WM_RBUTTONDOWN => {
                if let Some(s @ Seg::Tray(_)) = seg {
                    bar.pressed = Some(s);
                    self.close_menu(false);
                    self.close_panel(false);
                    self.render_bar();
                }
            }
            WM_RBUTTONUP => {
                let p = bar.pressed.take();
                if let (Some(Seg::Tray(i)), true) = (seg, p == seg) {
                    if let Some(id) = self.bar.as_ref().and_then(|b| b.tray.get(i as usize)).map(|t| t.id) {
                        crate::system::tray::click(id, true, self.tray_anchor(Seg::Tray(i)));
                    }
                }
                self.render_bar();
            }
            WM_LBUTTONDOWN => match seg {
                Some(Seg::TrayMore) => self.toggle_strip(),
                Some(s) if s.is_menu() || panel_kind(s).is_some() => {
                    let menu_here = matches!(&self.menu_ctx, Some(MenuCtx::Bar(c)) if *c == s) && self.menu.is_open();
                    let panel_here = self.panel.open && self.panel_seg == Some(s);
                    let other_open = (self.menu.is_open() && matches!(self.menu_ctx, Some(MenuCtx::Bar(_)))) || self.panel.open;
                    if menu_here {
                        self.close_menu(true);
                    } else if panel_here {
                        self.close_panel(true);
                    } else if other_open {
                        self.switch_bar_item(s);
                    } else {
                        // Nothing of the bar open (a dock menu may be): open fresh.
                        self.close_menu(false);
                        if s.is_menu() {
                            self.open_bar_menu(s);
                        } else {
                            self.open_panel(s);
                        }
                    }
                }
                Some(s) => {
                    self.close_menu(false);
                    self.close_panel(false);
                    if let Some(b) = &mut self.bar {
                        b.pressed = Some(s);
                    }
                    self.render_bar();
                }
                None => {
                    self.close_menu(true);
                    self.close_panel(true);
                }
            },
            WM_LBUTTONUP => {
                let p = bar.pressed.take();
                if p.is_some() && p == seg {
                    match seg {
                        Some(Seg::Search) => self.toggle_spotlight(),
                        // Tray icon: the app's main action (B12).
                        Some(Seg::Tray(i)) => {
                            if let Some(id) = self.bar.as_ref().and_then(|b| b.tray.get(i as usize)).map(|t| t.id) {
                                let at = self.tray_anchor(Seg::Tray(i));
                                let dbl = unsafe { GetDoubleClickTime() } as u128;
                                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                                match self.bar_tray_click {
                                    // Ctrl+click takes it out of the menu bar (as in the strip).
                                    _ if ctrl => {
                                        self.bar_tray_click = None;
                                        self.toggle_tray_pin(id);
                                    }
                                    Some((last, t)) if last == id && t.elapsed().as_millis() <= dbl => {
                                        self.bar_tray_click = None;
                                        crate::system::tray::dbl(id, at);
                                    }
                                    _ => {
                                        self.bar_tray_click = Some((id, Instant::now()));
                                        crate::system::tray::click(id, false, at);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                self.render_bar();
            }
            _ => {}
        }
    }

    /// Lower-left corner of a bar segment on screen: version-4 tray apps open their menu there.
    fn tray_anchor(&self, seg: Seg) -> POINT {
        match &self.bar {
            Some(b) => POINT { x: b.seg_screen_x(seg), y: b.y + b.h },
            None => POINT::default(),
        }
    }

    // ------------------------------------------------------------ status panels

    fn open_panel(&mut self, seg: Seg) {
        // Nothing of ours appears over a game (a script's `--panel` would take its focus).
        if self.game_mode {
            return;
        }
        let Some(kind) = panel_kind(seg) else { return };
        crate::ui::motion::prof_note(&format!("panel {seg:?} open"), Instant::now());
        self.close_strip();
        if kind == PanelKind::Calendar {
            self.panel.set_calendar_events(self.wf.calendar_events());
        }
        let (right, top) = match &mut self.bar {
            Some(bar) => {
                bar.active = Some(seg);
                bar.pressed = None;
                (bar.seg_screen_right(seg), bar.y + bar.h + (4.0 * self.scale) as i32)
            }
            // No menu bar (e.g. `--panel` with the bar disabled): top right of the primary monitor.
            None => (self.mon.right - (8.0 * self.scale) as i32, self.mon.top + (8.0 * self.scale) as i32),
        };
        // Same panel again = only re-apply the geometry (DPI / display change); a different
        // one must not inherit the previous panel's pending refresh.
        if !self.panel.open || self.panel_seg != Some(seg) {
            self.kill(TIMER_PANEL_REFRESH);
        }
        self.panel_seg = Some(seg);
        self.panel.show(&self.gfx, &self.pal, kind, right, top, self.mon, self.scale);
        self.render_bar();
        self.start_anim();
        // Slow data comes from worker threads (results via WM_APP_PANEL_ASYNC); the audio
        // change callbacks are registered just after the first frame.
        self.one_shot(TIMER_PANEL_LOAD, 30);
        if self.panel.needs_focus_watch() {
            self.one_shot(TIMER_PANEL_WATCH, 50);
        } else {
            self.kill(TIMER_PANEL_WATCH);
        }
    }

    fn close_panel(&mut self, restore_focus: bool) {
        if !self.panel.open {
            return;
        }
        self.panel.hide();
        if self.game_mode {
            self.panel.finish_close();
        } else if self.panel.closing() {
            self.start_anim();
        }
        self.panel_seg = None;
        self.kill(TIMER_PANEL_LOAD);
        self.kill(TIMER_PANEL_REFRESH);
        self.kill(TIMER_PANEL_WATCH);
        if let Some(b) = &mut self.bar {
            b.active = None;
        }
        if restore_focus {
            self.restore_focus();
        }
        self.render_bar();
    }

    fn panel_mouse(&mut self, msg: u32, x: f32, y: f32) {
        match msg {
            WM_MOUSEMOVE => self.panel.on_move(&self.gfx, &self.pal, x, y),
            WM_LBUTTONDOWN => {
                if !self.panel.inside(x, y) {
                    self.close_panel(true);
                    return;
                }
                self.panel.on_down(&self.gfx, &self.pal, x, y);
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                let ext = if msg == WM_LBUTTONUP { self.panel.on_up(&self.gfx, &self.pal, x, y) } else { self.panel.on_rclick(&self.gfx, &self.pal, x, y) };
                if let Some(ms) = self.panel.want_refresh.take() {
                    self.one_shot(TIMER_PANEL_REFRESH, ms);
                }
                if let Some(e) = ext {
                    self.panel_ext(e);
                }
            }
            _ => {}
        }
        if self.panel.pending_bright.is_some() && !self.bright_armed {
            self.bright_armed = true;
            self.one_shot(TIMER_PANEL_BRIGHT, 60);
        }
        // A Control Center view change animates (bounded, only while the panel is open).
        if self.panel.take_anim() {
            self.start_anim();
        }
    }

    fn panel_ext(&mut self, e: Ext) {
        match e {
            Ext::Uri(u) => {
                self.close_panel(false);
                defer(move || {
                    shell::shell_open(u, None);
                });
            }
            Ext::Keys(k) => {
                self.close_panel(true);
                self.pending_keys = k;
                self.one_shot(TIMER_KEYS, 120);
            }
            Ext::Workflow(cmd) => {
                self.close_panel(false);
                let acts = self.wf.command(cmd, 0);
                self.apply_wf(acts);
            }
        }
    }

    // ------------------------------------------------------------ menu

    fn app_name(&self) -> String {
        self.bar.as_ref().map(|b| b.app_name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Desktop".into())
    }

    /// The front app's dock item (its windows), if it has one.
    fn front_item(&self) -> Option<usize> {
        self.dock.find_by_hwnd(self.last_fg)
    }

    /// The front app's program file (Store apps included: their exe inside WindowsApps).
    fn front_exe(&mut self) -> Option<String> {
        if !crate::ui::dock::is_command_target(self.last_fg) {
            return None;
        }
        // A .lnk pin is only the app's shortcut: its real program file.
        if let Some(p) = self.front_item().and_then(|i| self.item_exe(i)) {
            return Some(p);
        }
        let pid = sysinfo::window_pid(self.last_fg);
        let cfg = &self.cfg;
        self.procs.info(pid, |n| cfg.protect(n)).path
    }

    /// The program file behind dock item `i` (path items only; Store apps have none): the
    /// running process's exe, else the target of a `.lnk` pin, else the path itself (an exe or
    /// a folder). Default pins are the taskbar's `.lnk` shortcuts, never the app's exe.
    fn item_exe(&mut self, i: usize) -> Option<String> {
        let Launch::Path(p) = self.dock.items[i].launch.clone() else { return None };
        if !p.to_lowercase().ends_with(".lnk") {
            return Some(p);
        }
        // Store / web-app shortcuts resolve to an AUMID: their windows belong to a host process
        // (ApplicationFrameHost, the browser) that isn't the app.
        let target = sysinfo::resolve_lnk(&p).filter(|t| t.contains('\\'));
        let target = target?;
        if let Some(&h) = self.dock.items[i].windows.first() {
            let cfg = &self.cfg;
            let info = self.procs.info(sysinfo::window_pid(h), |n| cfg.protect(n));
            if let Some(run) = info.path.filter(|_| !info.name.eq_ignore_ascii_case("applicationframehost.exe")) {
                return Some(run);
            }
        }
        Some(target)
    }

    /// Program files whose own "run at login" entries belong to dock item `i`: the running exe
    /// and the shortcut's target (a launcher such as Update.exe may register itself).
    fn login_exes(&mut self, i: usize) -> Vec<String> {
        let mut v: Vec<String> = self.item_exe(i).into_iter().collect();
        if let Launch::Path(p) = &self.dock.items[i].launch {
            if p.to_lowercase().ends_with(".lnk") {
                if let Some(t) = sysinfo::resolve_lnk(p).filter(|t| t.to_lowercase().ends_with(".exe")) {
                    if !v.iter().any(|e| e.eq_ignore_ascii_case(&t)) {
                        v.push(t);
                    }
                }
            }
        }
        v.retain(|e| e.to_lowercase().ends_with(".exe"));
        v
    }

    /// Our stand-in keystrokes can reach the front window: a real app window that doesn't run
    /// elevated (UIPI silently drops input from us into an elevated app). HIG B3.
    fn keys_reach_front(&mut self) -> bool {
        if !crate::ui::dock::is_command_target(self.last_fg) {
            return false;
        }
        let pid = sysinfo::window_pid(self.last_fg);
        let cfg = &self.cfg;
        !self.procs.info(pid, |n| cfg.protect(n)).elevated
    }

    /// Dock settings as one flat list (logo menu > Dock ▸): one submenu level only (rule 26).
    fn dock_settings_flat(&self) -> Vec<MenuItem> {
        let m = self.cfg.dock_mode;
        vec![
            MenuItem::header("Automatically Hide"),
            MenuItem::new("When Windows Overlap", CMD_MODE_SMART).checked(m == DockMode::Smart),
            MenuItem::new("Never", CMD_MODE_ALWAYS).checked(m == DockMode::Always),
            MenuItem::new("Always", CMD_MODE_AUTOHIDE).checked(m == DockMode::AutoHide),
            MenuItem::sep(),
            MenuItem::new(if self.cfg.magnification > 1.01 { "Turn Magnification Off" } else { "Turn Magnification On" }, CMD_TOGGLE_MAGNIFY),
            MenuItem::new(if self.cfg.window_previews { "Turn Window Previews Off" } else { "Turn Window Previews On" }, CMD_TOGGLE_PREVIEWS),
            MenuItem::sep(),
            MenuItem::header("Minimize Using"),
            MenuItem::new("Genie Effect", CMD_TOGGLE_GENIE).checked(self.cfg.genie),
            MenuItem::new("Scale Effect", CMD_SCALE_EFFECT).checked(!self.cfg.genie),
        ]
    }

    /// The empty-dock (divider) menu, D6.
    fn dock_divider_items(&self) -> Vec<MenuItem> {
        let m = self.cfg.dock_mode;
        let t = self.cfg.glass_tint;
        vec![
            MenuItem::submenu(
                "Automatically Hide",
                vec![
                    MenuItem::new("When Windows Overlap", CMD_MODE_SMART).checked(m == DockMode::Smart),
                    MenuItem::new("Never", CMD_MODE_ALWAYS).checked(m == DockMode::Always),
                    MenuItem::new("Always", CMD_MODE_AUTOHIDE).checked(m == DockMode::AutoHide),
                ],
            ),
            MenuItem::new(if self.cfg.magnification > 1.01 { "Turn Magnification Off" } else { "Turn Magnification On" }, CMD_TOGGLE_MAGNIFY),
            MenuItem::new(if self.cfg.window_previews { "Turn Window Previews Off" } else { "Turn Window Previews On" }, CMD_TOGGLE_PREVIEWS),
            MenuItem::sep(),
            MenuItem::submenu(
                "Minimize Using",
                vec![
                    MenuItem::new("Genie Effect", CMD_TOGGLE_GENIE).checked(self.cfg.genie),
                    MenuItem::new("Scale Effect", CMD_SCALE_EFFECT).checked(!self.cfg.genie),
                ],
            ),
            MenuItem::submenu(
                "Glass",
                vec![
                    MenuItem::new("Ultra Clear", CMD_GLASS_CLEAR).checked(t < 0.1),
                    MenuItem::new("Clear", CMD_GLASS_NORMAL).checked((0.1..0.5).contains(&t)),
                    MenuItem::new("Tinted", CMD_GLASS_TINTED).checked(t >= 0.5),
                ],
            ),
            MenuItem::submenu(
                "Icon Shape",
                vec![
                    MenuItem::new("Original", CMD_SHAPE_ORIGINAL).checked(!self.cfg.squircle_icons),
                    MenuItem::new("Uniform", CMD_TOGGLE_SQUIRCLE).checked(self.cfg.squircle_icons),
                ],
            ),
            MenuItem::sep(),
            MenuItem::new("Dock Settings…", CMD_DOCK_SETTINGS),
        ]
    }

    /// The front app's windows, alphabetical, ✓ = the active one, ◆ = minimized (rule 15).
    fn window_list(&self) -> Vec<MenuItem> {
        let Some(i) = self.front_item() else { return Vec::new() };
        let app = self.dock.items[i].name.clone();
        let mut v: Vec<(String, HWND)> = self.dock.items[i]
            .windows
            .iter()
            .map(|&h| {
                let t = sysinfo::window_title(h);
                (if t.trim().is_empty() { app.clone() } else { t }, h)
            })
            .collect();
        v.sort_by_key(|(t, _)| t.to_lowercase());
        v.into_iter()
            .map(|(t, h)| {
                let mark = if h == self.last_fg {
                    Mark::Check
                } else if unsafe { IsIconic(h).as_bool() } {
                    Mark::Diamond
                } else {
                    Mark::None
                };
                MenuItem::new(crate::ui::gfx::middle_ellipsis(&t, 60), CMD_WIN_BASE).data(h.0 as isize).mark(mark)
            })
            .collect()
    }

    /// Minimize `wins` for Hide / Hide Others and remember them for Show All.
    fn hide_windows(&mut self, wins: Vec<HWND>) {
        self.amenu.hidden.retain(|&h| unsafe { IsWindow(Some(h)).as_bool() && IsIconic(h).as_bool() });
        for h in wins {
            if unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() } {
                shell::minimize_window(h);
                if !self.amenu.hidden.contains(&h) {
                    self.amenu.hidden.push(h);
                }
            }
        }
    }

    /// The desktop (File Explorer with no window) is in front.
    fn front_is_desktop(&self) -> bool {
        matches!(sysinfo::class_name(self.last_fg).as_str(), "Progman" | "WorkerW")
    }

    /// The program About *App* describes (File Explorer for the desktop).
    fn about_exe(&mut self) -> Option<String> {
        if self.front_is_desktop() {
            let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
            return Some(format!("{dir}\\explorer.exe"));
        }
        self.front_exe()
    }

    /// Decide where the front app's menus come from (on a foreground change, cheap: no menu
    /// items are read) and put its titles in the bar. true = the titles changed.
    fn update_menu_source(&mut self) -> bool {
        let h = self.last_fg;
        let class = sysinfo::class_name(h);
        let src = if sysinfo::is_shell_window(h) {
            if matches!(class.as_str(), "Progman" | "WorkerW") {
                MenuSrc::Profile(appmenus::Profile::Finder)
            } else {
                MenuSrc::Fallback
            }
        } else {
            let pid = sysinfo::window_pid(h);
            let cfg = &self.cfg;
            let exe = self.procs.info(pid, |n| cfg.protect(n)).name.to_lowercase();
            if exe.is_empty() || self.cfg.protect(&exe) {
                // A game (or a process we may not look at): nothing of it is read.
                MenuSrc::Fallback
            } else if crate::system::winmenu::menu_of(h).is_some() && !crate::system::winmenu::titles(h).is_empty() {
                MenuSrc::Mirror(h)
            } else {
                appmenus::profile_for(&exe, &class).map(MenuSrc::Profile).unwrap_or(MenuSrc::Fallback)
            }
        };
        self.amenu.src = src;
        let titles = match src {
            MenuSrc::Mirror(h) => appmenus::mirror_titles(crate::system::winmenu::titles(h)),
            _ => self.front_set(None).titles(),
        };
        match &mut self.bar {
            Some(b) if b.titles != titles => {
                b.titles = titles;
                true
            }
            _ => false,
        }
    }

    /// What the front app can take right now (for its menu items' enabled states).
    fn front_ctx(&mut self) -> appmenus::Ctx {
        appmenus::Ctx { keys: self.keys_reach_front(), desktop: self.front_is_desktop() }
    }

    /// The front app's menus, freshly built. `open` = the bar title being opened: a mirrored
    /// app prepares that menu first (WM_INITMENUPOPUP), as before its own menus open.
    fn front_set(&mut self, open: Option<usize>) -> appmenus::Set {
        let ctx = self.front_ctx();
        let set = match self.amenu.src {
            MenuSrc::Mirror(h) if h == self.last_fg && crate::system::winmenu::menu_of(h).is_some() => {
                // Bar index -> position among the app's own titles (Window / Help were moved).
                let raw = crate::system::winmenu::titles(h);
                let init = open.and_then(|i| self.bar.as_ref()?.titles.get(i).cloned()).and_then(|t| {
                    raw.iter().position(|r| {
                        let r = r.to_lowercase();
                        match t.as_str() {
                            "Help" => r == "help" || r == "?",
                            "Window" => r == "window" || r == "windows",
                            _ => *r == t.to_lowercase(),
                        }
                    })
                });
                // A modal dialog disables the window: its menu commands wait (macOS dims them).
                let usable = ctx.keys && unsafe { IsWindowEnabled(h).as_bool() };
                appmenus::mirror_set(crate::system::winmenu::read(h, init), usable)
            }
            MenuSrc::Profile(p) => appmenus::profile_set(p, &ctx),
            _ => appmenus::fallback_set(&ctx),
        };
        // Keep the bar in step: a mirrored app can change its menu bar while in front.
        if open.is_some() {
            let titles = set.titles();
            if let Some(b) = &mut self.bar {
                if b.titles != titles {
                    b.titles = titles;
                    self.render_bar();
                }
            }
        }
        set
    }

    /// The bold app menu (D2), with the app's Settings… when it has a shortcut for it.
    fn app_menu_items(&mut self) -> Vec<MenuItem> {
        let app = self.app_name();
        let win = crate::ui::dock::is_command_target(self.last_fg);
        let about = self.about_exe().is_some();
        let settings = match self.amenu.src {
            MenuSrc::Profile(p) => {
                let ctx = self.front_ctx();
                appmenus::profile_set(p, &ctx).settings
            }
            _ => None,
        };
        self.amenu.hidden.retain(|&h| unsafe { IsWindow(Some(h)).as_bool() && IsIconic(h).as_bool() });
        let show_all = !self.amenu.hidden.is_empty();
        app_menu(&app, about, win, settings, show_all)
    }

    /// aroot's Window menu (D4) with the app's own window items merged in.
    fn window_menu(&mut self, extras: Vec<MenuItem>, list: bool) -> Vec<MenuItem> {
        let win = crate::ui::dock::is_command_target(self.last_fg);
        let keys = self.keys_reach_front();
        let bring = win && self.front_item().is_some();
        window_menu(win, keys, bring, extras, if list { self.window_list() } else { Vec::new() })
    }

    fn bar_menu_items(&mut self, seg: Seg) -> Vec<MenuItem> {
        match seg {
            Seg::Logo => {
                let recent = shell::recent_items(10);
                self.recent = recent.iter().map(|(_, p)| p.clone()).collect();
                let mut rec: Vec<MenuItem> = recent.into_iter().enumerate().map(|(k, (n, _))| MenuItem::new(n, CMD_RECENT).data(k as isize)).collect();
                if rec.is_empty() {
                    rec.push(MenuItem::new("No Recent Items", 0).enabled(false));
                }
                rec.push(MenuItem::sep());
                rec.push(MenuItem::new("Clear Menu", CMD_RECENT_CLEAR).enabled(!self.recent.is_empty()));
                let user = shell::user_display_name();
                let logout = if user.is_empty() { "Log Out…".to_string() } else { format!("Log Out {user}…") };
                vec![
                    MenuItem::new("About This PC", CMD_ABOUT),
                    MenuItem::sep(),
                    MenuItem::new("System Settings…", CMD_SETTINGS),
                    MenuItem::new("Microsoft Store", CMD_STORE),
                    MenuItem::sep(),
                    MenuItem::submenu("Recent Items", rec),
                    MenuItem::sep(),
                    // aroot's own window (Ctrl+Shift+Esc is Task Manager's key: it sits on the Alt item).
                    MenuItem::new("Force Quit…", CMD_FORCE_QUIT).alt(MenuItem::new("Task Manager", CMD_TASKMGR).key("Ctrl+Shift+Esc")),
                    MenuItem::sep(),
                    MenuItem::new("Sleep", CMD_SLEEP),
                    MenuItem::new("Restart…", CMD_RESTART),
                    MenuItem::new("Shut Down…", CMD_SHUTDOWN),
                    MenuItem::sep(),
                    MenuItem::new("Lock Screen", CMD_LOCK).key("Win+L"),
                    MenuItem::new(logout, CMD_LOGOFF),
                    MenuItem::sep(),
                    MenuItem::submenu("Dock", self.dock_settings_flat()),
                    MenuItem::new("Aroot Settings…", CMD_EDIT_CONFIG).alt(MenuItem::new("Reload Aroot", CMD_RELOAD)),
                    MenuItem::new("Open Aroot at Login", CMD_AUTOSTART).checked(shell::autostart_enabled()),
                    MenuItem::new("Quit Aroot", CMD_QUIT),
                ]
            }
            Seg::App => self.app_menu_items(),
            Seg::Menu(i) => {
                let set = self.front_set(Some(i as usize));
                let Some(m) = set.menus.get(i as usize) else { return Vec::new() };
                match m.role {
                    Role::Menu => m.items.clone(),
                    Role::Window => self.window_menu(m.items.clone(), true),
                    Role::Help => {
                        // HIG A8: the search field finds every item of the app's menus.
                        let mut all = vec![(self.app_name(), self.app_menu_items())];
                        for m in &set.menus {
                            let items = if m.role == Role::Window { self.window_menu(m.items.clone(), false) } else { m.items.clone() };
                            all.push((m.title.clone(), items));
                        }
                        vec![MenuItem::search_field(appmenus::search_pool(&all), m.items.clone())]
                    }
                }
            }
            _ => Vec::new(),
        }
    }

    /// Bar segment of a CLI menu code (main.rs `--menu`, `--menu-test`): file/edit/view are
    /// the first three app menus, window/help the last two, menu<N> (40+N) any of them.
    fn bar_seg_for_code(&self, k: usize) -> Option<Seg> {
        let n = self.bar.as_ref().map(|b| b.titles.len()).unwrap_or(0);
        let menu = |i: usize| (i < n).then_some(Seg::Menu(i as u8));
        match k {
            0 => Some(Seg::Logo),
            1 => Some(Seg::App),
            2..=4 => menu(k - 2),
            5 => n.checked_sub(2).and_then(menu),
            6 => n.checked_sub(1).and_then(menu),
            8 | 9 => Some(Seg::Extra((k - 8) as u8)),
            10 => Some(Seg::TrayMore),
            40..=59 => menu(k - 40),
            _ => None,
        }
    }

    // ------------------------------------------------------------ workflow features (src/features)

    fn extra_menu(&mut self, i: usize) -> Vec<MenuItem> {
        let kind = self.bar.as_ref().and_then(|b| b.extras.get(i)).map(|e| e.kind);
        kind.map(|k| self.wf.menu(k)).unwrap_or_default()
    }

    fn apply_wf(&mut self, acts: Vec<crate::features::Action>) {
        use crate::features::Action;
        for a in acts {
            match a {
                Action::Redraw => self.render_bar(),
                Action::Focus(h) => {
                    if unsafe { IsWindow(Some(h)).as_bool() } && !self.restore_with_genie(h) {
                        shell::activate_window(h);
                    }
                }
                Action::HideUi(secs) => self.hide_ui(secs),
                Action::FocusTab(h, title) => {
                    if unsafe { IsWindow(Some(h)).as_bool() } {
                        if !self.restore_with_genie(h) {
                            shell::activate_window(h);
                        }
                        // One WindowsTerminal.exe owns every window and tab: pick the session's tab.
                        crate::features::ext::after_focus(h, &title);
                    }
                }
            }
        }
    }

    /// `aroot --ui-hide N`: dock + menu bar off and their reserved space released, so
    /// screenshots and recorded click positions match a plain desktop. Back after N s.
    fn hide_ui(&mut self, secs: u32) {
        self.ui_hidden = true;
        self.close_menu(false);
        self.close_panel(false);
        self.show_all(false);
        unsafe {
            let _ = ShowWindow(self.dock.bg, SW_HIDE);
        }
        if let Some(b) = &self.bar {
            shell::appbar_remove(b.fg);
        }
        shell::appbar_remove(self.dock.bg);
        self.one_shot(crate::features::TIMER_UI_SHOW, secs * 1000);
    }

    fn restore_ui(&mut self) {
        self.ui_hidden = false;
        self.register_appbars();
        self.layout_all();
        if !self.game_mode {
            self.show_all(true);
            self.render_all();
            self.start_anim();
        }
    }

    /// Replace the open menu or status panel of the bar with the one of `seg` (sliding along the
    /// bar, clicking the next item, Left/Right keys). The old one goes at once; the new one always
    /// comes in the same way (a quick fade), whichever kind each of them is.
    fn switch_bar_item(&mut self, seg: Seg) {
        // The new one opens first and takes the focus while we still have it; only then the
        // old one goes. Hiding the old one first hands the focus to another app, and the new
        // one would close again at once (its focus watch).
        let menu_open = self.menu.is_open();
        let panel_open = self.panel.open;
        if seg.is_menu() {
            // Menu -> menu reuses the open menu window; a panel starts closing in there.
            self.menu.switching = true;
            self.open_bar_menu(seg);
            if panel_open {
                self.panel.finish_close();
            }
        } else if panel_kind(seg).is_some() {
            // Panel -> panel reuses the open panel window.
            self.panel.switching = true;
            self.open_panel(seg);
            if menu_open {
                self.menu.hide_now();
                self.menu_ctx = None;
                if let Some(b) = &mut self.bar {
                    b.active = Some(seg);
                }
                self.render_bar();
            }
        }
    }

    /// Screen x for a menu under a bar title: its labels line up with the title's text.
    fn bar_menu_x(&self, seg: Seg) -> i32 {
        let Some(bar) = &self.bar else { return self.mon.left };
        let s = self.scale;
        bar.seg_screen_x(seg) + (10.0 * s) as i32 - self.menu.label_inset(s) as i32 - (5.0 * s) as i32
    }

    fn open_bar_menu(&mut self, seg: Seg) {
        if self.game_mode {
            return;
        }
        let t0 = Instant::now();
        self.close_panel(false);
        self.close_strip();
        let items = match seg {
            Seg::Extra(i) => self.extra_menu(i as usize),
            Seg::TrayMore => self.tray_menu_items(),
            _ => self.bar_menu_items(seg),
        };
        crate::ui::motion::prof_note(&format!("menu {seg:?} items"), t0);
        let x = self.bar_menu_x(seg);
        let Some(bar) = &mut self.bar else { return };
        bar.active = Some(seg);
        bar.pressed = None;
        let y = bar.y + bar.h + (2.0 * self.scale) as i32;
        self.menu_ctx = Some(MenuCtx::Bar(seg));
        self.menu.show(&self.gfx, &self.pal, items, (x, y), false, false, self.mon, self.scale);
        self.render_bar();
        self.start_anim();
        crate::ui::motion::prof_note(&format!("menu {seg:?} open"), t0);
    }

    /// The menu of a dock icon (D5) or of the empty dock (D6).
    fn dock_menu(&mut self, x: f32, y: f32) {
        if self.game_mode {
            return;
        }
        let (items, anchor, ctx) = self.dock_menu_spec(x, y);
        self.menu_ctx = Some(ctx);
        self.menu.show(&self.gfx, &self.pal, items, anchor, true, true, self.mon, self.scale);
        self.start_anim();
    }

    fn dock_menu_spec(&mut self, x: f32, y: f32) -> (Vec<MenuItem>, (i32, i32), MenuCtx) {
        let gap = (10.0 * self.scale) as i32;
        match self.dock.item_at(x, y) {
            Some(i) => {
                let stack = match (&self.dock.items[i].kind, &self.dock.items[i].launch) {
                    (Kind::Pinned, Launch::Path(p)) if std::path::Path::new(p).is_dir() => Some(p.clone()),
                    _ => None,
                };
                let login = match (&stack, &self.dock.items[i].launch) {
                    (None, Launch::Path(_) | Launch::Aumid(_)) => {
                        let exes = self.login_exes(i);
                        Some(shell::login_item_enabled(&self.dock.items[i].name, &exes))
                    }
                    _ => None,
                };
                let it = &self.dock.items[i];
                let mut v = Vec::new();
                if it.kind == Kind::Trash {
                    v.push(MenuItem::new("Open", CMD_LAUNCH));
                    // Nothing to empty: left out (the icon shows the state, kept current off-thread).
                    if it.icon_src != icons::TRASH_EMPTY {
                        v.push(MenuItem::sep());
                        v.push(MenuItem::new("Empty Trash…", CMD_EMPTY_TRASH));
                    }
                } else if let Some(dir) = stack {
                    // A folder (stack): its own menu, never the app items (macOS).
                    self.stack_dir = dir;
                    v.push(MenuItem::new(format!("Open “{}”", it.name), CMD_STACK_FOLDER));
                    v.push(MenuItem::new("Show in File Explorer", CMD_SHOW_IN_EXPLORER));
                    v.push(MenuItem::sep());
                    v.push(MenuItem::submenu("Options", vec![MenuItem::new("Remove from Dock", CMD_TOGGLE_PIN)]));
                } else {
                    let running = !it.windows.is_empty();
                    let launchable = !matches!(it.launch, Launch::None);
                    // Open windows first, alphabetical (✓ active, ◆ minimized). The menu carries each
                    // window's HWND: a rescan while it is open can't activate the wrong window.
                    let app = it.name.clone();
                    let mut wins: Vec<(String, HWND)> = it
                        .windows
                        .iter()
                        .map(|&h| {
                            let t = sysinfo::window_title(h);
                            (if t.trim().is_empty() { app.clone() } else { t }, h)
                        })
                        .collect();
                    wins.sort_by_key(|(t, _)| t.to_lowercase());
                    let fg = unsafe { GetForegroundWindow() };
                    let fg_root = unsafe { GetAncestor(fg, GA_ROOTOWNER) };
                    for (t, h) in wins {
                        let mark = if h == fg || h == fg_root || (h == self.last_fg && self.is_own(fg)) {
                            Mark::Check
                        } else if unsafe { IsIconic(h).as_bool() } {
                            Mark::Diamond
                        } else {
                            Mark::None
                        };
                        v.push(MenuItem::new(crate::ui::gfx::middle_ellipsis(&t, 56), CMD_WIN_BASE).data(h.0 as isize).mark(mark));
                    }
                    // No "New Window": re-running the exe only brings a single-instance app forward
                    // (middle click still starts another instance where the app allows it).
                    if running {
                        v.push(MenuItem::sep());
                    }
                    // Items that don't apply are left out, not dimmed (context menu rule).
                    let mut opts = Vec::new();
                    if it.pin_spec().is_some() {
                        opts.push(MenuItem::new("Keep in Dock", CMD_TOGGLE_PIN).checked(it.kind == Kind::Pinned));
                    }
                    if let Some(on) = login.filter(|_| launchable) {
                        opts.push(MenuItem::new("Open at Login", CMD_LOGIN_ITEM).checked(on));
                    }
                    if matches!(it.launch, Launch::Path(_)) {
                        opts.push(MenuItem::new("Show in File Explorer", CMD_SHOW_IN_EXPLORER));
                    }
                    if !opts.is_empty() {
                        v.push(MenuItem::submenu("Options", opts));
                    }
                    if running {
                        v.push(MenuItem::sep());
                        v.push(MenuItem::new("Show All Windows", CMD_SHOW_APP_WINDOWS));
                        v.push(MenuItem::new("Hide", CMD_HIDE_ITEM).alt(MenuItem::new("Hide Others", CMD_HIDE_OTHERS_ITEM)));
                        v.push(MenuItem::new("Quit", CMD_CLOSE_ALL));
                    } else if launchable {
                        v.push(MenuItem::sep());
                        v.push(MenuItem::new("Open", CMD_LAUNCH));
                    }
                }
                let (ax, ay) = self.dock.item_anchor(i);
                (v, (ax, ay - gap), MenuCtx::Item(it.key.clone()))
            }
            None => {
                let mut p = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut p);
                }
                (self.dock_divider_items(), (p.x, self.dock.top_screen() - gap), MenuCtx::DockBg)
            }
        }
    }

    fn close_menu(&mut self, restore_focus: bool) {
        self.test_dry = false;
        self.dock_kbd_menu = None;
        if !self.menu.is_open() {
            return;
        }
        if self.game_mode {
            self.menu.hide_now();
        } else {
            // macOS: the menu fades out (after the chosen row blinked).
            self.menu.close();
        }
        self.menu_ctx = None;
        if let Some(b) = &mut self.bar {
            b.active = None;
        }
        if restore_focus {
            self.restore_focus();
        }
        self.dock.sync_mouse();
        self.update_dock_visibility();
        self.arm_conceal(450);
        self.start_anim();
        self.render_bar();
    }

    fn restore_focus(&self) {
        unsafe {
            let fg = GetForegroundWindow();
            if (fg.is_invalid() || self.is_own(fg)) && !self.last_fg.is_invalid() && IsWindow(Some(self.last_fg)).as_bool() {
                shell::activate_window(self.last_fg);
            }
        }
    }

    fn menu_event(&mut self, ev: MenuEvent) {
        match ev {
            MenuEvent::None => {}
            MenuEvent::Pick { cmd, data, secondary } => self.finish_pick(cmd, data, secondary),
            MenuEvent::Close => match self.dock_kbd_menu.take() {
                // Esc in an item menu opened from the dock's keyboard focus: back to the dock.
                Some(i) => {
                    self.close_menu(false);
                    self.dock.kbd = None;
                    self.dock_keyboard(true);
                    if !self.dock.items.is_empty() {
                        self.dock.kbd = Some(i.min(self.dock.items.len() - 1));
                        self.render_dock();
                    }
                }
                None => self.close_menu(true),
            },
            MenuEvent::Switch(d) => {
                if let Some(MenuCtx::Bar(cur)) = self.menu_ctx.clone() {
                    // Only titles that are laid out (no app name / dropped titles on narrow screens).
                    let n = self.bar.as_ref().map(|b| b.titles.len().min(u8::MAX as usize)).unwrap_or(0) as u8;
                    let order: Vec<Seg> = [Seg::Logo, Seg::App]
                        .into_iter()
                        .chain((0..n).map(Seg::Menu))
                        .filter(|s| *s == cur || self.bar.as_ref().map(|b| b.has_seg(*s)).unwrap_or(false))
                        .collect();
                    if let Some(i) = order.iter().position(|s| *s == cur) {
                        let next = order[(i as i32 + d).rem_euclid(order.len() as i32) as usize];
                        self.switch_bar_item(next);
                        // Keyboard users land on the first item, like macOS.
                        self.menu.on_key(&self.gfx, &self.pal, VK_HOME);
                    }
                }
            }
        }
        if self.menu.animating() {
            self.start_anim();
        }
    }

    fn popup_mouse(&mut self, which: Which, msg: u32, x: f32, y: f32) {
        let ev = self.menu.on_mouse(&self.gfx, &self.pal, which, msg, x, y);
        self.menu_event(ev);
    }

    fn popup_key(&mut self, vk: u16) {
        let ev = self.menu.on_key(&self.gfx, &self.pal, VIRTUAL_KEY(vk));
        self.menu_event(ev);
    }

    /// A row was chosen (and has blinked): run it.
    fn finish_pick(&mut self, cmd: u32, data: isize, secondary: bool) {
        if self.test_dry {
            self.test_dry = false;
            log(&format!("menu-test: PICK cmd={cmd} data={data} secondary={secondary}"));
            self.menu.hide_now();
            self.menu_ctx = None;
            return;
        }
        if cmd >= crate::features::CMD_BASE {
            // Close first (without handing the focus back): a terminal it opens keeps the front.
            self.close_menu(false);
            let acts = self.wf.command(cmd, data);
            self.apply_wf(acts);
            return;
        }
        let ctx = self.menu_ctx.clone().unwrap_or(MenuCtx::DockBg);
        // Commands for the front app (keystrokes, window commands) give it the focus back first;
        // commands that open something leave the foreground to what they open.
        let opens = matches!(
            cmd,
            CMD_LAUNCH
                | CMD_RECENT
                | CMD_STACK_OPEN
                | CMD_STACK_FOLDER
                | CMD_SHOW_IN_EXPLORER
                | CMD_APP_ABOUT
                | CMD_ABOUT
                | CMD_SETTINGS
                | CMD_STORE
                | CMD_TASKMGR
                | CMD_FORCE_QUIT
                | CMD_EDIT_CONFIG
                | CMD_DOCK_SETTINGS
                | CMD_EDIT_CONFIG_FILE
                | CMD_TRAY_CLICK
                | CMD_TRAY_MENU
                | CMD_TRAY_SETTINGS
                | CMD_RESTART
                | CMD_SHUTDOWN
                | CMD_LOGOFF
                | CMD_EMPTY_TRASH
                | CMD_SHOW_APP_WINDOWS
                | CMD_WIN_BASE
                | appmenus::CMD_APP_OPEN
        );
        self.close_menu(!opens);
        if cmd == CMD_WIN_BASE && data != 0 {
            // A window entry: activate exactly the window it was built for.
            let h = HWND(data as *mut _);
            if unsafe { IsWindow(Some(h)).as_bool() } && !self.restore_with_genie(h) {
                shell::activate_window(h);
            }
            return;
        }
        if cmd == CMD_TRAY_CLICK || cmd == CMD_TRAY_MENU {
            let mut p = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut p);
            }
            crate::system::tray::click(data as u64, secondary || cmd == CMD_TRAY_MENU, p);
            return;
        }
        self.command(cmd, data, &ctx);
    }

    fn command(&mut self, cmd: u32, data: isize, ctx: &MenuCtx) {
        match cmd {
            appmenus::CMD_APP_KEYS => {
                // After the focus is back in the front app (close_menu gave it back).
                self.pending_keys = appmenus::unpack(data);
                self.one_shot(TIMER_KEYS, 70);
                return;
            }
            appmenus::CMD_APP_OPEN => {
                if let Some(t) = appmenus::target(data) {
                    defer(move || {
                        shell::shell_open(&t, None);
                    });
                }
                return;
            }
            appmenus::CMD_APP_MENU => {
                // Only to the window whose menu was read (it may have closed meanwhile).
                if let MenuSrc::Mirror(h) = self.amenu.src {
                    if h == self.last_fg && !crate::system::winmenu::post_command(h, data as u32) {
                        log(&format!("menu command {data} not delivered"));
                    }
                }
                return;
            }
            _ => {}
        }
        if let Some(keys) = key_combo(cmd) {
            self.pending_keys = keys;
            self.one_shot(TIMER_KEYS, 70);
            return;
        }
        let item = match ctx {
            MenuCtx::Item(k) => self.dock.items.iter().position(|it| &it.key == k),
            _ => None,
        };
        let app_item = self.dock.find_by_hwnd(self.last_fg);
        match cmd {
            // Help > Search…
            341 => self.open_spotlight(),
            CMD_LAUNCH => {
                if let Some(i) = item {
                    self.launch(i);
                }
            }
            CMD_TOGGLE_PIN => {
                if let Some(i) = item {
                    self.toggle_pin(i);
                }
            }
            CMD_CLOSE_ALL => {
                if let Some(i) = item {
                    for h in self.dock.items[i].windows.clone() {
                        shell::close_window(h);
                    }
                }
            }
            CMD_SHOW_IN_EXPLORER => {
                // The real program file, not the taskbar shortcut a default pin is.
                let real = item.and_then(|i| self.item_exe(i));
                if let Some(Launch::Path(p)) = item.map(|i| self.dock.items[i].launch.clone()) {
                    let p = real.unwrap_or(p);
                    defer(move || {
                        shell::shell_open("explorer.exe", Some(&format!("/select,\"{p}\"")));
                    });
                }
            }
            CMD_APP_ABOUT => {
                if let Some(p) = self.about_exe() {
                    defer(move || shell::show_properties(&p));
                }
            }
            CMD_MINIMIZE_ALL if crate::ui::dock::is_command_target(self.last_fg) => match app_item {
                Some(i) => self.dock.items[i].windows.clone().into_iter().for_each(shell::minimize_window),
                None => shell::minimize_window(self.last_fg),
            },
            CMD_BRING_ALL => {
                // Back to front, so the most recent window ends on top (keeps their order).
                if let Some(i) = app_item {
                    let wins = crate::ui::dock::z_sorted(&self.dock.items[i].windows);
                    for h in wins.into_iter().rev() {
                        if unsafe { !IsIconic(h).as_bool() } {
                            shell::activate_window(h);
                        }
                    }
                }
            }
            CMD_CENTER if crate::ui::dock::is_command_target(self.last_fg) => shell::center_window(self.last_fg),
            CMD_TILE_LEFT | CMD_TILE_RIGHT | CMD_TILE_FILL if crate::ui::dock::is_command_target(self.last_fg) => {
                let t = match cmd {
                    CMD_TILE_LEFT => shell::Tile::Left,
                    CMD_TILE_RIGHT => shell::Tile::Right,
                    _ => shell::Tile::Fill,
                };
                shell::tile_window(self.last_fg, t);
            }
            CMD_LOGIN_ITEM => {
                if let Some(i) = item {
                    let target = match &self.dock.items[i].launch {
                        Launch::Path(p) => p.clone(),
                        Launch::Aumid(a) => format!("shell:AppsFolder\\{a}"),
                        Launch::None => return,
                    };
                    // Run entries are matched by the app's real exe (a pin may be a .lnk): an app
                    // that registered itself shows checked and gets no second launcher.
                    let exes = self.login_exes(i);
                    let name = self.dock.items[i].name.clone();
                    let on = !shell::login_item_enabled(&name, &exes);
                    defer(move || shell::set_login_item(&name, &target, &exes, on));
                }
            }
            CMD_SHOW_APP_WINDOWS => {
                if let Some(i) = item {
                    // macOS "Show All Windows": this app's windows side by side (the preview card).
                    // The dock must stay up for it (smart hide would have taken it away).
                    if self.dock.wants_hidden() {
                        self.revealed = true;
                        self.update_dock_visibility();
                    }
                    let saved = self.cfg.window_previews;
                    self.cfg.window_previews = true;
                    self.open_preview(i);
                    self.cfg.window_previews = saved;
                    self.arm_conceal(1500);
                }
            }
            CMD_HIDE_ITEM => {
                if let Some(i) = item {
                    let wins = self.dock.items[i].windows.clone();
                    self.hide_windows(wins);
                }
            }
            CMD_HIDE_OTHERS_ITEM => {
                let wins: Vec<HWND> = self.dock.items.iter().enumerate().filter(|(k, _)| Some(*k) != item).flat_map(|(_, it)| it.windows.clone()).collect();
                self.hide_windows(wins);
            }
            CMD_RECENT => {
                if let Some(p) = self.recent.get(data.max(0) as usize).cloned() {
                    defer(move || {
                        shell::shell_open(&p, None);
                    });
                }
            }
            CMD_RECENT_CLEAR => defer(shell::clear_recent),
            CMD_EDIT_CONFIG => self.open_settings(crate::ui::settings::Pane::General),
            CMD_STACK_OPEN => {
                if let Some(p) = self.stack_paths.get(data.max(0) as usize).cloned() {
                    defer(move || {
                        shell::shell_open(&p, None);
                    });
                }
            }
            CMD_STACK_FOLDER => {
                let d = self.stack_dir.clone();
                defer(move || {
                    shell::shell_open(&d, None);
                });
            }
            CMD_DOCK_SETTINGS => self.open_settings(crate::ui::settings::Pane::Dock),
            CMD_ADD_GAME => {
                if let Some(name) = self.game_candidates.get(data.max(0) as usize).cloned() {
                    if !self.cfg.games.contains(&name) {
                        self.cfg.games.push(name);
                        self.cfg.save();
                        self.game_listed = None;
                    }
                    self.refresh_settings(false);
                }
            }
            CMD_TRAY_PIN => self.toggle_tray_pin(data as u64),
            CMD_TRAY_SETTINGS => defer(|| {
                shell::shell_open("ms-settings:taskbar", None);
            }),
            // Never send window commands to the desktop/taskbar (WM_CLOSE to Progman = Shut Down dialog).
            CMD_HIDE_APP | CMD_QUIT_APP | CMD_MINIMIZE | CMD_ZOOM | CMD_CLOSE_WINDOW | appmenus::CMD_APP_CLOSE if !crate::ui::dock::is_command_target(self.last_fg) => {}
            CMD_HIDE_APP => {
                let wins = match app_item {
                    Some(i) => self.dock.items[i].windows.clone(),
                    None => vec![self.last_fg],
                };
                self.hide_windows(wins);
            }
            CMD_HIDE_OTHERS => {
                let wins: Vec<HWND> = self.dock.items.iter().enumerate().filter(|(k, _)| Some(*k) != app_item).flat_map(|(_, it)| it.windows.clone()).collect();
                self.hide_windows(wins);
            }
            CMD_SHOW_ALL => {
                // macOS: only what Hide / Hide Others put away comes back, not every window
                // that was ever minimized.
                for h in std::mem::take(&mut self.amenu.hidden) {
                    unsafe {
                        if IsWindow(Some(h)).as_bool() && IsIconic(h).as_bool() {
                            let _ = ShowWindowAsync(h, SW_SHOWNOACTIVATE);
                        }
                    }
                }
            }
            CMD_QUIT_APP => match app_item {
                Some(i) => self.dock.items[i].windows.clone().into_iter().for_each(shell::close_window),
                None => shell::close_window(self.last_fg),
            },
            CMD_MINIMIZE => shell::minimize_window(self.last_fg),
            CMD_ZOOM => shell::toggle_maximize(self.last_fg),
            CMD_CLOSE_WINDOW | appmenus::CMD_APP_CLOSE => shell::close_window(self.last_fg),
            // On a worker; WM_APP_TRASH then swaps the full/empty Trash icon.
            CMD_EMPTY_TRASH => shell::empty_recycle_bin(self.dock.fg),
            CMD_RELOAD => self.reload_config(),
            CMD_TOGGLE_SQUIRCLE | CMD_SHAPE_ORIGINAL => {
                self.cfg.squircle_icons = cmd == CMD_TOGGLE_SQUIRCLE;
                self.save_and_apply();
            }
            CMD_TOGGLE_MAGNIFY => {
                // Back to the size it had (like Settings > Dock > Magnification).
                if self.cfg.magnification > 1.01 {
                    self.last_mag = self.cfg.magnification;
                    self.cfg.magnification = 1.0;
                } else {
                    self.cfg.magnification = self.last_mag.max(1.2);
                }
                self.save_and_apply();
            }
            CMD_MODE_SMART | CMD_MODE_ALWAYS | CMD_MODE_AUTOHIDE => {
                self.cfg.dock_mode = match cmd {
                    CMD_MODE_SMART => DockMode::Smart,
                    CMD_MODE_ALWAYS => DockMode::Always,
                    _ => DockMode::AutoHide,
                };
                self.cfg.save();
                self.apply_dock_mode();
            }
            CMD_TOGGLE_GENIE | CMD_SCALE_EFFECT => {
                let on = cmd == CMD_TOGGLE_GENIE;
                if on == self.cfg.genie {
                    return;
                }
                self.cfg.genie = on;
                self.cfg.save();
                if self.cfg.genie {
                    shell::disable_min_animation();
                } else {
                    self.genie.cancel_all();
                    self.genie.clear_cache();
                    self.genie.release_gpu();
                    shell::restore_min_animation();
                    self.recheck_deferred_fullscreen();
                }
                self.retarget_location_hook();
            }
            CMD_TOGGLE_PREVIEWS => {
                self.cfg.window_previews = !self.cfg.window_previews;
                self.cfg.save();
                self.close_preview();
            }
            CMD_GLASS_CLEAR | CMD_GLASS_NORMAL | CMD_GLASS_TINTED => {
                self.cfg.glass_tint = match cmd {
                    CMD_GLASS_CLEAR => 0.0,
                    CMD_GLASS_NORMAL => 0.25,
                    _ => 0.75,
                };
                self.save_and_apply();
            }
            CMD_QUIT => {
                self.cleanup();
                unsafe { PostQuitMessage(0) };
            }
            other => defer(move || global_command(other)),
        }
    }

    /// Dock mode changed (menu or config reload): reserved space, hooks and visibility.
    fn apply_dock_mode(&mut self) {
        self.revealed = false;
        self.kill(TIMER_CONCEAL);
        self.set_appbar_positions();
        self.retarget_location_hook();
        self.cover = self.compute_cover();
        self.update_dock_visibility();
        self.start_anim();
    }

    fn toggle_pin(&mut self, i: usize) {
        let it = &mut self.dock.items[i];
        match it.kind {
            Kind::Pinned => {
                if it.windows.is_empty() {
                    // No longer pinned: if a window shows up before the fade ends, it comes
                    // back as a plain running app (not as a pin).
                    it.kind = Kind::Running;
                    it.leaving = true;
                } else {
                    it.kind = Kind::Running;
                    let it = self.dock.items.remove(i);
                    let pos = self.dock.items.iter().position(|x| x.kind == Kind::Trash).unwrap_or(self.dock.items.len());
                    self.dock.items.insert(pos, it);
                }
            }
            Kind::Running => {
                if it.pin_spec().is_none() {
                    return;
                }
                it.kind = Kind::Pinned;
                let it = self.dock.items.remove(i);
                let pos = self.dock.items.iter().position(|x| x.kind != Kind::Pinned).unwrap_or(self.dock.items.len());
                self.dock.items.insert(pos, it);
            }
            Kind::Trash => return,
        }
        self.cfg.pins = self.dock.pin_specs();
        self.cfg.save();
        self.start_anim();
    }

    // ------------------------------------------------------------ dispatch

    fn handle(&mut self, _hwnd: HWND, role: isize, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        // After Quit / log-off cleanup, messages still in the queue (foreground changes,
        // timers, shell hooks) must not hide the taskbar again or show windows.
        if self.cleaned_up {
            return None;
        }
        if msg == self.msg_shellhook {
            self.on_shellhook(wp.0 as u32, HWND(lp.0 as *mut _));
            return Some(LRESULT(0));
        }
        if msg == self.msg_taskbar_created {
            if role == ROLE_DOCK_FG {
                self.on_taskbar_created();
            }
            return Some(LRESULT(0));
        }
        let x = (lp.0 & 0xFFFF) as i16 as f32;
        let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f32;
        match msg {
            WM_APP_FOREGROUND => self.on_foreground(),
            crate::system::tray::WM_APP_TRAY => {
                crate::system::tray::ack();
                // Tooltip-only updates (a meter app, once a second) change nothing on screen.
                if self.refresh_tray() {
                    self.render_bar();
                }
                if self.strip.open {
                    let icons = self.strip_icons();
                    let (right, top) = self.strip_place();
                    self.strip.show(&self.gfx, &self.pal, icons, right, top, self.mon, self.scale, true);
                }
            }
            WM_HOTKEY if role == ROLE_DOCK_FG => self.on_hotkey(wp.0 as i32),
            crate::features::WM_APP_WORKFLOW => {
                let acts = self.wf.drain();
                self.apply_wf(acts);
            }
            // A liquid-edge bake finished (ui/lens.rs worker).
            crate::ui::lens::WM_APP_LENS => {
                if self.dock.lens.collect() {
                    self.lens_check(true);
                    self.render_dock();
                    self.start_anim();
                }
            }
            // Background icon loads finished (dock.rs IconLoader).
            crate::ui::dock::WM_APP_ICONS => {
                if self.dock.collect_icons() {
                    self.render_dock();
                    self.start_anim();
                }
            }
            // Wallpaper tone computed off-thread: wParam = luminance x 1000, lParam = generation.
            crate::ui::icons::WM_APP_TONE => {
                if let Some(b) = &mut self.bar {
                    if !b.glass && lp.0 == b.tone_gen {
                        let light = crate::ui::bar::light_text_for(wp.0 as f32 / 1000.0, Some(b.light_text));
                        if b.light_text != light {
                            b.light_text = light;
                            self.render_bar();
                        }
                    }
                }
            }
            // The menu never got the focus: outside click / focus change seen by its watcher.
            crate::ui::menu::WM_APP_MENU_WATCH => self.close_menu(false),
            crate::ui::traystrip::WM_APP_STRIP_WATCH => self.close_strip(),
            WM_CAPTURECHANGED if role == ROLE_DOCK_FG => {
                // Lost the mouse capture mid-drag (another window took it): settle and save.
                if lp.0 != self.dock.fg.0 as isize && self.dock.dragging() {
                    // Leave tracking lapsed during the drag: re-arm it (see WM_LBUTTONUP).
                    self.dock.tracking = true;
                    Self::track_leave(self.dock.fg);
                }
                if lp.0 != self.dock.fg.0 as isize && (self.dock.cancel_drag() | self.dock.take_order_dirty()) {
                    self.cfg.pins = self.dock.pin_specs();
                    self.cfg.save();
                    self.render_dock();
                    self.start_anim();
                }
            }
            WM_APP_QUIT => self.command(CMD_QUIT, 0, &MenuCtx::DockBg),
            WM_APP_LIQUID_LOST => {
                // The GPU device went away (driver reset/update): a new engine on a new device,
                // else the DWM glass. Never in game mode (the engine is off there anyway).
                log("liquid glass: device lost, restarting");
                // Same recovery as a display reset: new engine, fresh visuals, everything redrawn.
                if !self.game_mode {
                    self.on_display_change();
                }
            }
            // Command-line requests (scripts, tests) never show or grab anything over a game.
            WM_APP_SHOT | WM_APP_PANEL | WM_APP_MENU | WM_APP_TEST if self.game_mode => {
                log("command ignored: game mode");
            }
            WM_APP_SHOT if wp.0 != 0 => {
                crate::ui::liquid::record(wp.0 == 1);
                log(&format!("record: {}", if wp.0 == 1 { "on" } else { "off" }));
            }
            WM_APP_SHOT => {
                let dir = crate::config::dir().join("shots");
                let _ = std::fs::create_dir_all(&dir);
                let r = crate::ui::liquid::screenshot(&dir.join("screen.png"));
                log(&format!("screenshot: {r:?}"));
            }
            WM_APP_PANEL => match wp.0 {
                0 => self.open_panel(Seg::Battery),
                1 => self.open_panel(Seg::Wifi),
                2 => self.open_panel(Seg::Control),
                3 => self.open_panel(Seg::Clock),
                // `--panel close`: whatever hangs under the bar (a status panel or a bar menu).
                _ => {
                    if matches!(self.menu_ctx, Some(MenuCtx::Bar(_))) {
                        self.close_menu(true);
                    }
                    self.close_panel(true);
                }
            },
            WM_APP_MENU => {
                // High word of lParam: bit 0 = peek (show without the focus, close after 2 s),
                // bit 1 = shot (render to %APPDATA%root\shots only), bit 2 = with Alt held.
                let peek = (lp.0 >> 16) & 1 == 1;
                let shot = (lp.0 >> 17) & 1 == 1;
                let alt = (lp.0 >> 18) & 1 == 1;
                let lp = LPARAM(lp.0 & 0xFFFF);
                if shot && wp.0 == 11 && !self.strip.open {
                    let icons = self.strip_icons();
                    let (right, top) = self.strip_place();
                    self.strip.show(&self.gfx, &self.pal, icons, right, top, self.mon, self.scale, false);
                    let dir = crate::config::dir().join("shots");
                    let _ = std::fs::create_dir_all(&dir);
                    let (x, y) = self.strip.snapshot(&self.gfx, &self.pal, &dir.join("root.png"));
                    let _ = std::fs::remove_file(dir.join("sub.png"));
                    let _ = std::fs::write(dir.join("layout.txt"), format!("root {x} {y}
"));
                    return Some(LRESULT(0));
                }
                if shot && (20..=23).contains(&wp.0) {
                    use crate::ui::settings::{Pane, Settings};
                    let pane = [Pane::General, Pane::Dock, Pane::MenuBar, Pane::Games][wp.0 - 20];
                    if self.settings.is_none() {
                        if let Ok(mut st) = Settings::open(&self.gfx, pane, self.mon, self.scale, self.pal.dark) {
                            let extra = crate::ui::settings::Extra { autostart: shell::autostart_enabled() };
                            st.refresh(&self.gfx, &self.cfg, &extra, self.mon, true);
                            let dir = crate::config::dir().join("shots");
                            let _ = std::fs::create_dir_all(&dir);
                            st.snapshot(&self.gfx, &self.pal, &dir.join("settings.png"));
                            st.close();
                        }
                    }
                    return Some(LRESULT(0));
                }
                if shot {
                    let sub = (lp.0 > 0).then(|| (lp.0 - 1) as usize);
                    let spec = match wp.0 {
                        k @ (0..=6 | 8..=10 | 40..=59) => self.bar_seg_for_code(k).map(|seg| {
                            let items = match seg {
                                Seg::Extra(i) => self.extra_menu(i as usize),
                                Seg::TrayMore => self.tray_menu_items(),
                                s => self.bar_menu_items(s),
                            };
                            let x = self.bar_menu_x(seg);
                            let y = self.bar.as_ref().map(|b| b.y + b.h + (2.0 * self.scale) as i32).unwrap_or(self.mon.top);
                            (items, (x, y), false, false)
                        }),
                        7 => {
                            let b = self.dock.rest_bounds();
                            let (x, y) = ((b.right - self.dock.geo.ov_x - 6) as f32, ((b.top + b.bottom) / 2 - self.dock.geo.ov_y) as f32);
                            let (items, anchor, _) = self.dock_menu_spec(x, y);
                            Some((items, anchor, true, true))
                        }
                        k if k >= 100 && k - 100 < self.dock.items.len() => {
                            let (ax, _) = self.dock.item_anchor(k - 100);
                            let b = self.dock.rest_bounds();
                            let (x, y) = ((ax - self.dock.geo.ov_x) as f32, ((b.top + b.bottom) / 2 - self.dock.geo.ov_y) as f32);
                            let (items, anchor, _) = self.dock_menu_spec(x, y);
                            Some((items, anchor, true, true))
                        }
                        _ => None,
                    };
                    if let Some((items, anchor, up, center)) = spec {
                        let dir = crate::config::dir().join("shots");
                        self.menu.snapshot(&self.gfx, &self.pal, items, anchor, up, center, self.mon, self.scale, sub, alt, &dir);
                    }
                    return Some(LRESULT(0));
                }
                self.menu.peek = peek;
                let seg = match wp.0 {
                    k @ (0..=6 | 40..=59) => self.bar_seg_for_code(k),
                    _ => None,
                };
                match (seg, wp.0) {
                    (Some(s), _) => self.open_bar_menu(s),
                    (None, 7) => {
                        let b = self.dock.rest_bounds();
                        let (x, y) = ((b.right - self.dock.geo.ov_x - 6) as f32, ((b.top + b.bottom) / 2 - self.dock.geo.ov_y) as f32);
                        self.dock_menu(x, y);
                    }
                    (None, k) if k >= 100 && k - 100 < self.dock.items.len() => {
                        let (ax, _) = self.dock.item_anchor(k - 100);
                        let b = self.dock.rest_bounds();
                        let (x, y) = ((ax - self.dock.geo.ov_x) as f32, ((b.top + b.bottom) / 2 - self.dock.geo.ov_y) as f32);
                        self.dock_menu(x, y);
                    }
                    _ => self.close_menu(true),
                }
                if lp.0 > 0 && self.menu.is_open() {
                    self.menu.open_sub_at(&self.gfx, &self.pal, (lp.0 - 1) as usize);
                }
                self.menu.peek = false;
                if peek {
                    self.one_shot(TIMER_MENU_PEEK, 2000);
                }
            }
            WM_APP_TEST => self.on_test(wp.0, lp.0),
            crate::ui::dialog::WM_APP_DIALOG => self.open_dialog(wp.0),
            shell::WM_APP_TRASH => self.dock.refresh_trash(true),
            WM_APP_RESCAN => self.one_shot(TIMER_RESCAN, 150),
            WM_APP_LOCATION => {
                LOC_PENDING.store(false, Ordering::Relaxed);
                // At most one pass per frame: a drag posts again as soon as this one is taken.
                let frame = Duration::from_millis(8);
                if self.last_location.is_some_and(|t| t.elapsed() < frame) {
                    self.one_shot(TIMER_LOCATION, 10);
                } else {
                    self.on_location();
                }
            }
            WM_APP_MINIMIZE => self.on_minimize_event(wp.0 != 0, HWND(lp.0 as *mut _)),
            WM_APP_MOVESIZE => {
                // Windows may still snap the window (dropped at the top edge = maximize): decide
                // a moment later, on what it really became.
                self.move_end = lp.0;
                self.bar_fill(false);
                // The genie's capture view was left alone during the drag: place it now.
                self.evaluate_cover();
                self.one_shot(TIMER_MOVE_END, 250);
            }
            WM_APP_VDSWITCH => {
                if wp.0 == 1 {
                    self.start_vd_switch(HWND(lp.0 as *mut _));
                } else if self.vd_switcher == lp.0 {
                    self.kill(TIMER_VDSWITCH);
                    self.end_vd_switch();
                }
            }
            WM_APP_BARCHECK => {
                FILL_PENDING.store(false, Ordering::Relaxed);
                // Let the burst of show/hide events of one action settle first.
                self.one_shot(TIMER_FILL_CHECK, 40);
            }
            WM_APP_FLYOUT => {
                if !self.game_mode {
                    let h = HWND(lp.0 as *mut _);
                    self.check_flyout_hwnd(h);
                    // A Store app comes to the front while still cloaked (its launch animation):
                    // the foreground event found nothing to name, so name it once it is shown.
                    if h == unsafe { GetForegroundWindow() } && self.update_app_name() {
                        self.render_bar();
                    }
                    // A live wallpaper (Wallpaper Engine, Lively) showing its window on the desktop.
                    if self.dock.lens.active() && crate::ui::lens::desktop_child(h) {
                        self.lens_check(true);
                    }
                }
            }
            WM_APP_PANEL_ASYNC => {
                if let Some(e) = self.panel.on_async(&self.gfx, &self.pal) {
                    self.panel_ext(e);
                }
                if let Some(ms) = self.panel.want_refresh.take() {
                    self.one_shot(TIMER_PANEL_REFRESH, ms);
                }
                if self.panel.take_anim() {
                    self.start_anim();
                }
            }
            WM_APP_APPBAR => self.on_appbar(wp.0 as u32, lp.0),
            WM_APP_NET => {
                if let Some(b) = &mut self.bar {
                    if b.net_level != wp.0 as i32 {
                        b.net_level = wp.0 as i32;
                        self.render_bar();
                    }
                }
            }
            WM_TIMER if role != ROLE_MENU_FG => self.on_timer(wp.0),
            WM_POWERBROADCAST => {
                // Broadcasts reach every top-level aroot window; the power-setting
                // notifications arrive at the bar (and the open panel). Act once.
                let resume = matches!(wp.0 as u32, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND);
                let bar_msg = self.bar.as_ref().map(|b| b.fg == _hwnd).unwrap_or(false);
                if resume && role == ROLE_DOCK_FG {
                    self.arm_clock();
                    // Monitors, refresh rate and windows may all have changed while asleep.
                    self.one_shot(TIMER_RELAYOUT, 600);
                    self.one_shot(TIMER_RESCAN, 800);
                    self.one_shot(TIMER_GAME1, 1000);
                    if let Some(b) = &mut self.bar {
                        b.update_battery();
                    }
                    self.render_bar();
                } else if bar_msg && self.bar.as_mut().map(|b| b.update_battery()).unwrap_or(false) {
                    self.render_bar();
                }
                // The open Battery panel follows power changes live (its power-setting
                // notifications and the status broadcast arrive at the panel window).
                if _hwnd == self.panel.fg && self.panel.open && self.panel.kind == Some(PanelKind::Battery) {
                    self.panel.refresh(&self.gfx, &self.pal);
                }
                // Battery saver switches the glass between blur and its solid fallback.
                if role == ROLE_DOCK_FG && backdrop::refresh_solid() {
                    self.apply_palette();
                }
                return Some(LRESULT(1));
            }
            WM_SETTINGCHANGE => {
                if role == ROLE_DOCK_FG {
                    // Contrast theme, "Animation effects" or the accent colour changed (HIG:
                    // follow the system appearance). Cheap: two SPI reads and one registry value.
                    let look_changed = crate::ui::appearance::refresh();
                    if look_changed {
                        backdrop::refresh_solid();
                        self.apply_palette();
                    }
                    if wp.0 as u32 == SPI_SETDESKWALLPAPER.0 {
                        self.dock.lens.wallpaper_changed();
                        self.update_wallpaper_tone();
                        self.render_bar();
                    } else if lp.0 != 0 {
                        let s = unsafe { PCWSTR(lp.0 as *const u16).to_string().unwrap_or_default() };
                        // Theme switch, or transparency effects toggled (glass <-> solid fallback).
                        let solid_changed = s == "ImmersiveColorSet" && backdrop::refresh_solid();
                        if s == "ImmersiveColorSet" && (want_dark(&self.cfg) != self.pal.dark || solid_changed) {
                            self.apply_palette();
                        }
                    }
                }
                return None;
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                self.one_shot(TIMER_RELAYOUT, 400);
                return Some(LRESULT(0));
            }
            WM_ENDSESSION => {
                if wp.0 != 0 {
                    self.cleanup();
                }
                return Some(LRESULT(0));
            }
            WM_ACTIVATE if role == ROLE_MENU_FG => {
                if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    self.close_menu(false);
                }
                return Some(LRESULT(0));
            }
            WM_ACTIVATE if role == ROLE_PANEL_FG => {
                if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    self.close_panel(false);
                }
                return Some(LRESULT(0));
            }
            WM_KEYDOWN | WM_SYSKEYDOWN if role == ROLE_MENU_FG => self.popup_key(wp.0 as u16),
            // Alt released: the alternates go away. Sys keys are swallowed so Alt never puts the
            // menu window into Windows' own menu mode.
            WM_KEYUP | WM_SYSKEYUP if role == ROLE_MENU_FG => {
                if matches!(VIRTUAL_KEY(wp.0 as u16), VK_MENU | VK_LMENU | VK_RMENU) {
                    self.menu.set_alt(&self.gfx, &self.pal, false);
                }
            }
            WM_SYSCHAR if role == ROLE_MENU_FG => {}
            WM_CHAR if role == ROLE_MENU_FG => {
                if let Some(c) = char::from_u32(wp.0 as u32) {
                    self.menu.on_char(&self.gfx, &self.pal, c);
                }
            }
            WM_MOUSEWHEEL if role == ROLE_MENU_FG || role == ROLE_SUBMENU_FG => {
                self.menu.on_wheel(&self.gfx, &self.pal, ((wp.0 >> 16) & 0xFFFF) as i16);
            }
            WM_TIMER if role == ROLE_MENU_FG => self.menu.on_timer(&self.gfx, &self.pal, wp.0),
            WM_KEYDOWN | WM_SYSKEYDOWN if role == ROLE_DOCK_FG && self.dock.kbd.is_some() => self.dock_key(VIRTUAL_KEY(wp.0 as u16)),
            WM_ACTIVATE if role == ROLE_DOCK_FG => {
                if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE && self.dock.kbd.is_some() {
                    self.dock_keyboard(false);
                }
                return Some(LRESULT(0));
            }
            WM_KEYDOWN if role == ROLE_PANEL_FG => {
                if VIRTUAL_KEY(wp.0 as u16) == VK_ESCAPE {
                    // A Control Center detail view goes back to the grid first (macOS).
                    if self.panel.back(&self.gfx, &self.pal) {
                        self.start_anim();
                    } else {
                        self.close_panel(true);
                    }
                } else {
                    let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                    let ext = self.panel.on_key(&self.gfx, &self.pal, wp.0 as u16, shift);
                    if let Some(ms) = self.panel.want_refresh.take() {
                        self.one_shot(TIMER_PANEL_REFRESH, ms);
                    }
                    if self.panel.pending_bright.is_some() && !self.bright_armed {
                        self.bright_armed = true;
                        self.one_shot(TIMER_PANEL_BRIGHT, 60);
                    }
                    if self.panel.take_anim() {
                        self.start_anim();
                    }
                    if let Some(e) = ext {
                        self.panel_ext(e);
                    }
                }
            }
            // Lost the mouse capture mid-drag (another window took it): end the drag.
            WM_CAPTURECHANGED if role == ROLE_PANEL_FG => self.panel.cancel_drag(&self.gfx, &self.pal),
            WM_CLOSE if role == ROLE_SETTINGS => self.close_settings(),
            WM_ERASEBKGND if role == ROLE_SETTINGS => return Some(LRESULT(1)),
            WM_PAINT if role == ROLE_SETTINGS => {
                if let Some(st) = &mut self.settings {
                    st.on_paint(&self.gfx, &self.pal);
                } else {
                    return None;
                }
            }
            WM_KEYDOWN if role == ROLE_SETTINGS => {
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                if let Some(st) = &mut self.settings {
                    let out = st.on_key(wp.0 as u16, ctrl, shift);
                    self.settings_outcome(out);
                }
            }
            WM_MOUSEWHEEL if role == ROLE_SETTINGS => {
                if let Some(st) = &mut self.settings {
                    st.on_wheel(((wp.0 >> 16) & 0xFFFF) as i16);
                }
            }
            WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP if role == ROLE_SETTINGS => {
                if let Some(st) = &mut self.settings {
                    let out = st.on_mouse(msg, x, y);
                    self.settings_outcome(out);
                }
            }
            // The mouse was taken away mid-drag (Alt+Tab, a system dialog): the slider ends there.
            WM_CAPTURECHANGED if role == ROLE_SETTINGS => {
                if let Some(st) = &mut self.settings {
                    let out = st.capture_lost();
                    self.settings_outcome(out);
                }
            }
            WM_CLOSE => return Some(LRESULT(0)),
            WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONUP => match role {
                ROLE_DOCK_FG => self.dock_mouse(msg, x, y),
                ROLE_BAR_FG => self.bar_mouse(msg, x),
                ROLE_MENU_FG => self.popup_mouse(Which::Root, msg, x, y),
                ROLE_SUBMENU_FG => self.popup_mouse(Which::Sub, msg, x, y),
                ROLE_STRIP_FG => self.strip_mouse(msg, x, y),
                ROLE_PANEL_FG => self.panel_mouse(msg, x, y),
                ROLE_PREVIEW_FG => self.preview_mouse(msg, x, y),
                _ => return None,
            },
            _ => return None,
        }
        Some(LRESULT(0))
    }

    fn cleanup(&mut self) {
        if self.cleaned_up {
            return;
        }
        self.cleaned_up = true;
        self.wf.cleanup();
        unsafe {
            for h in self.hooks.drain(..) {
                let _ = UnhookWinEvent(h);
            }
            for h in self.power_notify.drain(..) {
                let _ = UnregisterPowerSettingNotification(h);
            }
            if !self.net_handle.is_invalid() {
                let _ = CancelMibChangeNotify2(self.net_handle);
            }
            let _ = DeregisterShellHookWindow(self.dock.fg);
            if let Some((h, _)) = self.loc_hook.take() {
                let _ = UnhookWinEvent(h);
            }
        }
        self.genie.cancel_all();
        self.register_hotkeys(false);
        self.close_settings();
        crate::system::tray::stop();
        shell::restore_min_animation();
        self.preview.hide();
        self.menu.hide_now();
        self.strip.hide();
        self.panel.hide();
        if let Some(b) = &self.bar {
            shell::appbar_remove(b.fg);
        }
        shell::appbar_remove(self.dock.bg);
        shell::restore_taskbar();
        self.show_all(false);
    }
}

/// Flyouts that were already open when aroot started. The Quick Settings host
/// (`ControlCenterWindow`) is NOT listed by EnumWindows/FindWindow (see Flyout Repositioning);
/// when open it is the foreground window, which `on_foreground` -> `check_flyout` already
/// handles. Notifications / Search are CoreWindows that EnumWindows does list;
/// `check_flyout_hwnd` classifies them by process.
/// The bold app menu (D2). `about` = there is a program to describe.
fn app_menu(app: &str, about: bool, win: bool, settings: Option<MenuItem>, show_all: bool) -> Vec<MenuItem> {
    let mut v = vec![MenuItem::new(format!("About {app}"), CMD_APP_ABOUT).enabled(about), MenuItem::sep()];
    if let Some(st) = settings {
        v.push(st);
        v.push(MenuItem::sep());
    }
    v.extend([
        MenuItem::new(format!("Hide {app}"), CMD_HIDE_APP).enabled(win),
        MenuItem::new("Hide Others", CMD_HIDE_OTHERS),
        MenuItem::new("Show All", CMD_SHOW_ALL).enabled(show_all),
        MenuItem::sep(),
        MenuItem::new(format!("Quit {app}"), CMD_QUIT_APP).enabled(win),
    ]);
    v
}

/// aroot's Window menu (D4): Minimize, Zoom, Move & Resize | the app's own window items (tabs,
/// panes) | Bring All to Front | the app's windows.
fn window_menu(win: bool, keys: bool, bring: bool, extras: Vec<MenuItem>, list: Vec<MenuItem>) -> Vec<MenuItem> {
    let mut v = vec![
        // No shortcut hint: Win+↓ restores a maximized window instead of minimizing it.
        MenuItem::new("Minimize", CMD_MINIMIZE).enabled(win).alt(MenuItem::new("Minimize All", CMD_MINIMIZE_ALL).enabled(win)),
        MenuItem::new("Zoom", CMD_ZOOM).enabled(win),
        MenuItem::submenu(
            "Move & Resize",
            vec![
                MenuItem::new("Left", CMD_TILE_LEFT).enabled(win),
                MenuItem::new("Right", CMD_TILE_RIGHT).enabled(win),
                MenuItem::new("Fill", CMD_TILE_FILL).enabled(win),
                MenuItem::new("Center", CMD_CENTER).enabled(win),
                MenuItem::sep(),
                MenuItem::new("Snap Layouts…", 335).key("Win+Z").enabled(keys),
            ],
        ),
    ];
    if !extras.is_empty() {
        v.push(MenuItem::sep());
        v.extend(extras);
    }
    v.push(MenuItem::sep());
    v.push(MenuItem::new("Bring All to Front", CMD_BRING_ALL).enabled(bring));
    if !list.is_empty() {
        v.push(MenuItem::sep());
        v.extend(list);
    }
    v
}

/// `aroot --menus-render <dir> <exe|desktop|mirror-sample> [light|dark]`: build the menu bar and
/// every menu the given app gets, and save them as PNGs in `<dir>`, without showing a window,
/// touching the taskbar or the running instance. For checking menus by eye.
pub fn render_menus(out: &str, exe: &str, dark: bool) {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
    }
    let Ok(gfx) = Gfx::new() else { return };
    let pal = Palette::new(dark, 0.25, crate::config::Accent::Blue);
    // The DWM face simulated over a plain stand-in wallpaper (as `--cc-render`).
    crate::ui::gfx::set_sim_backdrop(Some(if dark { crate::ui::gfx::col(0.11, 0.13, 0.19, 1.0) } else { crate::ui::gfx::col(0.66, 0.74, 0.84, 1.0) }));
    let host = || GlassHost::new(None, HWND::default(), dark);
    let (Ok(root), Ok(sub)) = (Popup::new(&gfx, host(), HWND::default()), Popup::new(&gfx, host(), HWND::default())) else { return };
    let mut menu = Menu::new(root, sub);
    let mon = RECT { left: 0, top: 0, right: 1600, bottom: 1000 };
    let s = 1.0;
    let dir = std::path::Path::new(out);
    let _ = std::fs::create_dir_all(dir);

    // The app: a profile, the desktop, or a mirrored Win32 menu bar of our own (hidden) window.
    let mut sample = HWND::default();
    let (app, ctx, set) = match exe {
        "desktop" => {
            let ctx = appmenus::Ctx { keys: false, desktop: true };
            let set = appmenus::profile_set(appmenus::Profile::Finder, &ctx);
            ("File Explorer".to_string(), ctx, set)
        }
        "mirror-sample" => {
            sample = unsafe { sample_menu_window() };
            let ctx = appmenus::Ctx { keys: true, desktop: false };
            let set = appmenus::mirror_set(crate::system::winmenu::read(sample, None), true);
            ("Notepad++".to_string(), ctx, set)
        }
        e => {
            let class = if e.eq_ignore_ascii_case("explorer.exe") { "CabinetWClass" } else { "" };
            let ctx = appmenus::Ctx { keys: true, desktop: false };
            let set = match appmenus::profile_for(e, class) {
                Some(p) => appmenus::profile_set(p, &ctx),
                None => appmenus::fallback_set(&ctx),
            };
            (sysinfo::file_stem(e), ctx, set)
        }
    };
    let win = !ctx.desktop;
    let list = if win {
        vec![
            MenuItem::new(format!("{app} — Document"), CMD_WIN_BASE).mark(Mark::Check),
            MenuItem::new(format!("{app} — Notes"), CMD_WIN_BASE),
            MenuItem::new(format!("{app} — Minimized"), CMD_WIN_BASE).mark(Mark::Diamond),
        ]
    } else {
        Vec::new()
    };
    let app_items = app_menu(&app, true, win, set.settings.clone(), true);
    let mut all = vec![(app.clone(), app_items.clone())];
    let mut menus: Vec<(String, Vec<MenuItem>)> = Vec::new();
    for m in &set.menus {
        let items = match m.role {
            Role::Window => window_menu(win, ctx.keys, win, m.items.clone(), list.clone()),
            _ => m.items.clone(),
        };
        all.push((m.title.clone(), if m.role == Role::Window { window_menu(win, ctx.keys, win, m.items.clone(), Vec::new()) } else { items.clone() }));
        menus.push((m.title.clone(), items));
    }
    let pool = appmenus::search_pool(&all);
    let mut shots: Vec<(String, Vec<MenuItem>)> = vec![("00-app".into(), app_items)];
    for (k, (t, items)) in menus.iter().enumerate() {
        let items = if Some(t.as_str()) == set.menus.last().map(|m| m.title.as_str()) {
            vec![MenuItem::search_field(pool.clone(), items.clone())]
        } else {
            items.clone()
        };
        shots.push((format!("{:02}-{}", k + 1, t.to_lowercase().replace(' ', "-")), items));
    }
    // The Help search with something typed.
    let mut field = MenuItem::search_field(pool, Vec::new());
    field.label = "new".into();
    shots.push(("99-help-search".into(), vec![field]));
    for (name, items) in shots {
        let sub_row = items.iter().position(|i| i.has_sub());
        menu.snapshot(&gfx, &pal, items, (40, 40), false, false, mon, s, sub_row, false, &dir.join(&name));
    }

    // The bar itself.
    if let Ok(mut bar) = Bar::new(&gfx, host(), HWND::default()) {
        bar.configure(&gfx, RECT { left: 0, top: 0, right: 1440, bottom: 900 }, s, 24.0, "");
        bar.app_name = app;
        bar.titles = set.titles();
        bar.glass = true;
        bar.light_text = dark;
        bar.battery = Some((76, crate::ui::bar::Power::Battery));
        let _ = bar.snapshot(&gfx, &pal, &dir.join("bar.png"));
    }
    if !sample.is_invalid() {
        unsafe {
            let _ = DestroyWindow(sample);
        }
    }
}

/// A hidden window of our own with a Notepad++-like Win32 menu bar, to show what mirroring
/// does without touching another app.
unsafe fn sample_menu_window() -> HWND {
    let Ok(h) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("aroot mirror sample"), WS_OVERLAPPEDWINDOW, 0, 0, 100, 100, None, None, None, None) else {
        return HWND::default();
    };
    let add = |m: HMENU, id: usize, t: &str, flags: MENU_ITEM_FLAGS| {
        let t = HSTRING::from(t);
        let _ = AppendMenuW(m, flags, id, &t);
    };
    let popup = |items: &[(&str, usize, MENU_ITEM_FLAGS)]| -> HMENU {
        let m = CreatePopupMenu().unwrap_or_default();
        for (t, id, f) in items {
            if t.is_empty() {
                let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
            } else {
                add(m, *id, t, *f);
            }
        }
        m
    };
    let s = MF_STRING;
    let recent = popup(&[("&1: C:\\notes\\todo.txt", 11, s), ("&2: C:\\src\\main.rs", 12, s)]);
    let file = popup(&[
        ("&New\tCtrl+N", 1, s),
        ("&Open...\tCtrl+O", 2, s),
        ("", 0, s),
        ("&Save\tCtrl+S", 3, s),
        ("Save &As...\tCtrl+Alt+S", 4, s),
        ("Save a Copy As...", 5, s | MF_GRAYED),
        ("", 0, s),
        ("&Print...\tCtrl+P", 6, s),
        ("", 0, s),
        ("E&xit\tAlt+F4", 7, s),
    ]);
    let _ = InsertMenuW(file, 3, MF_BYPOSITION | MF_POPUP, recent.0 as usize, w!("Recent &Files"));
    let edit = popup(&[("&Undo\tCtrl+Z", 21, s), ("&Redo\tCtrl+Y", 22, s | MF_GRAYED), ("", 0, s), ("Cu&t\tCtrl+X", 23, s), ("&Copy\tCtrl+C", 24, s), ("&Paste\tCtrl+V", 25, s)]);
    let view = popup(&[("Always on &Top", 31, s), ("&Word Wrap", 32, s | MF_CHECKED), ("Show &Symbol", 33, s)]);
    let plugins = popup(&[("Plugins &Admin...", 41, s), ("Open Plugins &Folder...", 42, s)]);
    let window = popup(&[("&Windows...", 51, s), ("Sort By &Name A to Z", 52, s)]);
    let help = popup(&[("&About Notepad++\tF1", 61, s), ("Notepad++ &Home", 62, s)]);
    let Ok(bar) = CreateMenu() else { return h };
    for (m, t) in [(file, "&File"), (edit, "&Edit"), (view, "&View"), (plugins, "&Plugins"), (window, "&Window"), (help, "&?")] {
        let t = HSTRING::from(t);
        let _ = AppendMenuW(bar, MF_POPUP, m.0 as usize, &t);
    }
    let _ = SetMenu(h, Some(bar));
    h
}

fn visible_flyout_candidates() -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<HWND>);
        if IsWindowVisible(h).as_bool() && !sysinfo::is_cloaked(h) && sysinfo::class_name(h) == "Windows.UI.Core.CoreWindow" {
            v.push(h);
        }
        TRUE
    }
    let mut v = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize));
        let fg = GetForegroundWindow();
        v.retain(|h| *h != fg);
    }
    v
}

fn panel_kind(seg: Seg) -> Option<PanelKind> {
    match seg {
        Seg::Battery => Some(PanelKind::Battery),
        Seg::Wifi => Some(PanelKind::Wifi),
        Seg::Control => Some(PanelKind::Control),
        // aroot's own calendar (dates from the vault); Windows notifications are linked from it.
        Seg::Clock => Some(PanelKind::Calendar),
        _ => None,
    }
}

fn covers_monitor(h: HWND) -> bool {
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_err() {
            return false;
        }
        let style = WINDOW_STYLE(GetWindowLongPtrW(h, GWL_STYLE) as u32);
        if IsZoomed(h).as_bool() && style.contains(WS_CAPTION) {
            return false;
        }
        let hmon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

// ---------------------------------------------------------------- dock drop target (OLE)

enum DropEv {
    Enter(Vec<String>, i32, i32),
    Over(i32, i32),
    Leave,
    Drop(i32, i32),
}

/// Where files dragged over the dock would land.
#[derive(Clone, Copy)]
enum DropAt {
    None,
    /// On this item (open with it, into its folder, to the Trash).
    Item(usize),
    /// Pinned in front of this item.
    Gap(usize),
}

/// What opens files dropped on a dock app.
#[derive(Clone)]
enum OpenWith {
    Exe(String),
    Aumid(String),
}

#[windows::core::implement(windows::Win32::System::Ole::IDropTarget)]
struct DockDrop {
    _p: (),
}

/// File paths in a dragged data object (CF_HDROP).
fn dropped_files(obj: Option<&windows::Win32::System::Com::IDataObject>) -> Vec<String> {
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Ole::{ReleaseStgMedium, CF_HDROP};
    let Some(obj) = obj else { return Vec::new() };
    let fmt = FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
    let mut out = Vec::new();
    unsafe {
        if let Ok(mut med) = obj.GetData(&fmt) {
            let hdrop = HDROP(med.u.hGlobal.0);
            let n = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
            for i in 0..n.min(64) {
                let mut buf = [0u16; 1024];
                let len = DragQueryFileW(hdrop, i, Some(&mut buf));
                if len > 0 {
                    out.push(String::from_utf16_lossy(&buf[..len as usize]));
                }
            }
            ReleaseStgMedium(&mut med);
        }
    }
    out
}

impl windows::Win32::System::Ole::IDropTarget_Impl for DockDrop_Impl {
    fn DragEnter(
        &self,
        obj: windows::core::Ref<windows::Win32::System::Com::IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut windows::Win32::System::Ole::DROPEFFECT,
    ) -> windows::core::Result<()> {
        let files = dropped_files(obj.as_ref());
        let e = with_app(|a| {
            a.drop_keys = keys.0;
            a.dock_drop(DropEv::Enter(files, pt.x, pt.y))
        })
        .unwrap_or_default();
        unsafe {
            if let Some(p) = effect.as_mut() {
                *p = e;
            }
        }
        run_deferred();
        Ok(())
    }
    fn DragOver(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut windows::Win32::System::Ole::DROPEFFECT) -> windows::core::Result<()> {
        let e = with_app(|a| {
            a.drop_keys = keys.0;
            a.dock_drop(DropEv::Over(pt.x, pt.y))
        })
        .unwrap_or_default();
        unsafe {
            if let Some(p) = effect.as_mut() {
                *p = e;
            }
        }
        Ok(())
    }
    fn DragLeave(&self) -> windows::core::Result<()> {
        with_app(|a| a.dock_drop(DropEv::Leave));
        Ok(())
    }
    fn Drop(
        &self,
        _obj: windows::core::Ref<windows::Win32::System::Com::IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut windows::Win32::System::Ole::DROPEFFECT,
    ) -> windows::core::Result<()> {
        let e = with_app(|a| {
            a.drop_keys = keys.0;
            a.dock_drop(DropEv::Drop(pt.x, pt.y))
        })
        .unwrap_or_default();
        unsafe {
            if let Some(p) = effect.as_mut() {
                *p = e;
            }
        }
        run_deferred();
        Ok(())
    }
}

/// Commands that don't need App state (they may show a confirmation dialog).
fn global_command(cmd: u32) {
    match cmd {
        // aroot's own windows (ui/dialog.rs); the Windows UI only if they can't open.
        CMD_ABOUT => {
            if !crate::ui::dialog::request(crate::ui::dialog::DLG_ABOUT) {
                shell::shell_open("ms-settings:about", None);
            }
        }
        CMD_FORCE_QUIT => {
            if !crate::ui::dialog::request(crate::ui::dialog::DLG_FORCE_QUIT) {
                shell::shell_open("taskmgr.exe", None);
            }
        }
        CMD_SETTINGS => {
            shell::shell_open("ms-settings:", None);
        }
        CMD_STORE => {
            shell::shell_open("ms-windows-store:", None);
        }
        CMD_TASKMGR => {
            shell::shell_open("taskmgr.exe", None);
        }
        CMD_SLEEP => shell::sleep(),
        // aroot's alert with a 60 s countdown (the task dialog only as a fallback).
        CMD_RESTART => crate::ui::dialog::confirm_exit(EWX_REBOOT),
        CMD_SHUTDOWN => crate::ui::dialog::confirm_exit(EWX_SHUTDOWN | EWX_POWEROFF),
        CMD_LOCK => shell::lock(),
        CMD_LOGOFF => crate::ui::dialog::confirm_exit(EWX_LOGOFF),
        CMD_EDIT_CONFIG_FILE => {
            let p = crate::config::path().to_string_lossy().into_owned();
            shell::shell_open("notepad.exe", Some(&format!("\"{p}\"")));
        }
        CMD_AUTOSTART => shell::set_autostart(!shell::autostart_enabled()),
        _ => {}
    }
}

/// Re-read the display refresh rate (it changes with the power plan, a new primary
/// monitor or a mode switch) and apply the `max_fps` cap.
fn set_frame_period(max_fps: u32) {
    let hz = shell::refresh_rate().max(30);
    let div = if max_fps == 0 { 1 } else { hz.div_ceil(max_fps.max(30)).max(1) };
    DIVISOR.with(|d| d.set(div));
    PERIOD.with(|p| p.set(Duration::from_secs_f64(div as f64 / hz as f64)));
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

// ---------------------------------------------------------------- system callbacks

/// Event time of the last minimize event (debug: how late the genie reacts).
static MIN_EVENT_TICK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

unsafe extern "system" fn win_event(_h: HWINEVENTHOOK, event: u32, _hwnd: HWND, id_object: i32, _child: i32, _thread: u32, _time: u32) {
    let ctrl = ctrl_hwnd();
    if event == EVENT_OBJECT_SHOW || event == EVENT_OBJECT_HIDE {
        if id_object == OBJID_WINDOW.0 && _child == 0 && !_hwnd.is_invalid() {
            // SHOW fires for every child control system-wide: only top-level windows (flyouts)
            // and children of the desktop (a live wallpaper) concern us.
            let parent = GetAncestor(_hwnd, GA_PARENT);
            let top = parent == GetDesktopWindow();
            if event == EVENT_OBJECT_SHOW && (top || crate::ui::lens::desktop_child(_hwnd)) {
                let _ = PostMessageW(Some(ctrl), WM_APP_FLYOUT, WPARAM(0), LPARAM(_hwnd.0 as isize));
            }
            if !top {
                return;
            }
            // Desktop switch: Windows' switcher covers every window of ours while the desktops
            // slide (it is created already visible; its HIDE often never comes).
            if sysinfo::is_desktop_switcher(_hwnd) {
                let on = event == EVENT_OBJECT_SHOW;
                let _ = PostMessageW(Some(ctrl), WM_APP_VDSWITCH, WPARAM(on as usize), LPARAM(_hwnd.0 as isize));
                return;
            }
            // Unibody bar: only big top-level windows that reach the bar (not tooltips, menus).
            let bottom = crate::ui::bar::bar_bottom();
            let mut r = RECT::default();
            if bottom > 0
                && GetWindowRect(_hwnd, &mut r).is_ok()
                && r.top <= bottom + 8
                && r.bottom - r.top > 200
                && r.right - r.left > 200
            {
                // A failed post (full queue) must not leave the flag set forever.
                if !FILL_PENDING.swap(true, Ordering::Relaxed) && PostMessageW(Some(ctrl), WM_APP_BARCHECK, WPARAM(0), LPARAM(0)).is_err() {
                    FILL_PENDING.store(false, Ordering::Relaxed);
                }
            }
        }
        return;
    }
    if event == EVENT_SYSTEM_MOVESIZESTART {
        MOVING.store(true, Ordering::Relaxed);
        return;
    }
    if event == EVENT_SYSTEM_MOVESIZEEND {
        MOVING.store(false, Ordering::Relaxed);
        if id_object == OBJID_WINDOW.0 && !_hwnd.is_invalid() {
            let _ = PostMessageW(Some(ctrl), WM_APP_MOVESIZE, WPARAM(0), LPARAM(_hwnd.0 as isize));
        }
        return;
    }
    if event == EVENT_SYSTEM_MINIMIZESTART || event == EVENT_SYSTEM_MINIMIZEEND {
        let start = (event == EVENT_SYSTEM_MINIMIZESTART) as usize;
        MIN_EVENT_TICK.store(_time, Ordering::Relaxed);
        if start == 1 {
            // Cover the spot the window just left right now, before any message hop.
            crate::ui::genie::reveal_prepared(_hwnd);
        }
        let _ = PostMessageW(Some(ctrl), WM_APP_MINIMIZE, WPARAM(start), LPARAM(_hwnd.0 as isize));
        let _ = PostMessageW(Some(ctrl), WM_APP_RESCAN, WPARAM(0), LPARAM(0));
        return;
    }
    if event == EVENT_SYSTEM_FOREGROUND {
        let _ = PostMessageW(Some(ctrl), WM_APP_FOREGROUND, WPARAM(0), LPARAM(0));
    } else if id_object == OBJID_WINDOW.0 {
        let _ = PostMessageW(Some(ctrl), WM_APP_RESCAN, WPARAM(0), LPARAM(0));
        if event == EVENT_OBJECT_UNCLOAKED {
            // Windows flyouts (Quick Settings etc.) appear by being uncloaked.
            let _ = PostMessageW(Some(ctrl), WM_APP_FLYOUT, WPARAM(0), LPARAM(_hwnd.0 as isize));
        }
    }
}

/// LOCATIONCHANGE of the foreground process (hooked per process, out-of-context).
/// Top-level windows only; coalesced so a window drag queues at most one message.
unsafe extern "system" fn loc_event(_h: HWINEVENTHOOK, _event: u32, hwnd: HWND, id_object: i32, child: i32, _thread: u32, _time: u32) {
    if id_object != OBJID_WINDOW.0 || child != 0 || hwnd.is_invalid() {
        return;
    }
    if GetAncestor(hwnd, GA_PARENT) != GetDesktopWindow() {
        return;
    }
    // Hidden helper windows of the front app move too: they change nothing on screen.
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return;
    }
    if !LOC_PENDING.swap(true, Ordering::Relaxed) && PostMessageW(Some(ctrl_hwnd()), WM_APP_LOCATION, WPARAM(0), LPARAM(0)).is_err() {
        LOC_PENDING.store(false, Ordering::Relaxed);
    }
}

unsafe extern "system" fn net_cb(_ctx: *const core::ffi::c_void, hint: NL_NETWORK_CONNECTIVITY_HINT) {
    let _ = PostMessageW(Some(ctrl_hwnd()), WM_APP_NET, WPARAM(hint.ConnectivityLevel.0 as usize), LPARAM(0));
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
    // Menus, panels and the tray strip hang under the menu bar; their shadow margin reaches over
    // it. Over the bar they let the mouse through to it (same thread), so sliding to (or clicking)
    // the next title works everywhere along the bar, not only beside the open menu.
    if msg == WM_NCHITTEST && matches!(role, ROLE_MENU_FG | ROLE_SUBMENU_FG | ROLE_PANEL_FG | ROLE_STRIP_FG) {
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
            // Re-entrant (e.g. SetWindowPos sends synchronous messages): re-post our own messages.
            if msg >= WM_APP {
                let _ = PostMessageW(Some(hwnd), msg, wp, lp);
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
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        Outcome::NotReady => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ---------------------------------------------------------------- entry + loop

pub fn run() {
    let app = match unsafe { App::new() } {
        Ok(a) => a,
        Err(e) => {
            log(&format!("failed to start: {e:?}"));
            shell::restore_taskbar();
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
        'outer: loop {
            if ANIM.with(|a| a.get()) {
                crate::ui::motion::high_qos(true);
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        break 'outer;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let now = Instant::now();
                if now >= next {
                    let more = with_app(|a| a.frame()).unwrap_or(true);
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
                    if !more {
                        ANIM.with(|a| a.set(false));
                        VSYNC.with(|v| v.set(false));
                        crate::ui::motion::high_qos(false);
                        crate::ui::motion::prof_idle();
                        continue;
                    }
                    // Genie: wait for the next display frame, so every frame lands on its own vsync.
                    if VSYNC.with(|v| v.get()) && with_app(|a| a.genie.pace()).unwrap_or(false) {
                        next = Instant::now();
                        continue;
                    }
                    // Everything else: on the compositor clock too (even steps on any refresh
                    // rate). Messages that come in meanwhile wait at most one refresh.
                    let div = DIVISOR.with(|d| d.get());
                    let mut ticked = true;
                    for _ in 0..div {
                        if !crate::ui::motion::wait_vsync(40) {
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
                // At rest (also when game mode stopped the frames from outside the loop).
                crate::ui::motion::high_qos(false);
                if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    break;
                }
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
    // Close the capture sessions now: from a thread-local destructor during process exit
    // they deadlock (the process then never finishes exiting).
    crate::ui::liquid::shutdown();
}
