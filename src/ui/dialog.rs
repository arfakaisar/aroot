//! aroot's own macOS-style dialogs for the logo (Apple) menu, instead of Windows UI:
//!  - **Shut Down / Restart / Log Out alert**: a compact centred glass alert with a live
//!    countdown (the action runs by itself at 0), Cancel + the verb (default) button.
//!  - **About This PC**: device picture (the user's wallpaper on its screen), model, and
//!    Chip / Graphics / Memory / Startup disk / Serial number / Windows rows, "More Info…".
//!  - **Force Quit Applications**: the dock's running apps (icons, "(not responding)" in red),
//!    one selection, Force Quit with a confirmation sheet, then `TerminateProcess`.
//!
//! Drawn like Spotlight: a per-pixel-alpha layered window rendered with software Direct2D (the
//! alert has a `GlassHost` blur behind it; the two windows are opaque like macOS windows).
//!
//! Safety (vault: Game and Anti-cheat Safety): created when opened, destroyed when closed;
//! timers only while open (fade-in, the alert countdown, the Force Quit "not responding"
//! check every 2 s). Closed at once in game mode. Force Quit never lists a game (config game
//! list, every process while config.ini is unreadable), aroot, Explorer or system processes, and
//! opens a process handle (`PROCESS_TERMINATE`, nothing else) only after the user confirmed,
//! right after a fresh Toolhelp snapshot confirmed that pid still runs the same exe.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Shutdown::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Matrix3x2;

use crate::system::about::Info;
use crate::system::shell;
use crate::system::sysinfo::{self, ProcCache};
use crate::ui::backdrop::{self, Backdrop, GlassHost};
use crate::ui::gfx::*;
use crate::ui::icons::{self, Pixels};
use crate::util::log;

/// Posted to the app's control window (wParam = `DLG_*`): open that dialog. The app answers
/// with `open` (it has the palette, the backdrop, the monitor and the dock's app list).
pub const WM_APP_DIALOG: u32 = WM_APP + 74;
pub const DLG_ABOUT: usize = 1;
pub const DLG_FORCE_QUIT: usize = 2;
pub const DLG_RESTART: usize = 3;
pub const DLG_SHUT_DOWN: usize = 4;
pub const DLG_LOG_OUT: usize = 5;

const CLASS: PCWSTR = w!("arootDialog");
/// About: the worker finished reading (`ABOUT_DATA`).
const WM_DLG_DATA: u32 = WM_APP + 75;
const WM_DLG_ICONS: u32 = WM_APP + 76;
const WM_DLG_CLOSE: u32 = WM_APP + 77;
const TIMER_FADE: usize = 1;
const TIMER_COUNT: usize = 2;
const TIMER_HUNG: usize = 3;

/// Room around the body for the window shadow (DIP).
const SHADOW: f32 = 44.0;
const COUNTDOWN: u64 = 60;
const ALERT_W: f32 = 260.0;
const ALERT_R: f32 = 26.0;
const WIN_R: f32 = 16.0;
const ABOUT_W: f32 = 320.0;
/// About: labels end at this x, values start 8 DIP after it.
const ABOUT_GUTTER: f32 = 118.0;
/// The Force Quit confirmation sheet (wider than an alert: it names the app).
const SHEET_W: f32 = 300.0;
const FQ_W: f32 = 420.0;
const TITLE_H: f32 = 36.0;
const BTN_H: f32 = 28.0;
const ROW_H: f32 = 26.0;
const FQ_ROWS: usize = 8;
/// macOS close button red.
const RED_LIGHT: D2D1_COLOR_F = D2D1_COLOR_F { r: 1.0, g: 0.373, b: 0.341, a: 1.0 };

// ---------------------------------------------------------------- public types

/// Restart / Shut Down / Log Out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Exit {
    Restart,
    ShutDown,
    LogOut,
}

impl Exit {
    pub fn from_flags(f: EXIT_WINDOWS_FLAGS) -> Exit {
        if f.0 & EWX_REBOOT.0 != 0 {
            Exit::Restart
        } else if f.0 & EWX_SHUTDOWN.0 != 0 {
            Exit::ShutDown
        } else {
            Exit::LogOut
        }
    }
    pub fn flags(self) -> EXIT_WINDOWS_FLAGS {
        match self {
            Exit::Restart => EWX_REBOOT,
            Exit::ShutDown => EWX_SHUTDOWN | EWX_POWEROFF,
            Exit::LogOut => EWX_LOGOFF,
        }
    }
    fn code(self) -> usize {
        match self {
            Exit::Restart => DLG_RESTART,
            Exit::ShutDown => DLG_SHUT_DOWN,
            Exit::LogOut => DLG_LOG_OUT,
        }
    }
    fn question(self) -> &'static str {
        match self {
            Exit::Restart => "Are you sure you want to restart your computer now?",
            Exit::ShutDown => "Are you sure you want to shut down your computer now?",
            Exit::LogOut => "Are you sure you want to quit all apps and log out now?",
        }
    }
    fn verb(self) -> &'static str {
        match self {
            Exit::Restart => "Restart",
            Exit::ShutDown => "Shut Down",
            Exit::LogOut => "Log Out",
        }
    }
    fn info(self, secs: u64) -> String {
        let t = if secs == 1 { "1 second".to_string() } else { format!("{secs} seconds") };
        match self {
            Exit::Restart => format!("If you do nothing, the computer will restart automatically in {t}."),
            Exit::ShutDown => format!("If you do nothing, the computer will shut down automatically in {t}."),
            Exit::LogOut => format!("If you do nothing, you will be logged out automatically in {t}."),
        }
    }
    /// Segoe Fluent Icons: PowerButton, UpdateRestore, SignOut-like person.
    fn glyph(self) -> char {
        match self {
            Exit::Restart => '\u{E777}',
            Exit::ShutDown => '\u{E7E8}',
            Exit::LogOut => '\u{E748}',
        }
    }
}

/// A running app from the dock (Force Quit list source).
pub struct RunningApp {
    pub name: String,
    pub icon: String,
    pub windows: Vec<HWND>,
}

/// Processes Force Quit must never touch: the config's games (all, while it is unreadable).
#[derive(Clone, Default)]
pub struct Guard {
    pub games: Vec<String>,
    pub all: bool,
}

impl Guard {
    fn protect(&self, lname: &str) -> bool {
        self.all || self.games.iter().any(|g| g == lname)
    }
}

// ---------------------------------------------------------------- state

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    Close,
    Btn(u8),
    Row(usize),
    /// Inside the list or a sheet: not a drag area.
    Inert,
}

struct FqRow {
    name: String,
    icon: String,
    windows: Vec<HWND>,
    /// (pid, lowercase exe name) to terminate.
    pids: Vec<(u32, String)>,
    hung: bool,
}

enum Body {
    Alert {
        exit: Exit,
        deadline: Instant,
        /// Render check: a fixed number of seconds.
        frozen: Option<u64>,
    },
    About {
        info: Option<Info>,
        wall: Option<Pixels>,
    },
    Force {
        rows: Vec<FqRow>,
        sel: Option<usize>,
        scroll: usize,
        confirm: bool,
        guard: Guard,
        procs: ProcCache,
        loader: Option<icons::IconLoader>,
        pending: Vec<String>,
    },
}

struct Fonts {
    title: IDWriteTextFormat,
    info: IDWriteTextFormat,
    body: IDWriteTextFormat,
    btn: IDWriteTextFormat,
    row: IDWriteTextFormat,
    model: IDWriteTextFormat,
    sub: IDWriteTextFormat,
    label: IDWriteTextFormat,
    value: IDWriteTextFormat,
    glyph: IDWriteTextFormat,
}

