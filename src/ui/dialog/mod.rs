//! aroot's own macOS-style dialogs for the logo (Apple) menu, instead of Windows UI:
//!  - **Shut Down / Restart / Log Out alert**: a compact centred glass alert with a live
//!    countdown (the action runs by itself at 0), Cancel + the verb (default) button.
//!  - **About This PC**: device picture (the user's wallpaper on its screen), model, and
//!    Chip / Graphics / Memory / Startup disk / Serial number / Windows rows, "More Info…".
//!  - **About Aroot**: icon, version, and "Check for Updates" (ADR-031), only on a click.
//!  - **Force Quit Applications**: the dock's running apps (icons, "(not responding)" in red),
//!    one selection, Force Quit with a confirmation sheet, then `TerminateProcess`.
//!
//! Drawn like Spotlight: a per-pixel-alpha layered window rendered with software Direct2D (the
//! alert has a `GlassHost` blur behind it; the two windows are opaque like macOS windows).
//!
//! Safety (vault: Game and Anti-cheat Safety): created when opened, destroyed when closed;
//! timers only while open (fade-in, the alert countdown, the update check's spinner, the Force
//! Quit "not responding" check every 2 s). Closed at once in game mode. Force Quit never lists a
//! game (config game list, every process while config.ini is unreadable), aroot, Explorer or system processes, and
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
use crate::ui::textsize;
use crate::util::log;
use crate::ui::widgets as wg;

mod about; // About This PC
mod about_aroot; // About Aroot and its update check
mod alert; // the Shut Down / Restart / Log Out alert
mod chrome; // window body, buttons, card, icons, presenting
mod force_quit; // Force Quit: the list, the sheet, and everything that ends a process or the session
#[cfg(aroot_dev)]
mod shots; // off-screen renders (--dialog-render)
mod wndproc; // input and the window procedure

use about::*;
use about_aroot::*;
pub use alert::{confirm_exit, Exit};
use chrome::*;
pub use force_quit::{force_quit_open, update_force_quit};
use force_quit::*;
#[cfg(aroot_dev)]
pub use shots::render_png;
use wndproc::*;

/// Posted to the app's control window (wParam = `DLG_*`): open that dialog. The app answers
/// with `open` (it has the palette, the backdrop, the monitor and the dock's app list).
pub const WM_APP_DIALOG: u32 = WM_APP + 74;
pub const DLG_ABOUT: usize = 1;
pub const DLG_FORCE_QUIT: usize = 2;
pub const DLG_RESTART: usize = 3;
pub const DLG_SHUT_DOWN: usize = 4;
pub const DLG_LOG_OUT: usize = 5;
/// Shell mode (ADR-022): sign out to switch the shell (no countdown), and Restart with Explorer.
pub const DLG_SHELL_SIGN_OUT: usize = 6;
pub const DLG_TO_EXPLORER: usize = 7;
/// "Take over Windows" (ADR-023) changed: sign out to finish (no countdown; Later / Sign Out).
pub const DLG_TAKEOVER_SIGN_OUT: usize = 8;
pub const DLG_ABOUT_AROOT: usize = 9;
/// About Aroot, checking for updates right away (Settings' "Check for Updates…").
pub const DLG_UPDATE: usize = 10;

const CLASS: PCWSTR = w!("arootDialog");
/// About: the worker finished reading (`ABOUT_DATA`).
const WM_DLG_DATA: u32 = WM_APP + 75;
const WM_DLG_ICONS: u32 = WM_APP + 76;
const WM_DLG_CLOSE: u32 = WM_APP + 77;
/// About Aroot: the update check has its answer (`update::take`).
const WM_DLG_UPDATE: u32 = WM_APP + 270;
const TIMER_FADE: usize = 1;
const TIMER_COUNT: usize = 2;
const TIMER_HUNG: usize = 3;
const TIMER_SPIN: usize = 4;