impl Fonts {
    fn new(g: &Gfx, s: f32) -> Result<Fonts> {
        let f = |size: f32, weight: DWRITE_FONT_WEIGHT, align: DWRITE_TEXT_ALIGNMENT| -> Result<IDWriteTextFormat> {
            let t = g.text_format_scaled(size * s, s, weight)?;
            unsafe {
                t.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
                t.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
                t.SetTextAlignment(align)?;
            }
            Ok(t)
        };
        let c = DWRITE_TEXT_ALIGNMENT_CENTER;
        let l = DWRITE_TEXT_ALIGNMENT_LEADING;
        Ok(Fonts {
            title: f(13.0, DWRITE_FONT_WEIGHT_BOLD, c)?,
            info: f(11.0, DWRITE_FONT_WEIGHT_NORMAL, c)?,
            body: f(13.0, DWRITE_FONT_WEIGHT_NORMAL, l)?,
            btn: f(13.0, DWRITE_FONT_WEIGHT_NORMAL, c)?,
            row: f(13.0, DWRITE_FONT_WEIGHT_NORMAL, l)?,
            model: f(26.0, DWRITE_FONT_WEIGHT_BOLD, c)?,
            sub: f(12.0, DWRITE_FONT_WEIGHT_NORMAL, c)?,
            label: f(12.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
            value: f(12.0, DWRITE_FONT_WEIGHT_NORMAL, l)?,
            glyph: g.icon_format((32.0 * s).round())?,
        })
    }
}

struct Dlg {
    gfx: Gfx,
    surf: Surface,
    f: Fonts,
    pal: Palette,
    s: f32,
    /// Body size (pixels) and the shadow margin around it.
    w: f32,
    h: f32,
    m: f32,
    body: Body,
    fg: HWND,
    host: Option<(GlassHost, HWND)>,
    /// Body top-left on screen.
    gx: i32,
    gy: i32,
    mon: RECT,
    shown: bool,
    fade: Option<Instant>,
    active: bool,
    /// Keyboard focus ring visible (after Tab), and which button has it.
    kbd: bool,
    focus: u8,
    hover: Option<Hit>,
    press: Option<Hit>,
    tracking: bool,
    hits: Vec<(Hit, D2D_RECT_F)>,
    bitmaps: HashMap<(String, i32), Option<ID2D1Bitmap>>,
    wall_bmp: Option<ID2D1Bitmap>,
}

thread_local! {
    static WINS: RefCell<Vec<Dlg>> = const { RefCell::new(Vec::new()) };
    /// One Direct2D / DirectWrite factory set for the dialogs and Spotlight (on this thread).
    static GFX: RefCell<Option<Gfx>> = const { RefCell::new(None) };
}

/// The factories the dialogs and Spotlight share (made once per thread): a `Gfx` handle on them.
pub(crate) fn shared_gfx() -> Result<Gfx> {
    GFX.with(|c| {
        let mut c = c.borrow_mut();
        if c.is_none() {
            *c = Some(Gfx::new()?);
        }
        let g = c.as_ref().ok_or(Error::from(E_FAIL))?;
        Ok(g.handle())
    })
}

/// About data from the worker, by the window it is for: (window, info, wallpaper).
#[allow(clippy::type_complexity)]
static ABOUT_DATA: Mutex<Vec<(isize, Info, Option<Pixels>)>> = Mutex::new(Vec::new());

fn with_dlg<R>(hwnd: HWND, f: impl FnOnce(&mut Dlg) -> R) -> Option<R> {
    WINS.with(|c| match c.try_borrow_mut() {
        Ok(mut v) => v.iter_mut().find(|d| d.fg == hwnd).map(f),
        Err(_) => None,
    })
}

fn find(pred: impl Fn(&Dlg) -> bool) -> Option<HWND> {
    WINS.with(|c| c.try_borrow().ok().and_then(|v| v.iter().find(|d| pred(d)).map(|d| d.fg)))
}

/// One of the dialogs' windows (the app treats them as its own, not as a front app).
pub fn owns(h: HWND) -> bool {
    !h.is_invalid() && WINS.with(|c| c.try_borrow().map(|v| v.iter().any(|d| d.fg == h || d.host.as_ref().is_some_and(|x| x.1 == h))).unwrap_or(false))
}

pub fn force_quit_open() -> bool {
    find(|d| matches!(d.body, Body::Force { .. })).is_some()
}

// ---------------------------------------------------------------- requests

/// Ask the app (on its own thread, from its message loop) to open a dialog. false = no aroot
/// control window in this process (the caller falls back to the Windows UI).
pub fn request(kind: usize) -> bool {
    unsafe {
        let Ok(h) = FindWindowW(crate::app::MAIN_CLASS, crate::app::CTRL_TITLE) else { return false };
        if h.is_invalid() || sysinfo::window_pid(h) != GetCurrentProcessId() {
            return false;
        }
        PostMessageW(Some(h), WM_APP_DIALOG, WPARAM(kind), LPARAM(0)).is_ok()
    }
}

/// Restart / Shut Down / Log Out (logo menu, Spotlight): aroot's alert; the Windows task dialog
/// only when the alert can't be shown.
pub fn confirm_exit(flags: EXIT_WINDOWS_FLAGS) {
    if !request(Exit::from_flags(flags).code()) {
        shell::confirm_exit(flags);
    }
}

// ---------------------------------------------------------------- open / close

/// Open (or bring forward) dialog `kind` on monitor `mon` at scale `s`. Falls back to the
/// Windows UI when the window can't be created.
#[allow(clippy::too_many_arguments)]
pub fn open(kind: usize, pal: &Palette, bd: Option<&Backdrop>, mon: RECT, s: f32, apps: Vec<RunningApp>, guard: Guard) {
    let exit = match kind {
        DLG_RESTART => Some(Exit::Restart),
        DLG_SHUT_DOWN => Some(Exit::ShutDown),
        DLG_LOG_OUT => Some(Exit::LogOut),
        _ => None,
    };
    // One of each at a time: a second request brings the open one forward.
    let open = match kind {
        DLG_ABOUT => find(|d| matches!(d.body, Body::About { .. })),
        DLG_FORCE_QUIT => find(|d| matches!(d.body, Body::Force { .. })),
        _ => find(|d| matches!(d.body, Body::Alert { .. })),
    };
    if let Some(h) = open {
        if kind == DLG_FORCE_QUIT {
            update_force_quit(apps);
        }
        if with_dlg(h, |d| d.shown) == Some(true) {
            activate(h);
        }
        return;
    }
    let body = match (kind, exit) {
        (_, Some(e)) => Body::Alert { exit: e, deadline: Instant::now() + Duration::from_secs(COUNTDOWN), frozen: None },
        (DLG_ABOUT, _) => Body::About { info: None, wall: None },
        (DLG_FORCE_QUIT, _) => {
            let mut procs = ProcCache::default();
            let rows = build_rows(apps, &guard, &mut procs);
            Body::Force { sel: if rows.is_empty() { None } else { Some(0) }, rows, scroll: 0, confirm: false, guard, procs, loader: None, pending: Vec::new() }
        }
        _ => return,
    };
    let alert = exit.is_some();
    let title = match kind {
        DLG_ABOUT => "About This PC",
        DLG_FORCE_QUIT => "Force Quit Applications",
        _ => exit.map(|e| e.verb()).unwrap_or("Aroot"),
    };
    match unsafe { create(pal, bd, s, mon, body, alert, title) } {
        Ok(d) => {
            let fg = d.fg;
            let about = matches!(d.body, Body::About { .. });
            let stored = WINS.with(|c| match c.try_borrow_mut() {
                Ok(mut v) => {
                    v.push(d);
                    None
                }
                Err(_) => Some(d),
            });
            if let Some(d) = stored {
                // Re-entered from a dialog's own handler (not expected): drop it, no panic.
                log("dialog: state busy, not opened");
                d.destroy();
                return;
            }
            if about {
                // Shown when the worker has read the data (tens of ms).
                spawn_about(fg);
            } else {
                with_dlg(fg, |d| d.start(true));
                show(fg);
            }
        }
        Err(e) => {
            log(&format!("dialog {kind}: cannot create the window: {e}"));
            match (kind, exit) {
                (_, Some(e)) => shell::confirm_exit(e.flags()),
                (DLG_ABOUT, _) => {
                    shell::shell_open("ms-settings:about", None);
                }
                _ => {
                    shell::shell_open("taskmgr.exe", None);
                }
            }
        }
    }
}

fn spawn_about(fg: HWND) {
    let target = fg.0 as isize;
    let ok = std::thread::Builder::new().name("aroot-about".into()).spawn(move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        let info = crate::system::about::read();
        let wall = shell::wallpaper_path().and_then(|p| icons::load_image(&p, 640, 400));
        if let Ok(mut g) = ABOUT_DATA.lock() {
            g.push((target, info, wall));
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(target as *mut _)), WM_DLG_DATA, WPARAM(0), LPARAM(0));
        }
    });
    if ok.is_err() {
        close(fg);
        shell::shell_open("ms-settings:about", None);
    }
}

/// Show and focus (outside any borrow: this sends WM_ACTIVATE back to us).
fn show(fg: HWND) {
    let bg = WINS.with(|c| c.try_borrow().ok().and_then(|v| v.iter().find(|d| d.fg == fg).and_then(|d| d.host.as_ref().map(|x| x.1))));
    unsafe {
        if let Some(bg) = bg {
            let _ = ShowWindow(bg, SW_SHOWNOACTIVATE);
        }
        let _ = ShowWindow(fg, SW_SHOW);
    }
    activate(fg);
}

fn activate(fg: HWND) {
    unsafe {
        if !(SetForegroundWindow(fg).as_bool() && GetForegroundWindow() == fg) {
            shell::activate_window(fg);
        }
    }
}

/// Close one dialog (its windows are destroyed: nothing stays behind).
fn close(fg: HWND) {
    let taken = WINS.with(|c| match c.try_borrow_mut() {
        Ok(mut v) => Some(v.iter().position(|d| d.fg == fg).map(|i| v.remove(i))),
        Err(_) => None,
    });
    match taken {
        Some(Some(d)) => d.destroy(),
        Some(None) => {}
        None => unsafe {
            let _ = PostMessageW(Some(fg), WM_DLG_CLOSE, WPARAM(0), LPARAM(0));
        },
    }
}

/// Game mode / quit: close every dialog at once (an alert is cancelled).
pub fn close_all() {
    let all: Vec<Dlg> = WINS.with(|c| c.try_borrow_mut().map(|mut v| v.drain(..).collect()).unwrap_or_default());
    for d in all {
        d.destroy();
    }
}

/// Theme / accent / transparency changed.
pub fn set_palette(pal: &Palette) {
    WINS.with(|c| {
        if let Ok(mut v) = c.try_borrow_mut() {
            for d in v.iter_mut() {
                d.pal = *pal;
                if let Some((h, _)) = &mut d.host {
                    h.set_dark(pal.dark);
                }
                if d.shown {
                    d.redraw();
                }
            }
        }
    });
}

/// DWM restart / display change: rebuild the alert's blur.
pub fn recover(bd: Option<&Backdrop>) {
    WINS.with(|c| {
        if let Ok(mut v) = c.try_borrow_mut() {
            for d in v.iter_mut() {
                if let Some((h, _)) = &mut d.host {
                    h.recover(bd);
                }
                if d.shown {
                    d.redraw();
                }
            }
        }
    });
}

/// The dock's app list changed while Force Quit is open.
pub fn update_force_quit(mut apps: Vec<RunningApp>) {
    WINS.with(|c| {
        if let Ok(mut v) = c.try_borrow_mut() {
            for d in v.iter_mut() {
                if let Body::Force { rows, sel, guard, procs, confirm, .. } = &mut d.body {
                    let keep = sel.and_then(|i| rows.get(i)).map(|r| r.name.clone());
                    *rows = build_rows(std::mem::take(&mut apps), guard, procs);
                    let found = keep.and_then(|n| rows.iter().position(|r| r.name == n));
                    // The app the open sheet names is gone: the sheet goes too (never let it
                    // fall to another row, whose app Return would then end).
                    if found.is_none() {
                        *confirm = false;
                    }
                    *sel = found.or(if rows.is_empty() { None } else { Some(0) });
                    d.request_icons();
                    if d.shown {
                        d.redraw();
                    }
                    return;
                }
            }
        }
    });
}

unsafe fn create(pal: &Palette, bd: Option<&Backdrop>, s: f32, mon: RECT, body: Body, alert: bool, title: &str) -> Result<Dlg> {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_DBLCLKS,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst.into(),
        hCursor: arrow_cursor(),
        lpszClassName: CLASS,
        ..Default::default()
    };
    RegisterClassExW(&wc);
    let title = HSTRING::from(title);
    let (fg, host) = if alert {
        // Alerts float above everything (topmost tool windows), on a blurred glass host.
        let glass_ex = if bd.is_some() { backdrop::EX_STYLE } else { WINDOW_EX_STYLE(0) };
        let base = WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        let bg = CreateWindowExW(glass_ex | base | WS_EX_NOACTIVATE, CLASS, w!("aroot alert glass"), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None)?;
        let fg = match CreateWindowExW(WS_EX_LAYERED | base, CLASS, &title, WS_POPUP, 0, 0, 1, 1, Some(bg), None, Some(hinst.into()), None) {
            Ok(h) => h,
            Err(e) => {
                let _ = DestroyWindow(bg);
                return Err(e);
            }
        };
        shell::exclude_from_peek(bg);
        let mut host = GlassHost::new(bd, bg, pal.dark);
        host.set_look(backdrop::Look::Large);
        (fg, Some((host, bg)))
    } else {
        // Ordinary windows (Alt+Tab lists them), opaque, movable by their background.
        let fg = CreateWindowExW(WS_EX_LAYERED, CLASS, &title, WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None)?;
        (fg, None)
    };
    shell::exclude_from_peek(fg);
    let mut d = match Dlg::new(*pal, s, body) {
        Ok(d) => d,
        Err(e) => {
            let _ = DestroyWindow(fg);
            if let Some((_, bg)) = host {
                let _ = DestroyWindow(bg);
            }
            return Err(e);
        }
    };
    d.fg = fg;
    d.host = host;
    d.mon = mon;
    if let Body::Force { loader, .. } = &mut d.body {
        *loader = Some(icons::IconLoader::new(fg, WM_DLG_ICONS));
    }
    d.request_icons();
    Ok(d)
}

// ---------------------------------------------------------------- Force Quit data

/// Processes that are part of Windows itself (never listed).
const SYSTEM_EXES: [&str; 22] = [
    "explorer.exe",
    "applicationframehost.exe",
    "dwm.exe",
    "csrss.exe",
    "winlogon.exe",
    "wininit.exe",
    "lsass.exe",
    "services.exe",
    "smss.exe",
    "svchost.exe",
    "sihost.exe",
    "ctfmon.exe",
    "fontdrvhost.exe",
    "shellexperiencehost.exe",
    "startmenuexperiencehost.exe",
    "searchhost.exe",
    "searchapp.exe",
    "textinputhost.exe",
    "lockapp.exe",
    "runtimebroker.exe",
    "logonui.exe",
    "aroot.exe",
];

/// A Store app's frame (ApplicationFrameHost) hosts the app's CoreWindow: its pid is the app.
fn core_window_pid(frame: HWND, frame_pid: u32) -> Option<u32> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let st = &mut *(lp.0 as *mut (u32, u32));
        if sysinfo::class_name(h) == "Windows.UI.Core.CoreWindow" {
            let pid = sysinfo::window_pid(h);
            if pid != st.0 {
                st.1 = pid;
                return FALSE;
            }
        }
        TRUE
    }
    let mut st = (frame_pid, 0u32);
    unsafe {
        let _ = EnumChildWindows(Some(frame), Some(cb), LPARAM(&mut st as *mut _ as isize));
    }
    (st.1 != 0).then_some(st.1)
}

/// The rows Force Quit may show: process names from a Toolhelp snapshot (no handle opened).
fn build_rows(apps: Vec<RunningApp>, guard: &Guard, procs: &mut ProcCache) -> Vec<FqRow> {
    let me = unsafe { GetCurrentProcessId() };
    procs.begin_pass();
    let mut rows = Vec::new();
    for a in apps {
        let mut pids: Vec<(u32, String)> = Vec::new();
        let mut wins = Vec::new();
        for h in a.windows {
            if unsafe { !IsWindow(Some(h)).as_bool() } {
                continue;
            }
            let mut pid = sysinfo::window_pid(h);
            let Some(mut name) = procs.name(pid) else { continue };
            if name.eq_ignore_ascii_case("applicationframehost.exe") {
                let Some(p) = core_window_pid(h, pid) else { continue };
                pid = p;
                let Some(n) = procs.name(pid) else { continue };
                name = n;
            }
            let lname = name.to_lowercase();
            // Windows on our desktop are in our session: no per-process query (no handle) needed.
            if pid <= 4 || pid == me || SYSTEM_EXES.contains(&lname.as_str()) || guard.protect(&lname) {
                continue;
            }
            wins.push(h);
            if !pids.iter().any(|(p, _)| *p == pid) {
                pids.push((pid, lname));
            }
        }
        if pids.is_empty() {
            continue;
        }
        let hung = wins.iter().any(|&h| unsafe { IsHungAppWindow(h).as_bool() });
        rows.push(FqRow { name: a.name, icon: a.icon, windows: wins, pids, hung });
    }
    rows
}

/// Force quit one app: every process of it, after checking with a fresh snapshot that each pid
/// still runs the exe we listed (PID reuse) and is not a game. Returns how many ended.
fn terminate(row: &FqRow, guard: &Guard) -> usize {
    let mut procs = ProcCache::default();
    procs.begin_pass();
    let mut n = 0;
    for (pid, lname) in &row.pids {
        let now = procs.name(*pid).map(|s| s.to_lowercase());
        if now.as_deref() != Some(lname.as_str()) || guard.protect(lname) || SYSTEM_EXES.contains(&lname.as_str()) {
            log(&format!("force quit: skipped pid {pid} ({lname}): no longer the same process"));
            continue;
        }
        unsafe {
            match OpenProcess(PROCESS_TERMINATE, false, *pid) {
                Ok(h) => {
                    match TerminateProcess(h, 1) {
                        Ok(()) => n += 1,
                        Err(e) => log(&format!("force quit {lname} ({pid}): {e}")),
                    }
                    let _ = CloseHandle(h);
                }
                Err(e) => log(&format!("force quit {lname} ({pid}): cannot open: {e}")),
            }
        }
    }
    log(&format!("force quit '{}': {n} of {} processes ended", row.name, row.pids.len()));
    n
}

// ---------------------------------------------------------------- drawing

/// Wrapped text laid out for a width: (layout, height).
struct Text {
    layout: IDWriteTextLayout,
    h: f32,
}

/// The alert card (alert window and the Force Quit sheet): positions relative to its top-left.
struct Card {
    w: f32,
    h: f32,
    icon: D2D_RECT_F,
    title: Option<(Text, f32)>,
    info: Option<(Text, f32)>,
    b0: D2D_RECT_F,
    b1: D2D_RECT_F,
}

#[derive(Clone, Copy)]
enum Look {
    Default,
    Normal,
    Disabled,
}

impl Dlg {
    fn new(pal: Palette, s: f32, body: Body) -> Result<Dlg> {
        let gfx = shared_gfx()?;
        let surf = Surface::new(&gfx, 1, 1)?;
        let f = Fonts::new(&gfx, s)?;
        Ok(Dlg {
            gfx,
            surf,
            f,
            pal,
            s,
            w: 0.0,
            h: 0.0,
            m: (SHADOW * s).ceil(),
            body,
            fg: HWND::default(),
            host: None,
            gx: 0,
            gy: 0,
            mon: RECT::default(),
            shown: false,
            fade: None,
            active: true,
            kbd: false,
            focus: 0,
            hover: None,
            press: None,
            tracking: false,
            hits: Vec::new(),
            bitmaps: HashMap::new(),
            wall_bmp: None,
        })
    }

    fn set_scale(&mut self, s: f32) {
        if (s - self.s).abs() < 0.001 {
            return;
        }
        if let Ok(f) = Fonts::new(&self.gfx, s) {
            self.f = f;
            self.s = s;
            self.m = (SHADOW * s).ceil();
            self.bitmaps.clear();
            self.request_icons();
        }
    }

    fn alert_like(&self) -> bool {
        matches!(self.body, Body::Alert { .. })
    }