/// Room around the body for the window shadow (DIP).
const SHADOW: f32 = 44.0;
const COUNTDOWN: u64 = 60;
const ALERT_W: f32 = 260.0;
const ALERT_R: f32 = crate::ui::radii::ALERT;
const WIN_R: f32 = crate::ui::radii::WINDOW;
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
        /// Read by the off-screen renders only.
        #[cfg_attr(not(aroot_dev), allow(dead_code))]
        wall: Option<Pixels>,
    },
    Aroot {
        upd: Upd,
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
    /// The wheel's part of a row so far (`wheel_rows`).
    wheel: i32,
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

/// The dialogs and the shared factories go (`ui::release`; nothing may draw after this).
pub(crate) fn release() {
    close_all();
    drop(GFX.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.take())));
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

// ---------------------------------------------------------------- open / close

/// Open (or bring forward) dialog `kind` on monitor `mon` at scale `s`. Falls back to the
/// Windows UI when the window can't be created.
#[allow(clippy::too_many_arguments)]
pub fn open(kind: usize, pal: &Palette, bd: Option<&Backdrop>, mon: RECT, s: f32, apps: Vec<RunningApp>, guard: Guard) {
    let exit = match kind {
        DLG_RESTART => Some(Exit::Restart),
        DLG_SHUT_DOWN => Some(Exit::ShutDown),
        DLG_LOG_OUT => Some(Exit::LogOut),
        DLG_SHELL_SIGN_OUT => Some(Exit::ShellSignOut),
        DLG_TO_EXPLORER => Some(Exit::ToExplorer),
        DLG_TAKEOVER_SIGN_OUT => Some(Exit::TakeoverSignOut),
        _ => None,
    };
    // One of each at a time: a second request brings the open one forward.
    let open = match kind {
        DLG_ABOUT => find(|d| matches!(d.body, Body::About { .. })),
        DLG_ABOUT_AROOT | DLG_UPDATE => find(|d| matches!(d.body, Body::Aroot { .. })),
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
        if kind == DLG_UPDATE {
            start_check(h);
        }
        return;
    }
    let body = match (kind, exit) {
        (_, Some(e)) => Body::Alert { exit: e, deadline: Instant::now() + Duration::from_secs(COUNTDOWN), frozen: None },
        (DLG_ABOUT, _) => Body::About { info: None, wall: None },
        (DLG_ABOUT_AROOT | DLG_UPDATE, _) => Body::Aroot { upd: Upd::Idle },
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
        DLG_ABOUT_AROOT | DLG_UPDATE => "About Aroot",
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
                if kind == DLG_UPDATE {
                    start_check(fg);
                }
            }
        }
        Err(e) => {
            log(&format!("dialog {kind}: cannot create the window: {e}"));
            match (kind, exit) {
                // Nothing to fall back to: the switch is kept, Explorer comes at the next sign-in.
                (_, Some(Exit::ShellSignOut | Exit::ToExplorer | Exit::TakeoverSignOut)) => {}
                (_, Some(e)) => shell::confirm_exit(e.flags()),
                (DLG_ABOUT_AROOT | DLG_UPDATE, _) => {}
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

/// A dialog's scale: its display's, enlarged by Windows' text size as far as the largest (Force
/// Quit) still fits.
fn text_zoomed(s: f32, mon: &RECT) -> f32 {
    s * textsize::zoom(s, textsize::size(mon), (FQ_W + 40.0, 560.0))
}

/// Windows' text size changed: the open dialogs at the new size, in the middle of their display
/// again.
pub fn text_size_changed() {
    WINS.with(|c| {
        if let Ok(mut v) = c.try_borrow_mut() {
            for d in v.iter_mut() {
                let mon = textsize::monitor_of(d.fg);
                let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(d.fg) };
                d.set_scale(text_zoomed(dpi.max(96) as f32 / 96.0, &mon));
                if d.shown {
                    d.mon = mon;
                    d.paint(false);
                    d.center();
                    d.present();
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
    let mut d = match Dlg::new(*pal, text_zoomed(s, &mon), body) {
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