    fn text(&self, fmt: &IDWriteTextFormat, t: &str, w: f32) -> Option<Text> {
        let v: Vec<u16> = t.encode_utf16().collect();
        unsafe {
            let layout = self.gfx.dw.CreateTextLayout(&v, fmt, w.max(1.0), 100000.0).ok()?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m).ok()?;
            Some(Text { layout, h: m.height })
        }
    }

    fn icon_px(&self, dip: f32) -> i32 {
        (dip * self.s).round() as i32
    }

    /// Alert card layout for `title` / `info` at width `w` (pixels).
    fn card(&self, title: &str, info: &str, info_tall: &str, w: f32) -> Card {
        let s = self.s;
        let pad = 18.0 * s;
        let mut y = 22.0 * s;
        let icon = rf(w / 2.0 - 32.0 * s, y, w / 2.0 + 32.0 * s, y + 64.0 * s);
        y += 64.0 * s + 12.0 * s;
        let tw = w - 2.0 * pad;
        let title = self.text(&self.f.title, title, tw).map(|t| {
            let ty = y;
            y += t.h;
            (t, ty)
        });
        y += 5.0 * s;
        // The countdown changes the text every second: reserve the taller of both wordings.
        let tall = self.text(&self.f.info, info_tall, tw).map(|t| t.h).unwrap_or(0.0);
        let info = self.text(&self.f.info, info, tw).map(|t| {
            let iy = y;
            y += t.h.max(tall);
            (t, iy)
        });
        y += 20.0 * s;
        let inset = 14.0 * s;
        let gap = 8.0 * s;
        let bw = (w - 2.0 * inset - gap) / 2.0;
        let b0 = rf(inset, y, inset + bw, y + BTN_H * s);
        let b1 = rf(inset + bw + gap, y, w - inset, y + BTN_H * s);
        y += BTN_H * s + inset;
        Card { w, h: y.ceil(), icon, title, info, b0, b1 }
    }

    /// Lay out, size the surface and draw. `backdrop` paints a stand-in wallpaper (PNG checks).
    fn paint(&mut self, backdrop: bool) {
        let s = self.s;
        // Layout pass: the body size follows the content.
        let (w, h) = match &self.body {
            Body::Alert { exit, .. } => {
                let w = (ALERT_W * s).round();
                let c = self.card(exit.question(), &exit.info(self.secs()), &exit.info(COUNTDOWN), w);
                (w, c.h)
            }
            Body::About { info, .. } => (ABOUT_W * s, self.about_height(info.as_ref())),
            Body::Force { .. } => (FQ_W * s, self.force_height()),
        };
        self.w = w.round();
        self.h = h.round();
        let m = self.m;
        let _ = self.surf.resize((self.w + 2.0 * m) as i32, (self.h + 2.0 * m) as i32);
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        let mut hits = Vec::new();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            if backdrop {
                let (a, b) = if self.pal.dark { (col(0.10, 0.16, 0.30, 1.0), col(0.30, 0.12, 0.26, 1.0)) } else { (col(0.62, 0.78, 0.95, 1.0), col(0.96, 0.80, 0.70, 1.0)) };
                if let Some(br) = linear(&rt, pt(0.0, 0.0), pt(self.surf.w as f32, self.surf.h as f32), &[(0.0, a), (1.0, b)]) {
                    rt.FillRectangle(&rf(0.0, 0.0, self.surf.w as f32, self.surf.h as f32), &br);
                }
                // PNG checks: the DWM face is simulated over the backdrop's middle colour.
                set_sim_backdrop(Some(col((a.r + b.r) / 2.0, (a.g + b.g) / 2.0, (a.b + b.b) / 2.0, 1.0)));
            }
            rt.SetTransform(&Matrix3x2::translation(m, m));
            if let Ok(brush) = rt.CreateSolidColorBrush(&self.pal.text, None) {
                match &self.body {
                    Body::Alert { .. } => self.draw_alert(&rt, &brush, &mut hits),
                    Body::About { .. } => self.draw_about(&rt, &brush, &mut hits),
                    Body::Force { .. } => self.draw_force(&rt, &brush, &mut hits),
                }
            }
            rt.SetTransform(&Matrix3x2::identity());
            let _ = rt.EndDraw(None, None);
        }
        self.hits = hits;
    }

    fn secs(&self) -> u64 {
        match &self.body {
            Body::Alert { deadline, frozen, .. } => frozen.unwrap_or_else(|| {
                let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
                left.div_ceil(1000)
            }),
            _ => 0,
        }
    }

    /// Window background (macOS windowBackgroundColor), or the contrast theme's.
    fn window_bg(&self) -> D2D1_COLOR_F {
        if self.pal.hc {
            return self.pal.opaque.unwrap_or(self.pal.glass);
        }
        if self.pal.dark {
            col(0.157, 0.157, 0.165, 1.0)
        } else {
            col(0.937, 0.937, 0.945, 1.0)
        }
    }

    unsafe fn shadow(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: D2D_RECT_F, radius: f32) {
        if self.pal.hc {
            return;
        }
        let s = self.s;
        let strength = if self.pal.dark { 1.5 } else { 1.0 };
        let Some(out) = self.gfx.outside(r, radius, self.m) else { return };
        with_clip(rt, &out, || {
            let n = 12;
            for i in 0..n {
                let k = i as f32 / n as f32;
                let d = (2.0 + i as f32 * 2.7) * s;
                brush.SetColor(&col(0.0, 0.0, 0.0, strength * 0.042 * (1.0 - k) * (1.0 - k)));
                rt.FillRoundedRectangle(&rr(r.left - d, r.top - d * 0.45 + 9.0 * s, r.right + d, r.bottom + d + 9.0 * s, radius + d), brush);
            }
            // Contact shadow: a crisp edge right at the body.
            brush.SetColor(&col(0.0, 0.0, 0.0, strength * 0.16));
            rt.FillRoundedRectangle(&rr(r.left - 0.5 * s, r.top - 0.3 * s, r.right + 0.5 * s, r.bottom + 0.8 * s, radius + 0.5 * s), brush);
        });
    }

    /// Opaque window body with its edge (About, Force Quit).
    unsafe fn window_body(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush) {
        let r = rf(0.0, 0.0, self.w, self.h);
        let radius = WIN_R * self.s;
        self.shadow(rt, brush, r, radius);
        brush.SetColor(&self.window_bg());
        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, radius), brush);
        // 1 px edge: light outer line, and a faint inner highlight in dark mode (macOS).
        let i = 0.5;
        if self.pal.hc {
            brush.SetColor(&self.pal.text);
        } else {
            brush.SetColor(&if self.pal.dark { col(1.0, 1.0, 1.0, 0.13) } else { col(0.0, 0.0, 0.0, 0.10) });
        }
        rt.DrawRoundedRectangle(&rr(r.left + i, r.top + i, r.right - i, r.bottom - i, radius - i), brush, 1.0, None);
    }

    /// The three window buttons at the top left: close works, minimize and zoom are dimmed
    /// (macOS About / Force Quit). Gray while the window is inactive.
    unsafe fn traffic_lights(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, hits: &mut Vec<(Hit, D2D_RECT_F)>) {
        let s = self.s;
        let r = 6.0 * s;
        let cy = TITLE_H * s / 2.0;
        let gray = if self.pal.dark { col(1.0, 1.0, 1.0, 0.16) } else { col(0.0, 0.0, 0.0, 0.12) };
        for k in 0..3 {
            let cx = (20.0 + 20.0 * k as f32) * s;
            let e = D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r, radiusY: r };
            let close = k == 0;
            let lit = close && (self.active || self.hover == Some(Hit::Close));
            brush.SetColor(&if lit { RED_LIGHT } else { gray });
            rt.FillEllipse(&e, brush);
            if lit {
                brush.SetColor(&col(0.0, 0.0, 0.0, 0.12));
                rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r - 0.25, radiusY: r - 0.25 }, brush, 0.5 * s, None);
            }
            if close {
                if self.hover == Some(Hit::Close) || self.press == Some(Hit::Close) {
                    let x = 2.6 * s;
                    brush.SetColor(&col(0.30, 0.0, 0.0, if self.press == Some(Hit::Close) { 0.85 } else { 0.62 }));
                    rt.DrawLine(pt(cx - x, cy - x), pt(cx + x, cy + x), brush, 1.2 * s, &self.gfx.round);
                    rt.DrawLine(pt(cx - x, cy + x), pt(cx + x, cy - x), brush, 1.2 * s, &self.gfx.round);
                }
                hits.push((Hit::Close, rf(cx - 10.0 * s, cy - 10.0 * s, cx + 10.0 * s, cy + 10.0 * s)));
            }
        }
    }

    /// Capsule push button (macOS Tahoe). `Default` = accent fill while the window is active.
    #[allow(clippy::too_many_arguments)]
    unsafe fn button(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, hit: Hit, r: D2D_RECT_F, label: &str, look: Look, hits: &mut Vec<(Hit, D2D_RECT_F)>) {
        let s = self.s;
        let h = r.bottom - r.top;
        let pressed = self.press == Some(hit) && self.hover == Some(hit);
        let pal = &self.pal;
        let (fill, text) = match look {
            Look::Default if self.active || self.alert_like() => (pal.accent, pal.on_accent),
            Look::Disabled => (if pal.dark { col(1.0, 1.0, 1.0, 0.08) } else { col(0.0, 0.0, 0.0, 0.05) }, pal.text3),
            _ => {
                if pal.hc {
                    (pal.control, pal.text)
                } else if pal.dark {
                    (col(1.0, 1.0, 1.0, 0.16), pal.text)
                } else {
                    (col(1.0, 1.0, 1.0, 1.0), pal.text)
                }
            }
        };
        let cap = rr(r.left, r.top, r.right, r.bottom, h / 2.0);
        let normal_light = !pal.dark && !pal.hc && !matches!(look, Look::Default if self.active || self.alert_like());
        if normal_light && !matches!(look, Look::Disabled) {
            // A white button sits on a faint shadow + hairline (light mode).
            brush.SetColor(&col(0.0, 0.0, 0.0, 0.10));
            rt.FillRoundedRectangle(&rr(r.left - 0.5 * s, r.top - 0.2 * s, r.right + 0.5 * s, r.bottom + 0.9 * s, h / 2.0 + 0.5 * s), brush);
        }
        brush.SetColor(&fill);
        rt.FillRoundedRectangle(&cap, brush);
        if pressed {
            brush.SetColor(&col(0.0, 0.0, 0.0, if pal.dark { 0.20 } else { 0.12 }));
            rt.FillRoundedRectangle(&cap, brush);
        }
        if pal.hc {
            brush.SetColor(&pal.text);
            rt.DrawRoundedRectangle(&rr(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5, h / 2.0 - 0.5), brush, 1.0, None);
        }
        // Keyboard focus ring (after Tab).
        if self.kbd && matches!(hit, Hit::Btn(b) if b == self.focus) {
            brush.SetColor(&with_a(pal.accent, 0.55));
            let o = 2.5 * s;
            rt.DrawRoundedRectangle(&rr(r.left - o, r.top - o, r.right + o, r.bottom + o, h / 2.0 + o), brush, 3.0 * s, None);
        }
        if let Some(t) = self.text(&self.f.btn, label, r.right - r.left) {
            brush.SetColor(&text);
            rt.DrawTextLayout(pt(r.left, (r.top + (h - t.h) / 2.0).round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        if !matches!(look, Look::Disabled) {
            hits.push((hit, r));
        }
    }

    /// The alert's symbol: a graphite squircle (system app icon look) with a white glyph.
    unsafe fn system_icon(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: D2D_RECT_F, glyph: char) {
        let s = self.s;
        let (l, t, rr_, b) = (r.left, r.top, r.right, r.bottom);
        let inset = 4.0 * s;
        let (l, t, rr_, b) = (l + inset, t + inset, rr_ - inset, b - inset);
        let radius = (rr_ - l) * 0.225;
        let Some(geom) = self.gfx.squircle(l, t, rr_, b, radius) else { return };
        // Drop shadow under the icon.
        brush.SetColor(&col(0.0, 0.0, 0.0, 0.18));
        rt.SetTransform(&(Matrix3x2::translation(0.0, 1.2 * s) * current(rt)));
        rt.FillGeometry(&geom, brush, None);
        rt.SetTransform(&(Matrix3x2::translation(0.0, -1.2 * s) * current(rt)));
        if let Some(g) = linear(rt, pt(0.0, t), pt(0.0, b), &[(0.0, col(0.47, 0.48, 0.52, 1.0)), (1.0, col(0.22, 0.23, 0.26, 1.0))]) {
            rt.FillGeometry(&geom, &g, None);
        }
        // Rim light.
        if let Some(g) = linear(rt, pt(0.0, t), pt(0.0, b), &[(0.0, col(1.0, 1.0, 1.0, 0.35)), (0.5, col(1.0, 1.0, 1.0, 0.06)), (1.0, col(1.0, 1.0, 1.0, 0.12))]) {
            rt.DrawGeometry(&geom, &g, (0.8 * s).max(1.0), None);
        }
        brush.SetColor(&col(1.0, 1.0, 1.0, 0.96));
        let v: Vec<u16> = glyph.to_string().encode_utf16().collect();
        rt.DrawText(&v, &self.f.glyph, &rf(l, t, rr_, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
    }

    unsafe fn draw_card(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, c: &Card, ox: f32, oy: f32, verb: &str, icon: CardIcon, hits: &mut Vec<(Hit, D2D_RECT_F)>, ids: (u8, u8)) {
        let off = |r: D2D_RECT_F| rf(r.left + ox, r.top + oy, r.right + ox, r.bottom + oy);
        match icon {
            CardIcon::Glyph(g) => self.system_icon(rt, brush, off(c.icon), g),
            CardIcon::App(src) => self.app_icon(rt, brush, &src, off(c.icon), 64.0),
        }
        let pad = 18.0 * self.s;
        if let Some((t, y)) = &c.title {
            brush.SetColor(&self.pal.text);
            rt.DrawTextLayout(pt(ox + pad, (oy + y).round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        if let Some((t, y)) = &c.info {
            brush.SetColor(&self.pal.text);
            rt.DrawTextLayout(pt(ox + pad, (oy + y).round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        self.button(rt, brush, Hit::Btn(ids.0), off(c.b0), "Cancel", Look::Normal, hits);
        self.button(rt, brush, Hit::Btn(ids.1), off(c.b1), verb, Look::Default, hits);
    }

    unsafe fn draw_alert(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, hits: &mut Vec<(Hit, D2D_RECT_F)>) {
        let Body::Alert { exit, .. } = &self.body else { return };
        let s = self.s;
        let c = self.card(exit.question(), &exit.info(self.secs()), &exit.info(COUNTDOWN), self.w);
        let r = rf(0.0, 0.0, self.w, self.h);
        let radius = ALERT_R * s;
        self.shadow(rt, brush, r, radius);
        // Alert material: regular glass, a little thicker than a menu (bigger surface).
        let tint = if self.pal.dark { col(0.17, 0.17, 0.18, 0.80) } else { col(0.965, 0.965, 0.97, 0.82) };
        draw_glass(&self.gfx, rt, r, radius, s, &self.pal, tint, false);
        self.draw_card(rt, brush, &c, 0.0, 0.0, exit.verb(), CardIcon::Glyph(exit.glyph()), hits, (0, 1));
    }

    unsafe fn app_icon(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, src: &str, r: D2D_RECT_F, dip: f32) {
        let px = self.icon_px(dip);
        match self.bitmaps.get(&(src.to_string(), px)) {
            Some(Some(b)) => {
                rt.DrawBitmap(b, Some(&r), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            }
            _ => {
                // Generic app: a rounded tile with a window glyph.
                let s = self.s;
                let w = r.right - r.left;
                let i = w * 0.08;
                brush.SetColor(&if self.pal.dark { col(1.0, 1.0, 1.0, 0.16) } else { col(0.0, 0.0, 0.0, 0.10) });
                rt.FillRoundedRectangle(&rr(r.left + i, r.top + i, r.right - i, r.bottom - i, w * 0.2), brush);
                brush.SetColor(&self.pal.text2);
                let k = w * 0.26;
                let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
                rt.DrawRoundedRectangle(&rr(cx - k, cy - k * 0.8, cx + k, cy + k * 0.8, w * 0.05), brush, (w * 0.05).max(s), None);
            }
        }
    }

    // ------------------------------------------------------------ About

    fn about_height(&self, info: Option<&Info>) -> f32 {
        self.about_layout(info).0
    }

    /// (height, model, subtitle, rows as (label, value, y), button rect, device top)
    #[allow(clippy::type_complexity)]
    fn about_layout(&self, info: Option<&Info>) -> (f32, Option<(Text, f32)>, Option<(Text, f32)>, Vec<(Text, Text, f32)>, D2D_RECT_F, f32) {
        let s = self.s;
        let w = ABOUT_W * s;
        let mut y = 46.0 * s;
        let device_top = y;
        y += 126.0 * s + 20.0 * s;
        let mut model = None;
        let mut sub = None;
        let mut rows = Vec::new();
        if let Some(info) = info {
            if let Some(t) = self.text(&self.f.model, &info.model, w - 32.0 * s) {
                let ty = y;
                y += t.h;
                model = Some((t, ty));
            }
            y += 1.0 * s;
            if !info.subtitle.is_empty() {
                if let Some(t) = self.text(&self.f.sub, &info.subtitle, w - 32.0 * s) {
                    let ty = y;
                    y += t.h;
                    sub = Some((t, ty));
                }
            }
            y += 22.0 * s;
            let (lw, vw) = self.about_cols();
            for (label, value) in &info.rows {
                let (Some(lt), Some(vt)) = (self.text(&self.f.label, label, lw), self.text(&self.f.value, value, vw)) else { continue };
                let rh = lt.h.max(vt.h);
                rows.push((lt, vt, y));
                y += rh + 6.0 * s;
            }
        }
        y += 16.0 * s;
        let bw = (self.gfx.measure(&self.f.btn, "More Info…") + 36.0 * s).max(110.0 * s);
        let btn = rf(((w - bw) / 2.0).round(), y, ((w + bw) / 2.0).round(), y + BTN_H * s);
        y += BTN_H * s + 26.0 * s;
        (y.ceil(), model, sub, rows, btn, device_top)
    }

    /// Label column width and value column width (labels right-aligned to a gutter).
    fn about_cols(&self) -> (f32, f32) {
        let s = self.s;
        let w = ABOUT_W * s;
        let gutter = ABOUT_GUTTER * s;
        (gutter - 16.0 * s, w - gutter - 8.0 * s - 22.0 * s)
    }

    unsafe fn draw_about(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, hits: &mut Vec<(Hit, D2D_RECT_F)>) {
        let Body::About { info, .. } = &self.body else { return };
        let s = self.s;
        let w = self.w;
        self.window_body(rt, brush);
        self.traffic_lights(rt, brush, hits);
        let (_, model, sub, rows, btn, top) = self.about_layout(info.as_ref());
        let laptop = info.as_ref().is_none_or(|i| i.laptop);
        self.device(rt, brush, w / 2.0, top, laptop);
        if let Some((t, y)) = &model {
            brush.SetColor(&self.pal.text);
            rt.DrawTextLayout(pt(16.0 * s, y.round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        if let Some((t, y)) = &sub {
            brush.SetColor(&self.pal.text2);
            rt.DrawTextLayout(pt(16.0 * s, y.round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        let (lw, _) = self.about_cols();
        for (lt, vt, y) in &rows {
            brush.SetColor(&self.pal.text);
            rt.DrawTextLayout(pt(16.0 * s, y.round()), &lt.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            brush.SetColor(&self.pal.text2);
            rt.DrawTextLayout(pt(16.0 * s + lw + 8.0 * s, y.round()), &vt.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        self.button(rt, brush, Hit::Btn(0), btn, "More Info…", Look::Normal, hits);
    }

    /// Our own device picture: a laptop (screen + base) or a monitor on a stand, the screen
    /// showing the user's wallpaper. Neutral aluminium in both themes (it's a picture).
    unsafe fn device(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, cx: f32, top: f32, laptop: bool) {
        let s = self.s;
        let (sw, sh) = if laptop { (172.0 * s, 110.0 * s) } else { (180.0 * s, 108.0 * s) };
        let lid = rf((cx - sw / 2.0).round(), top.round(), (cx + sw / 2.0).round(), (top + sh).round());
        let alu_hi = col(0.86, 0.865, 0.88, 1.0);
        let alu_lo = col(0.62, 0.63, 0.65, 1.0);
        // Soft shadow under the device.
        brush.SetColor(&col(0.0, 0.0, 0.0, if self.pal.dark { 0.35 } else { 0.14 }));
        let base_y = if laptop { lid.bottom + 7.0 * s } else { lid.bottom + 17.0 * s };
        rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, base_y + 2.0 * s), radiusX: sw * 0.52, radiusY: 2.6 * s }, brush);
        // Lid: aluminium rim around a black bezel.
        let r_lid = 8.0 * s;
        brush.SetColor(&col(0.70, 0.71, 0.73, 1.0));
        rt.FillRoundedRectangle(&rr(lid.left, lid.top, lid.right, lid.bottom, r_lid), brush);
        let b = 1.3 * s;
        brush.SetColor(&col(0.06, 0.06, 0.07, 1.0));
        rt.FillRoundedRectangle(&rr(lid.left + b, lid.top + b, lid.right - b, lid.bottom - b, r_lid - b), brush);
        // Screen.
        let bz = if laptop { 5.0 * s } else { 5.5 * s };
        let scr = rf(lid.left + bz, lid.top + bz + 1.0 * s, lid.right - bz, lid.bottom - bz);
        let scr_r = 3.0 * s;
        if let Some(geom) = self.gfx.rounded(scr, scr_r) {
            with_clip(rt, &geom, || {
                match &self.wall_bmp {
                    Some(bmp) => {
                        // Cover fit: crop the image to the screen's aspect.
                        let sz = bmp.GetSize();
                        let (iw, ih) = (sz.width, sz.height);
                        let (tw, th) = (scr.right - scr.left, scr.bottom - scr.top);
                        let k = (tw / iw).max(th / ih);
                        let (cw, ch) = (tw / k, th / k);
                        let src = rf((iw - cw) / 2.0, (ih - ch) / 2.0, (iw + cw) / 2.0, (ih + ch) / 2.0);
                        rt.DrawBitmap(bmp, Some(&scr), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, Some(&src));
                    }
                    None => {
                        if let Some(g) = linear(rt, pt(scr.left, scr.top), pt(scr.right, scr.bottom), &[(0.0, col(0.20, 0.45, 0.95, 1.0)), (0.55, col(0.45, 0.30, 0.85, 1.0)), (1.0, col(0.95, 0.45, 0.55, 1.0))]) {
                            rt.FillRectangle(&scr, &g);
                        }
                    }
                }
                // Glass reflection on the screen.
                if let Some(g) = linear(rt, pt(scr.left, scr.top), pt(scr.left + (scr.right - scr.left) * 0.6, scr.bottom), &[(0.0, col(1.0, 1.0, 1.0, 0.10)), (0.5, col(1.0, 1.0, 1.0, 0.03)), (0.51, col(1.0, 1.0, 1.0, 0.0))]) {
                    rt.FillRectangle(&scr, &g);
                }
            });
        }
        // Camera.
        brush.SetColor(&col(0.20, 0.20, 0.22, 1.0));
        rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, lid.top + bz / 2.0 + 0.6 * s), radiusX: 0.9 * s, radiusY: 0.9 * s }, brush);
        if laptop {
            // Base: a thin aluminium slab, wider than the lid, with the opening notch.
            let bw = sw * 1.13;
            let base = rf((cx - bw / 2.0).round(), lid.bottom, (cx + bw / 2.0).round(), lid.bottom + 7.0 * s);
            if let Some(g) = linear(rt, pt(0.0, base.top), pt(0.0, base.bottom), &[(0.0, alu_hi), (0.45, col(0.78, 0.79, 0.81, 1.0)), (1.0, alu_lo)]) {
                let rad = 3.5 * s;
                rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rf(base.left, base.top - rad, base.right, base.bottom), radiusX: rad * 1.6, radiusY: rad }, &g);
            }
            // Hinge line and notch.
            brush.SetColor(&col(0.0, 0.0, 0.0, 0.28));
            rt.FillRectangle(&rf(lid.left + 6.0 * s, lid.bottom, lid.right - 6.0 * s, lid.bottom + 0.9 * s), brush);
            brush.SetColor(&col(0.0, 0.0, 0.0, 0.16));
            rt.FillRoundedRectangle(&rr(cx - 15.0 * s, lid.bottom + 0.9 * s, cx + 15.0 * s, lid.bottom + 3.2 * s, 1.4 * s), brush);
        } else {
            // Stand: neck + foot.
            if let Some(g) = linear(rt, pt(cx - 14.0 * s, 0.0), pt(cx + 14.0 * s, 0.0), &[(0.0, alu_lo), (0.5, alu_hi), (1.0, alu_lo)]) {
                rt.FillRectangle(&rf(cx - 13.0 * s, lid.bottom, cx + 13.0 * s, lid.bottom + 13.0 * s), &g);
            }
            if let Some(g) = linear(rt, pt(0.0, lid.bottom + 13.0 * s), pt(0.0, lid.bottom + 17.0 * s), &[(0.0, alu_hi), (1.0, alu_lo)]) {
                rt.FillRoundedRectangle(&rr(cx - 34.0 * s, lid.bottom + 12.5 * s, cx + 34.0 * s, lid.bottom + 17.0 * s, 2.0 * s), &g);
            }
        }
    }

    // ------------------------------------------------------------ Force Quit

    fn force_list_rect(&self) -> D2D_RECT_F {
        let s = self.s;
        let w = FQ_W * s;
        let top = TITLE_H * s + 8.0 * s + self.force_desc().map(|t| t.h).unwrap_or(17.0 * s) + 14.0 * s;
        rf(20.0 * s, top.round(), w - 20.0 * s, (top + FQ_ROWS as f32 * ROW_H * s + 10.0 * s).round())
    }

    fn force_desc(&self) -> Option<Text> {
        self.text(&self.f.body, "If an app doesn\u{2019}t respond for a while, select its name and click Force Quit.", FQ_W * self.s - 40.0 * self.s)
    }

    fn force_button(&self) -> D2D_RECT_F {
        let s = self.s;
        let l = self.force_list_rect();
        let bw = (self.gfx.measure(&self.f.btn, "Force Quit") + 40.0 * s).max(104.0 * s);
        let y = l.bottom + 16.0 * s;
        rf((l.right - bw).round(), y, l.right, y + BTN_H * s)
    }

    fn force_height(&self) -> f32 {
        (self.force_button().bottom + 18.0 * self.s).ceil()
    }

    unsafe fn draw_force(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, hits: &mut Vec<(Hit, D2D_RECT_F)>) {
        let Body::Force { rows, sel, scroll, confirm, .. } = &self.body else { return };
        let s = self.s;
        let w = self.w;
        let pal = self.pal;
        self.window_body(rt, brush);
        self.traffic_lights(rt, brush, hits);
        // Title.
        if let Some(t) = self.text(&self.f.title, "Force Quit Applications", w - 160.0 * s) {
            brush.SetColor(&if self.active { pal.text } else { pal.text2 });
            rt.DrawTextLayout(pt(80.0 * s, ((TITLE_H * s - t.h) / 2.0).round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        if let Some(t) = self.force_desc() {
            brush.SetColor(&pal.text);
            rt.DrawTextLayout(pt(20.0 * s, (TITLE_H * s + 8.0 * s).round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        // List box.
        let l = self.force_list_rect();
        let lr = 8.0 * s;
        brush.SetColor(&if pal.hc { pal.opaque.unwrap_or(pal.glass) } else if pal.dark { col(0.11, 0.11, 0.115, 1.0) } else { col(1.0, 1.0, 1.0, 1.0) });
        rt.FillRoundedRectangle(&rr(l.left, l.top, l.right, l.bottom, lr), brush);
        brush.SetColor(&if pal.hc { pal.text } else if pal.dark { col(1.0, 1.0, 1.0, 0.10) } else { col(0.0, 0.0, 0.0, 0.11) });
        rt.DrawRoundedRectangle(&rr(l.left + 0.5, l.top + 0.5, l.right - 0.5, l.bottom - 0.5, lr - 0.5), brush, 1.0, None);
        hits.push((Hit::Inert, l));
        let inner = rf(l.left + 5.0 * s, l.top + 5.0 * s, l.right - 5.0 * s, l.bottom - 5.0 * s);
        rt.PushAxisAlignedClip(&inner, D2D1_ANTIALIAS_MODE_ALIASED);
        if rows.is_empty() {
            if let Some(t) = self.text(&self.f.btn, "No apps to force quit", inner.right - inner.left) {
                brush.SetColor(&pal.text2);
                rt.DrawTextLayout(pt(inner.left, ((inner.top + inner.bottom - t.h) / 2.0).round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
        }
        let suffix = " (not responding)";
        let suffix_w = self.gfx.measure(&self.f.row, suffix);
        for (i, row) in rows.iter().enumerate().skip(*scroll).take(FQ_ROWS) {
            let y = inner.top + (i - scroll) as f32 * ROW_H * s;
            let rr_ = rf(inner.left, y, inner.right, y + ROW_H * s);
            let selected = *sel == Some(i);
            if selected {
                brush.SetColor(&if self.active { pal.accent } else if pal.dark { col(1.0, 1.0, 1.0, 0.14) } else { col(0.0, 0.0, 0.0, 0.09) });
                rt.FillRoundedRectangle(&rr(rr_.left, rr_.top, rr_.right, rr_.bottom, 4.0 * s), brush);
            }
            let ic = 20.0 * s;
            let ix = rr_.left + 8.0 * s;
            let iy = ((rr_.top + rr_.bottom - ic) / 2.0).round();
            self.app_icon(rt, brush, &row.icon, rf(ix, iy, ix + ic, iy + ic), 20.0);
            let tx = ix + ic + 8.0 * s;
            let avail = rr_.right - 8.0 * s - tx;
            let on = selected && self.active;
            let name = fit_text(&self.gfx, &self.f.row, &row.name, if row.hung { avail - suffix_w } else { avail });
            if let Some(t) = self.text(&self.f.row, &name, avail) {
                let ty = ((rr_.top + rr_.bottom - t.h) / 2.0).round();
                brush.SetColor(&if on { pal.on_accent } else { pal.text });
                rt.DrawTextLayout(pt(tx, ty), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                if row.hung {
                    let nw = self.gfx.measure(&self.f.row, &name);
                    if let Some(st) = self.text(&self.f.row, suffix, suffix_w + 4.0 * s) {
                        brush.SetColor(&if on { with_a(pal.on_accent, 0.85) } else { pal.red });
                        rt.DrawTextLayout(pt(tx + nw, ty), &st.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    }
                }
            }
            hits.push((Hit::Row(i), rr_));
        }
        rt.PopAxisAlignedClip();
        if rows.len() > FQ_ROWS {
            // Overlay scroll indicator.
            let track = inner.bottom - inner.top - 4.0 * s;
            let len = (track * FQ_ROWS as f32 / rows.len() as f32).max(24.0 * s);
            let pos = inner.top + 2.0 * s + (track - len) * (*scroll as f32 / (rows.len() - FQ_ROWS) as f32);
            brush.SetColor(&with_a(pal.text, 0.28));
            rt.FillRoundedRectangle(&rr(l.right - 7.0 * s, pos, l.right - 3.5 * s, pos + len, 1.75 * s), brush);
        }
        let b = self.force_button();
        self.button(rt, brush, Hit::Btn(0), b, "Force Quit", if sel.is_some() { Look::Default } else { Look::Disabled }, hits);
        if *confirm {
            if let Some(row) = sel.and_then(|i| rows.get(i)) {
                self.draw_sheet(rt, brush, row, hits);
            }
        }
    }

    fn sheet_card(&self, row: &FqRow) -> Card {
        let title = format!("Do you want to force \u{201C}{}\u{201D} to quit?", row.name);
        let info = "You will lose any unsaved changes.";
        self.card(&title, info, info, (SHEET_W * self.s).round())
    }

    /// Confirmation sheet over the Force Quit window: the window dims, an alert card hangs
    /// from under the title bar. Only its buttons take clicks.
    unsafe fn draw_sheet(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, row: &FqRow, hits: &mut Vec<(Hit, D2D_RECT_F)>) {
        let s = self.s;
        hits.clear();
        let body = rf(0.0, 0.0, self.w, self.h);
        if let Some(g) = self.gfx.rounded(body, WIN_R * s) {
            brush.SetColor(&col(0.0, 0.0, 0.0, if self.pal.dark { 0.38 } else { 0.20 }));
            rt.FillGeometry(&g, brush, None);
        }
        hits.push((Hit::Inert, body));
        let c = self.sheet_card(row);
        let ox = ((self.w - c.w) / 2.0).round();
        let oy = (TITLE_H * s + 4.0 * s).round();
        let r = rf(ox, oy, ox + c.w, oy + c.h);
        let radius = ALERT_R * s;
        self.shadow(rt, brush, r, radius);
        let bg = if self.pal.hc {
            self.pal.opaque.unwrap_or(self.pal.glass)
        } else if self.pal.dark {
            col(0.20, 0.20, 0.21, 1.0)
        } else {
            col(0.975, 0.975, 0.98, 1.0)
        };
        brush.SetColor(&bg);
        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, radius), brush);
        brush.SetColor(&if self.pal.hc { self.pal.text } else if self.pal.dark { col(1.0, 1.0, 1.0, 0.13) } else { col(0.0, 0.0, 0.0, 0.08) });
        rt.DrawRoundedRectangle(&rr(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5, radius - 0.5), brush, 1.0, None);
        self.draw_card(rt, brush, &c, ox, oy, "Force Quit", CardIcon::App(row.icon.clone()), hits, (10, 11));
    }

    // ------------------------------------------------------------ window side

    fn request_icons(&mut self) {
        let px = (self.icon_px(20.0), self.icon_px(64.0));
        let Body::Force { rows, loader, pending, .. } = &mut self.body else { return };
        let Some(loader) = loader else { return };
        for r in rows.iter() {
            if r.icon.is_empty() || pending.contains(&r.icon) || self.bitmaps.contains_key(&(r.icon.clone(), px.0)) {
                continue;
            }
            pending.push(r.icon.clone());
            loader.request(&r.icon, vec![px.0, px.1]);
        }
    }

    fn take_icons(&mut self) {
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        let Body::Force { loader, pending, .. } = &mut self.body else { return };
        let Some(loader) = loader else { return };
        for r in loader.drain() {
            pending.retain(|p| *p != r.req);
            for (sz, px) in r.px {
                let b = px.and_then(|p| icons::to_bitmap(&rt, &p));
                self.bitmaps.insert((r.req.clone(), sz), b);
            }
        }
    }

    /// Lay out and draw, then place the window (centred the first time).
    fn start(&mut self, center: bool) {
        self.paint(false);
        if center {
            let mw = self.mon.right - self.mon.left;
            let mh = self.mon.bottom - self.mon.top;
            self.gx = self.mon.left + ((mw as f32 - self.w) / 2.0).round() as i32;
            let share = if self.alert_like() { 0.28 } else { 0.30 };
            self.gy = (self.mon.top + ((mh as f32 - self.h) * share).round() as i32).max(self.mon.top + (40.0 * self.s) as i32);
        }
        self.shown = true;
        self.fade = Some(Instant::now());
        self.present();
        unsafe {
            SetTimer(Some(self.fg), TIMER_FADE, 8, None);
        }
        match &self.body {
            Body::Alert { .. } => self.arm_countdown(),
            Body::Force { .. } => unsafe {
                SetTimer(Some(self.fg), TIMER_HUNG, 2000, None);
            },
            _ => {}
        }
    }

    fn present(&mut self) {
        let (a, _) = fade_alpha(self.fade);
        let m = self.m as i32;
        self.surf.present(self.fg, self.gx - m, self.gy - m, (a * 255.0).round() as u8);
        let (gx, gy, w, h) = (self.gx, self.gy, self.w as i32, self.h as i32);
        let radius = ALERT_R * self.s;
        if let Some((host, _)) = &mut self.host {
            host.place(gx, gy, w, h, radius, true);
            host.set_opacity(a);
            unsafe {
                // `place` raises the blur window: put the content back above it.
                let _ = SetWindowPos(self.fg, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
            }
        }
    }

    fn redraw(&mut self) {
        self.paint(false);
        self.present();
    }

    /// Next countdown tick when the shown number changes.
    fn arm_countdown(&self) {
        if let Body::Alert { deadline, .. } = &self.body {
            let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
            let next = if left == 0 { 1 } else { (left - 1) % 1000 + 1 };
            unsafe {
                SetTimer(Some(self.fg), TIMER_COUNT, (next as u32).max(10) + 5, None);
            }
        }
    }

    fn destroy(mut self) {
        unsafe {
            for t in [TIMER_FADE, TIMER_COUNT, TIMER_HUNG] {
                let _ = KillTimer(Some(self.fg), t);
            }
        }
        let bg = self.host.take().map(|(h, bg)| {
            drop(h);
            bg
        });
        let fg = self.fg;
        drop(self);
        unsafe {
            let _ = DestroyWindow(fg);
            if let Some(bg) = bg {
                let _ = DestroyWindow(bg);
            }
        }
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        // Last drawn wins (buttons over the list, the sheet over everything).
        self.hits.iter().rev().find(|(_, r)| x >= r.left && x < r.right && y >= r.top && y < r.bottom).map(|(h, _)| *h)
    }

    fn movable(&self) -> bool {
        !self.alert_like()
    }

    // ------------------------------------------------------------ input

    fn set_hover(&mut self, h: Option<Hit>) {
        let h = h.filter(|h| *h != Hit::Inert);
        if h != self.hover {
            self.hover = h;
            self.redraw();
        }
    }

    fn on_press(&mut self, x: f32, y: f32) {
        let h = self.hit_at(x, y);
        if let (Some(Hit::Row(i)), Body::Force { sel, .. }) = (h, &mut self.body) {
            *sel = Some(i);
        }
        self.press = h.filter(|h| !matches!(h, Hit::Inert | Hit::Row(_)));
        self.hover = self.press;
        self.redraw();
    }

    fn on_release(&mut self, x: f32, y: f32) -> Out {
        let p = self.press.take();
        let h = self.hit_at(x, y);
        self.redraw();
        match p {
            Some(p) if Some(p) == h => self.activate_hit(p),
            _ => Out::None,
        }
    }

    fn activate_hit(&mut self, h: Hit) -> Out {
        match (&mut self.body, h) {
            (_, Hit::Close) => Out::Close,
            (Body::Alert { exit, .. }, Hit::Btn(b)) => {
                if b == 1 {
                    Out::Exit(*exit)
                } else {
                    Out::Close
                }
            }
            (Body::About { .. }, Hit::Btn(0)) => Out::MoreInfo,
            (Body::Force { sel, confirm, .. }, Hit::Btn(0)) => {
                if sel.is_some() {
                    *confirm = true;
                    self.focus = 11;
                    self.redraw();
                }
                Out::None
            }
            (Body::Force { confirm, .. }, Hit::Btn(10)) => {
                *confirm = false;
                self.focus = 0;
                self.redraw();
                Out::None
            }
            (Body::Force { .. }, Hit::Btn(11)) => {
                self.force_quit_selected();
                Out::None
            }
            _ => Out::None,
        }
    }

    fn force_quit_selected(&mut self) {
        let Body::Force { rows, sel, confirm, guard, .. } = &mut self.body else { return };
        *confirm = false;
        if let Some(i) = *sel {
            if i < rows.len() {
                terminate(&rows[i], guard);
                rows.remove(i);
                *sel = if rows.is_empty() { None } else { Some(i.min(rows.len() - 1)) };
            }
        }
        self.focus = 0;
        self.redraw();
    }

    fn move_sel(&mut self, to: impl Fn(Option<usize>, usize) -> Option<usize>) {
        if let Body::Force { rows, sel, scroll, confirm: false, .. } = &mut self.body {
            if rows.is_empty() {
                return;
            }
            *sel = to(*sel, rows.len()).map(|i| i.min(rows.len() - 1));
            if let Some(i) = *sel {
                if i < *scroll {
                    *scroll = i;
                } else if i >= *scroll + FQ_ROWS {
                    *scroll = i + 1 - FQ_ROWS;
                }
            }
            self.redraw();
        }
    }

    fn on_key(&mut self, vk: VIRTUAL_KEY, ctrl: bool, shift: bool) -> Out {
        let confirm = matches!(self.body, Body::Force { confirm: true, .. });
        // Buttons in Tab order (ids), the default one, and Esc's.
        let (order, default): (Vec<u8>, Option<u8>) = match &self.body {
            Body::Alert { .. } => (vec![0, 1], Some(1)),
            Body::About { .. } => (vec![0], None),
            Body::Force { sel, .. } => {
                if confirm {
                    (vec![10, 11], Some(11))
                } else {
                    (vec![0], sel.map(|_| 0))
                }
            }
        };
        match vk {
            VK_ESCAPE => {
                if confirm {
                    return self.activate_hit(Hit::Btn(10));
                }
                Out::Close
            }
            _ if ctrl && vk == VIRTUAL_KEY(b'W' as u16) => Out::Close,
            VK_RETURN => match default {
                Some(b) => self.activate_hit(Hit::Btn(b)),
                None if self.kbd => self.activate_hit(Hit::Btn(self.focus)),
                None => Out::None,
            },
            VK_SPACE if self.kbd && order.contains(&self.focus) => self.activate_hit(Hit::Btn(self.focus)),
            VK_TAB | VK_LEFT | VK_RIGHT if order.len() > 1 || vk == VK_TAB => {
                if !self.kbd || !order.contains(&self.focus) {
                    self.kbd = true;
                    self.focus = order[0];
                } else {
                    let i = order.iter().position(|&b| b == self.focus).unwrap_or(0);
                    let back = shift || vk == VK_LEFT;
                    let n = order.len();
                    self.focus = order[if back { (i + n - 1) % n } else { (i + 1) % n }];
                }
                self.redraw();
                Out::None
            }
            VK_UP => {
                self.move_sel(|s, _| Some(s.map(|i| i.saturating_sub(1)).unwrap_or(0)));
                Out::None
            }
            VK_DOWN => {
                self.move_sel(|s, _| Some(s.map(|i| i + 1).unwrap_or(0)));
                Out::None
            }
            VK_HOME | VK_PRIOR if !confirm => {
                self.move_sel(|_, _| Some(0));
                Out::None
            }
            VK_END | VK_NEXT if !confirm => {
                self.move_sel(|_, n| Some(n - 1));
                Out::None
            }
            _ => Out::None,
        }
    }

    /// Every 2 s while Force Quit is open: "(not responding)" and closed windows.
    fn check_hung(&mut self) {
        let Body::Force { rows, sel, confirm, .. } = &mut self.body else { return };
        let mut changed = false;
        let keep = sel.and_then(|i| rows.get(i)).map(|r| r.name.clone());
        for r in rows.iter_mut() {
            r.windows.retain(|&h| unsafe { IsWindow(Some(h)).as_bool() });
            let hung = r.windows.iter().any(|&h| unsafe { IsHungAppWindow(h).as_bool() });
            if hung != r.hung {
                r.hung = hung;
                changed = true;
            }
        }
        let before = rows.len();
        rows.retain(|r| !r.windows.is_empty());
        if rows.len() != before {
            changed = true;
            let found = keep.and_then(|n| rows.iter().position(|r| r.name == n));
            // The app the open sheet names is gone: close the sheet, never retarget it.
            if found.is_none() {
                *confirm = false;
            }
            *sel = found.or(if rows.is_empty() { None } else { Some(0) });
        }
        if changed {
            self.redraw();
        }
    }
}

enum CardIcon {
    Glyph(char),
    App(String),
}

/// What an input event asks for, done outside the state borrow.
enum Out {
    None,
    Close,
    Exit(Exit),
    MoreInfo,
}

fn current(rt: &ID2D1RenderTarget) -> Matrix3x2 {
    let mut m = Matrix3x2::identity();
    unsafe { rt.GetTransform(&mut m) };
    m
}

fn run_out(hwnd: HWND, out: Out) {
    match out {
        Out::None => {}
        Out::Close => close(hwnd),
        Out::Exit(e) => {
            close(hwnd);
            log(&format!("{} confirmed", e.verb()));
            shell::exit_windows(e.flags());
        }
        Out::MoreInfo => {
            shell::shell_open("ms-settings:about", None);
        }
    }
}

fn xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let mine = WINS.with(|c| c.try_borrow().map(|v| v.iter().any(|d| d.fg == hwnd)).unwrap_or(true));
    if !mine {
        // The alert's glass host (or a window already being destroyed).
        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    match msg {
        WM_NCHITTEST => {
            let (sx, sy) = xy(lp);
            let mut wr = RECT::default();
            let _ = GetWindowRect(hwnd, &mut wr);
            let cap = with_dlg(hwnd, |d| {
                let (x, y) = ((sx - wr.left) as f32 - d.m, (sy - wr.top) as f32 - d.m);
                d.movable() && x >= 0.0 && y >= 0.0 && x < d.w && y < d.h && d.hit_at(x, y).is_none()
            })
            .unwrap_or(false);
            return LRESULT((if cap { HTCAPTION } else { HTCLIENT }) as isize);
        }
        WM_SETCURSOR => {
            SetCursor(Some(arrow_cursor()));
            return LRESULT(1);
        }
        WM_ACTIVATE => {
            let on = (wp.0 & 0xFFFF) as u32 != WA_INACTIVE;
            with_dlg(hwnd, |d| {
                d.active = on;
                if d.shown {
                    d.redraw();
                }
            });
            return LRESULT(0);
        }
        WM_WINDOWPOSCHANGED => {
            // Moved by its background (HTCAPTION): follow.
            let mut wr = RECT::default();
            if GetWindowRect(hwnd, &mut wr).is_ok() {
                with_dlg(hwnd, |d| {
                    if d.shown && d.movable() {
                        d.gx = wr.left + d.m as i32;
                        d.gy = wr.top + d.m as i32;
                    }
                });
            }
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let s = (wp.0 & 0xFFFF) as f32 / 96.0;
            let r = *(lp.0 as *const RECT);
            with_dlg(hwnd, |d| {
                d.set_scale(s);
                d.gx = r.left + d.m as i32;
                d.gy = r.top + d.m as i32;
                d.redraw();
            });
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lp);
            with_dlg(hwnd, |d| {
                if !d.tracking {
                    let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    d.tracking = TrackMouseEvent(&mut tme).is_ok();
                }
                let h = d.hit_at(x as f32 - d.m, y as f32 - d.m);
                d.set_hover(h);
            });
            return LRESULT(0);
        }
        0x02A3 => {
            // WM_MOUSELEAVE
            with_dlg(hwnd, |d| {
                d.tracking = false;
                d.set_hover(None);
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = xy(lp);
            SetCapture(hwnd);
            with_dlg(hwnd, |d| d.on_press(x as f32 - d.m, y as f32 - d.m));
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lp);
            let _ = ReleaseCapture();
            if let Some(out) = with_dlg(hwnd, |d| d.on_release(x as f32 - d.m, y as f32 - d.m)) {
                run_out(hwnd, out);
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let d = ((wp.0 >> 16) & 0xFFFF) as i16 as i32;
            with_dlg(hwnd, |dl| {
                if let Body::Force { rows, scroll, confirm: false, .. } = &mut dl.body {
                    let max = rows.len().saturating_sub(FQ_ROWS) as i32;
                    let n = (*scroll as i32 - d.signum() * 3).clamp(0, max) as usize;
                    if n != *scroll {
                        *scroll = n;
                        dl.redraw();
                    }
                }
            });
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            // (WM_SYSKEYDOWN goes to DefWindowProc: Alt+F4 sends WM_CLOSE = Cancel.)
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let vk = VIRTUAL_KEY(wp.0 as u16);
            if let Some(out) = with_dlg(hwnd, |d| d.on_key(vk, ctrl, shift)) {
                run_out(hwnd, out);
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            // Alt+F4: Cancel / close.
            close(hwnd);
            return LRESULT(0);
        }
        WM_TIMER => {
            match wp.0 {
                TIMER_FADE => {
                    with_dlg(hwnd, |d| {
                        let (_, running) = fade_alpha(d.fade);
                        if !running {
                            d.fade = None;
                            let _ = KillTimer(Some(hwnd), TIMER_FADE);
                        }
                        d.present();
                    });
                }
                TIMER_COUNT => {
                    let _ = KillTimer(Some(hwnd), TIMER_COUNT);
                    let due = with_dlg(hwnd, |d| {
                        let Body::Alert { exit, deadline, .. } = &d.body else { return None };
                        if Instant::now() >= *deadline {
                            return Some(*exit);
                        }
                        d.redraw();
                        d.arm_countdown();
                        None
                    });
                    match due {
                        Some(Some(e)) => run_out(hwnd, Out::Exit(e)),
                        // Busy: try again shortly.
                        None => {
                            SetTimer(Some(hwnd), TIMER_COUNT, 50, None);
                        }
                        Some(None) => {}
                    }
                }
                TIMER_HUNG => {
                    with_dlg(hwnd, |d| d.check_hung());
                }
                _ => {}
            }
            return LRESULT(0);
        }
        WM_DLG_ICONS => {
            if with_dlg(hwnd, |d| {
                d.take_icons();
                if d.shown {
                    d.redraw();
                }
            })
            .is_none()
            {
                let _ = PostMessageW(Some(hwnd), msg, wp, lp);
            }
            return LRESULT(0);
        }
        WM_DLG_DATA => {
            let me = hwnd.0 as isize;
            let data = ABOUT_DATA.lock().ok().and_then(|mut g| {
                // Drop data left for a window closed before it came (game mode).
                g.retain(|d| d.0 == me || unsafe { IsWindow(Some(HWND(d.0 as *mut _))).as_bool() });
                g.iter().position(|d| d.0 == me).map(|i| g.remove(i))
            });
            if let Some((_, info, wall)) = data {
                let busy = WINS.with(|c| c.try_borrow_mut().is_err());
                if busy {
                    // Re-entered: keep the data and try again from the queue.
                    if let Ok(mut g) = ABOUT_DATA.lock() {
                        g.push((me, info, wall));
                    }
                    let _ = PostMessageW(Some(hwnd), msg, wp, lp);
                    return LRESULT(0);
                }
                let ok = with_dlg(hwnd, |d| {
                    let rt: ID2D1RenderTarget = (*d.surf.rt).clone();
                    d.wall_bmp = wall.as_ref().and_then(|p| icons::to_bitmap(&rt, p));
                    // The bitmap is all that draws (its render target stays): the pixels go.
                    d.body = Body::About { info: Some(info), wall: None };
                    d.start(true);
                });
                if ok.is_some() {
                    show(hwnd);
                }
            }
            return LRESULT(0);
        }
        WM_DLG_CLOSE => {
            close(hwnd);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

// ---------------------------------------------------------------- off-screen check

/// `aroot --dialog-render <dir>`: every dialog as PNGs at scale 1.5, light and dark, without
/// any window: the alert at 60 s and 12 s (and with the keyboard focus ring), About This PC with
/// this PC's data, Force Quit with sample rows (one not responding) and its confirmation sheet.
/// Writes dialog-render.txt (the About data, the serial number left out).
pub fn render_png(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let cfg = crate::config::Config::default();
    let s = 1.5;
    let mut report = Vec::new();
    let t = Instant::now();
    let info = crate::system::about::read();
    report.push(format!("about read in {:.0} ms", t.elapsed().as_secs_f32() * 1000.0));
    report.push(format!("model: {} | {} | laptop={}", info.model, info.subtitle, info.laptop));
    for (l, v) in &info.rows {
        if l == "Serial number" {
            report.push(format!("{l}: ({} characters, not shown)", v.chars().count()));
        } else {
            report.push(format!("{l}: {}", v.replace('\n', " / ")));
        }
    }
    let wall = shell::wallpaper_path().and_then(|p| icons::load_image(&p, 640, 400));
    report.push(format!("wallpaper: {}", if wall.is_some() { "loaded" } else { "none" }));
    // Sample Force Quit rows (real icons where the app exists on this PC).
    let samples: [(&str, &str, bool); 7] = [
        ("Microsoft Edge", "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe", false),
        ("Notepad", "C:\\Windows\\System32\\notepad.exe", false),
        ("Settings", "shell:AppsFolder\\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel", true),
        ("Terminal", "shell:AppsFolder\\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App", false),
        ("Calculator", "shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App", false),
        ("Registry Editor", "C:\\Windows\\regedit.exe", false),
        ("A Very Long Application Name That Does Not Fit In The Row At All", "", true),
    ];
    let fq_rows = || -> Vec<FqRow> {
        samples.iter().map(|(n, i, hung)| FqRow { name: n.to_string(), icon: i.to_string(), windows: Vec::new(), pids: Vec::new(), hung: *hung }).collect()
    };
    for dark in [false, true] {
        let theme = if dark { "dark" } else { "light" };
        let pal = Palette::new(dark, cfg.glass_tint, cfg.accent);
        let mut shots: Vec<(String, Dlg)> = Vec::new();
        let alert = |e: Exit, secs: u64| Body::Alert { exit: e, deadline: Instant::now(), frozen: Some(secs) };
        let mk = |b: Body| Dlg::new(pal, s, b);
        let force = |sel: Option<usize>, confirm: bool| Body::Force { rows: fq_rows(), sel, scroll: 0, confirm, guard: Guard::default(), procs: ProcCache::default(), loader: None, pending: Vec::new() };
        for (name, body, kbd) in [
            ("alert-shutdown-60", alert(Exit::ShutDown, 60), false),
            ("alert-shutdown-12", alert(Exit::ShutDown, 12), false),
            ("alert-restart-1-focus", alert(Exit::Restart, 1), true),
            ("alert-logout-60", alert(Exit::LogOut, 60), false),
            ("about", Body::About { info: Some(info.clone()), wall: wall.clone() }, false),
            ("forcequit", force(Some(2), false), false),
            ("forcequit-confirm", force(Some(2), true), false),
        ] {
            match mk(body) {
                Ok(mut d) => {
                    d.kbd = kbd;
                    shots.push((name.to_string(), d));
                }
                Err(e) => report.push(format!("{name}: {e}")),
            }
        }
        // An inactive About window (gray traffic lights) and an inactive Force Quit.
        if let Ok(mut d) = mk(force(Some(0), false)) {
            d.active = false;
            shots.push(("forcequit-inactive".into(), d));
        }
        for (name, d) in shots.iter_mut() {
            let rt: ID2D1RenderTarget = (*d.surf.rt).clone();
            if let Body::About { wall: Some(p), .. } = &d.body {
                d.wall_bmp = icons::to_bitmap(&rt, p);
            }
            if let Body::Force { rows, .. } = &d.body {
                let srcs: Vec<String> = rows.iter().map(|r| r.icon.clone()).filter(|i| !i.is_empty()).collect();
                for src in srcs {
                    for dip in [20.0, 64.0] {
                        let px = d.icon_px(dip);
                        let b = icons::load(&src, px).and_then(|p| icons::to_bitmap(&rt, &p));
                        d.bitmaps.insert((src.clone(), px), b);
                    }
                }
            }
            d.paint(true);
            let path = dir.join(format!("dialog-{name}-{theme}.png"));
            match d.surf.save_png(&path) {
                Ok(()) => report.push(format!("wrote {} ({}x{} body)", path.display(), d.w, d.h)),
                Err(e) => report.push(format!("failed {}: {e}", path.display())),
            }
        }
    }
    let _ = std::fs::write(dir.join("dialog-render.txt"), report.join("\n"));
}
