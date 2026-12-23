//! Traffic light plates (ADR-024): one small window of ours per eligible window, run on **a
//! thread of its own**: a **child** of that window when its title bar is client area (Terminal,
//! browsers, Electron: composed with the window by DWM, so it moves with it in the same frame),
//! else **owned by** it.
//!
//! Child (amendment 2026-12-13): only for a per-monitor-v2 window whose title bar lies in its
//! client area. The plate sits at the window's top right in client coordinates: a move needs no
//! work at all, a monitor change is the window's own. Checked once the window is at rest (the
//! plate is what is under the lights and its pixels show there); otherwise, or when it can't be
//! made, the plate becomes an owned one for good.
//!
//! Owned (`GWLP_HWNDPARENT` = the window): Windows keeps the plate right above its window in
//! z-order, hides it while the window is minimized and takes it along to the window's virtual
//! desktop; no z-order code of ours. An owner in another process attaches the two threads' input
//! queues, so a plate never lives on the UI thread: a hung window can stall only its own plate's
//! thread, and the UI thread only ever posts to plates (never `SendMessage`). Each plate follows
//! its window through out-of-context WinEvent hooks scoped to that window's thread (location,
//! move/size, minimize, name, show / hide / destroy, cloak), delivered to the plate's own thread.
//! Nothing is injected, no process is opened, nothing runs while nothing happens.
//!
//! One mode for every window: the plate is a patch over the window's own caption buttons (top
//! right) holding the lights, shaped like the window's corner and coloured like its title bar
//! (read from the screen next to the buttons; the window itself is never changed). The buttons
//! come from `DWMWA_CAPTION_BUTTON_BOUNDS` for a native caption and from asking `WM_NCHITTEST`
//! along the top-right strip for a self-drawn one (browsers, Electron, WinUI, Explorer,
//! Terminal). The plate follows every move at once (no hiding during a drag) and is away only
//! for the minimize / maximize / snap animations.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::traffic::{self as t, Kind, Layout, Look};
use crate::system::winstyle;

#[cfg(aroot_dev)]
mod selftest;
#[cfg(aroot_dev)]
pub use selftest::self_test;

const CLASS: PCWSTR = w!("ArootTrafficLights");
/// Marks a window whose caption colours an older Aroot's title bar plate set: put back when a
/// plate starts on it and by `--restore-shell` (a window property: no process access). Plates no
/// longer set any colour.
const PROP: PCWSTR = w!("ArootTrafficTint");

/// UI thread -> plate: `Shared::want` changed.
const WM_PLATE_WANT: u32 = WM_APP + 1;
/// The plate's own WinEvent callback -> its window procedure (coalesced).
const WM_PLATE_EVENT: u32 = WM_APP + 2;
/// UI thread -> plate: go.
const WM_PLATE_QUIT: u32 = WM_APP + 3;
/// Liquid Glass's capture -> plate: the screen under the sample strip changed (translucent title
/// bars only, at most `liquid::WATCH_GAP_MS` apart).
const WM_PLATE_LIVE: u32 = WM_APP + 4;

/// After a minimize / restore / zoom / snap animation: place again (one shot).
const T_SETTLE: usize = 1;
/// The app repaints its title bar after an activation or theme change: read its colour again,
/// soon and once more a little later (one shots).
const T_SAMPLE: usize = 3;
const T_SAMPLE_LATE: usize = 4;
/// The live re-read's rate limit (see `liquid::Gate`).
const T_LIVE: usize = 5;
/// The window has been still for `REST_MS`: the deferred work (ask for the buttons again, read the
/// title bar, check a child plate). Nothing of that ever runs while the window moves.
const T_REST: usize = 6;
const REST_MS: u32 = 120;
/// A drag was handed to the window's move loop but the loop never started (the app ignored the
/// press): the plate takes the pointer again after this long.
const T_THROUGH: usize = 7;
const THROUGH_MS: u32 = 800;

const HT_CAPTION: isize = 2;

// ---------------------------------------------------------------- what the UI thread wants

/// What the UI thread wants of a plate (it posts `WM_PLATE_WANT` after a change).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Want {
    /// The window is the front window: coloured lights, primary title.
    pub active: bool,
    /// The app's light / dark (its DWM dark-mode flag, else Windows' app mode): the grey lights'
    /// shade until the title bar's colour is read.
    pub dark: bool,
    /// Away for now: game mode, Mission Control, a full-screen app, `--ui-hide`.
    pub suspended: bool,
    /// `--traffic-test`: the pointer over the lights.
    pub hover: bool,
}

/// Width, height, premultiplied pixels and screen position of a plate.
pub type Snapshot = (i32, i32, Vec<u32>, (i32, i32));

struct Shared {
    want: Mutex<Want>,
    /// The plate window (0 until the thread made it).
    hwnd: AtomicIsize,
    quit: AtomicBool,
    done: AtomicBool,
    /// A count of presents and moves, the last pixels and the patch (`--traffic-test`).
    snap: Mutex<(u32, Option<Snapshot>, Option<t::Patch>)>,
}

struct Handle {
    target: isize,
    kind: Kind,
    shared: Arc<Shared>,
}

impl Handle {
    fn post(&self, msg: u32) {
        let h = self.shared.hwnd.load(SeqCst);
        if h != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(h as *mut _)), msg, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn set(&self, w: Want) {
        let changed = match self.shared.want.lock() {
            Ok(mut g) if *g != w => {
                *g = w;
                true
            }
            _ => false,
        };
        if changed {
            self.post(WM_PLATE_WANT);
        }
    }

    fn quit(&self) {
        self.shared.quit.store(true, SeqCst);
        self.post(WM_PLATE_QUIT);
    }
}

thread_local! {
    /// The UI thread's plates (z-order of the last sync).
    static LIST: RefCell<Vec<Handle>> = const { RefCell::new(Vec::new()) };
}

/// Where a plate tells the UI thread that its window went: (window, message).
static NOTIFY: AtomicIsize = AtomicIsize::new(0);
static NOTIFY_MSG: AtomicU32 = AtomicU32::new(0);

/// `--traffic-test`: read the title bar from a capture of the (off-screen) window instead of
/// the screen.
#[cfg(aroot_dev)]
type Sampler = fn(HWND, RECT) -> Option<Vec<u32>>;
#[cfg(aroot_dev)]
static SAMPLER: Mutex<Option<Sampler>> = Mutex::new(None);

/// `--traffic-test`: 0 = child plates where they fit, 1 = owned plates only.
#[cfg(aroot_dev)]
static OWNED_ONLY: AtomicBool = AtomicBool::new(false);

pub fn set_notify(h: HWND, msg: u32) {
    NOTIFY.store(h.0 as isize, SeqCst);
    NOTIFY_MSG.store(msg, SeqCst);
}

fn notify_ui() {
    let (h, m) = (NOTIFY.load(SeqCst), NOTIFY_MSG.load(SeqCst));
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), m, WPARAM(0), LPARAM(0));
        }
    }
}

/// Exactly these windows have a plate now (z-order, top first; at most `MAX_PLATES`): new ones
/// get a thread, gone ones are told to go, the rest get the new `Want` (posted, never sent).
pub fn sync(want: &[(HWND, Kind, Want)]) {
    LIST.with(|l| {
        let Ok(mut l) = l.try_borrow_mut() else { return };
        let mut keep = Vec::with_capacity(l.len());
        for h in l.drain(..) {
            let wanted = want.iter().any(|w| w.0 .0 as isize == h.target && w.1 == h.kind);
            if wanted && !h.shared.done.load(SeqCst) {
                keep.push(h);
            } else {
                h.quit();
            }
        }
        *l = keep;
        for &(target, kind, w) in want {
            match l.iter().find(|h| h.target == target.0 as isize) {
                Some(h) => h.set(w),
                None if l.len() < t::MAX_PLATES => {
                    if let Some(h) = spawn(target, kind, w) {
                        l.push(h);
                    }
                }
                None => {}
            }
        }
    });
}

/// Every plate away (nothing is sent to any window now, a game may be in front).
pub fn suspend_all() {
    LIST.with(|l| {
        if let Ok(l) = l.try_borrow() {
            for h in l.iter() {
                let w = h.shared.want.lock().map(|g| *g).unwrap_or_default();
                h.set(Want { suspended: true, ..w });
            }
        }
    });
}

/// How many plates there are (`--traffic-test`).
#[cfg(aroot_dev)]
pub fn count() -> usize {
    LIST.with(|l| l.try_borrow().map(|l| l.len()).unwrap_or(0))
}

/// Every plate gone (turned off, quit). Waits a moment for the plates' threads; a stuck one is
/// left behind (its window is owned by a thread that will end with the process).
pub fn destroy_all() {
    let list: Vec<Handle> = LIST.with(|l| l.try_borrow_mut().map(|mut l| l.drain(..).collect()).unwrap_or_default());
    if list.is_empty() {
        return;
    }
    for h in &list {
        h.quit();
    }
    let start = std::time::Instant::now();
    while list.iter().any(|h| !h.shared.done.load(SeqCst)) && start.elapsed() < std::time::Duration::from_millis(300) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// `--restore-shell`: every window still marked by an older Aroot's plate gets its colours back.
pub fn restore_marked() -> usize {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let n = &mut *(lp.0 as *mut usize);
        if !GetPropW(h, PROP).is_invalid() {
            untint(h);
            *n += 1;
        }
        let _ = EnumChildWindows(Some(h), Some(child), lp);
        TRUE
    }
    unsafe extern "system" fn child(h: HWND, lp: LPARAM) -> BOOL {
        if !GetPropW(h, PROP_CAPTION).is_invalid() {
            show_caption(h, None);
            *(lp.0 as *mut usize) += 1;
        }
        TRUE
    }
    let mut n = 0usize;
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut n as *mut _ as isize));
    }
    n
}

/// One of the plates (class name, our process).
pub fn owns(h: HWND) -> bool {
    if h.is_invalid() {
        return false;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    if pid != unsafe { GetCurrentProcessId() } {
        return false;
    }
    let mut buf = [0u16; 32];
    let n = unsafe { GetClassNameW(h, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..n.min(buf.len())]) == "ArootTrafficLights"
}

fn spawn(target: HWND, kind: Kind, w: Want) -> Option<Handle> {
    let shared = Arc::new(Shared { want: Mutex::new(w), hwnd: AtomicIsize::new(0), quit: AtomicBool::new(false), done: AtomicBool::new(false), snap: Mutex::new((0, None, None)) });
    let sh = shared.clone();
    let raw = target.0 as isize;
    std::thread::Builder::new().name("aroot-plate".into()).stack_size(512 * 1024).spawn(move || run(HWND(raw as *mut _), kind, sh)).ok()?;
    Some(Handle { target: raw, kind, shared })
}

// ---------------------------------------------------------------- old caption colours

/// An older Aroot's title bar plate tinted this window's caption: its own colours back (Window
/// style's, else DWM's default).
fn untint(h: HWND) {
    if unsafe { IsWindow(Some(h)).as_bool() } {
        winstyle::set(h, winstyle::ATTR_CAPTION, winstyle::value_of(h, winstyle::ATTR_CAPTION));
        winstyle::set(h, winstyle::ATTR_TEXT, winstyle::value_of(h, winstyle::ATTR_TEXT));
        unsafe {
            let _ = RemovePropW(h, PROP);
        }
    }
}

/// Marks a WinUI 3 caption-button window whose drawing area we emptied (restored by its plate,
/// or by `--restore-shell` after a crash).
const PROP_CAPTION: PCWSTR = w!("ArootCaptionHidden");

/// A Windows App SDK (WinUI 3) window draws its - [] x in a child window of its own, which raises
/// itself above our plate and showed through it during drags (seen live, Apple Music). An empty
/// window region (plain user32, nothing injected) keeps it from being drawn or clicked while the
/// plate covers that spot; the app's buttons work again the moment the region is taken off.
/// Only while the plate shows (`me`, the plate, is kept in the mark): with the plate away the
/// app's own buttons are its only ones.
fn hide_caption(target: HWND, me: HWND) -> Option<HWND> {
    unsafe {
        // A hung window would block this thread in `SetWindowRgn`.
        if IsHungAppWindow(target).as_bool() {
            return None;
        }
        let c = FindWindowExW(Some(target), None, w!("ReunionWindowingCaptionControls"), None).ok().filter(|c| !c.is_invalid())?;
        let rgn = CreateRectRgn(0, 0, 0, 0);
        if SetWindowRgn(c, Some(rgn), true) == 0 {
            let _ = DeleteObject(rgn.into());
            return None;
        }
        let _ = SetPropW(c, PROP_CAPTION, Some(HANDLE(me.0)));
        Some(c)
    }
}

/// The caption buttons back. `owner` = only if that plate hid them last (an old plate going
/// must not undo a new one's); None = whoever did (`--restore-shell`).
fn show_caption(c: HWND, owner: Option<HWND>) {
    unsafe {
        if IsWindow(Some(c)).as_bool() && owner.is_none_or(|o| GetPropW(c, PROP_CAPTION).0 == o.0) {
            let _ = SetWindowRgn(c, None, true);
            let _ = RemovePropW(c, PROP_CAPTION);
        }
    }
}

// ---------------------------------------------------------------- the plate's thread

/// Hook events, as bits (coalesced into one `WM_PLATE_EVENT`).
const E_MOVE_START: u32 = 1;
const E_MOVE_END: u32 = 2;
const E_MIN_START: u32 = 4;
const E_MIN_END: u32 = 8;
const E_GONE: u32 = 16;
const E_LOC: u32 = 32;
const E_STATE: u32 = 128;

/// (frame width, frame height, zoomed, shown dpi × 1000 + monitor dpi): a move keeps the probe's answer.
type ProbeKey = (i32, i32, bool, u32);

/// What the pixels were drawn for: (size, feather, radius bits, lights' offset, look, body pixels).
type DrawKey = ((i32, i32), i32, u32, (i32, i32), Look, Vec<u32>);

struct Plate {
    hwnd: HWND,
    target: HWND,
    kind: Kind,
    sh: Arc<Shared>,
    want: Want,
    layout: Layout,
    look: Look,
    /// The patch now (screen px) and the visible frame it was placed on.
    patch: Option<t::Patch>,
    frame: RECT,
    drawn: Option<DrawKey>,
    px: Vec<u32>,
    shown: bool,
    /// Inside the window's own move / size loop.
    moving: bool,
    /// Away for an animation (minimize, maximize, snap) until `T_SETTLE`.
    settling: bool,
    zoomed: bool,
    arranged: bool,
    /// Self-drawn: the caption buttons relative to (frame right, frame top).
    probe: Option<(ProbeKey, Option<RECT>)>,
    /// The title bar's colour at the three sample rows (`traffic::sample_rows`) and at each row
    /// of the bottom margin, 0xRRGGBB.
    colours: [Option<u32>; 3],
    margin: Vec<Option<u32>>,
    /// The title bar's colour at each row above the lights (a thin top border line, e.g. Opera
    /// GX's, stays a line instead of being blended down into the patch).
    head: Vec<Option<u32>>,
    /// `colours` were read for the current patch; false = read them at the next placement.
    sampled: bool,
    /// The title bar is see-through (acrylic, a backdrop, or seen changing while the window
    /// didn't): the patch shows the strip's own pixels and follows the screen behind it.
    translucent: bool,
    /// The strip's pixels (width, height, 0xRRGGBB) the patch is tiled from (translucent only).
    texture: Option<(i32, i32, Vec<u32>)>,
    /// The last strip read: where, for which (active, dark), its pixels.
    last_strip: Option<(RECT, (bool, bool), Vec<u32>)>,
    /// Live reads in a row that found the strip unchanged (`live_gap`).
    same: u32,
    /// When the window last did something (a hook event, a new `Want`).
    last_event: std::time::Instant,
    /// The strip registered with Liquid Glass's capture.
    watched: Option<RECT>,
    /// The monitor dpi the plate was last placed at, and when it last changed.
    dpi: u32,
    rescaled: Option<std::time::Instant>,
    /// A child of its window (else owned), and its position in the window's client area.
    child: bool,
    cpos: Option<(i32, i32)>,
    /// The child was checked at rest (under the lights and showing).
    verified: bool,
    /// The last location change (the window is in motion until `REST_MS` after it).
    last_loc: std::time::Instant,
    /// The last buttons found (dpi they were found at, relative rect): used, scaled, while the
    /// window moves or rescales and when a probe in the middle of it finds nothing.
    last_rel: Option<(u32, RECT)>,
    /// The buttons in use are carried over (scaled): ask again at rest.
    stale: bool,
    /// The pointer is inside the patch / over the lights.
    inside: bool,
    hover: bool,
    /// A press on the patch beside the lights (screen px), held (captured) until it moves past
    /// the drag threshold or is let go.
    down: Option<POINT>,
    /// The press was handed to the window's own move loop: the plate is see-through to the
    /// pointer (`WS_EX_TRANSPARENT`) until that loop ends.
    through: bool,
    /// The window's move loop can't be started from here (`no_handoff`): the plate moves the
    /// window itself.
    self_move: bool,
    /// The plate is moving the window: the pointer's offset from the window's top left.
    drag: Option<POINT>,
    /// The WinUI 3 caption buttons hidden while the plate shows.
    caption: Option<HWND>,
}

thread_local! {
    static PLATE: RefCell<Option<Plate>> = const { RefCell::new(None) };
    static TARGET: Cell<isize> = const { Cell::new(0) };
    static ME: Cell<isize> = const { Cell::new(0) };
    static EVENTS: Cell<u32> = const { Cell::new(0) };
    static POSTED: Cell<bool> = const { Cell::new(false) };
    /// This thread's plate is a child of its window (raised again when the window's children
    /// change order: WinUI 3 caption buttons raise themselves above it).
    static IS_CHILD: Cell<bool> = const { Cell::new(false) };
    /// This thread's WinEvent hooks: none while the plate is suspended (game mode: nothing of
    /// ours wakes for a background window's moves).
    static HOOKS: RefCell<Vec<HWINEVENTHOOK>> = const { RefCell::new(Vec::new()) };
}

/// Hook the target's window events (out-of-context, that window's thread only, delivered to
/// this thread's queue), or unhook them.
fn set_hooks(target: HWND, on: bool) {
    HOOKS.with(|c| {
        let mut hooks = c.borrow_mut();
        if !on {
            for h in hooks.drain(..) {
                if !h.is_invalid() {
                    unsafe {
                        let _ = UnhookWinEvent(h);
                    }
                }
            }
            return;
        }
        if !hooks.is_empty() {
            return;
        }
        let mut pid = 0u32;
        let tid = unsafe { GetWindowThreadProcessId(target, Some(&mut pid)) };
        if pid == 0 || tid == 0 {
            return;
        }
        let ranges = [
            (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_REORDER),
            (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ];
        *hooks = ranges.iter().map(|&(a, b)| unsafe { SetWinEventHook(a, b, None, Some(on_event), pid, tid, WINEVENT_OUTOFCONTEXT) }).collect();
    });
}

fn with<R>(f: impl FnOnce(&mut Plate) -> R) -> Option<R> {
    PLATE.with(|c| match c.try_borrow_mut() {
        Ok(mut o) => o.as_mut().map(f),
        Err(_) => None,
    })
}

fn run(target: HWND, kind: Kind, sh: Arc<Shared>) {
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // A child of a window whose title bar is client area (same dpi awareness as this thread:
        // per-monitor v2); else, or when Windows refuses (another integrity level), owned.
        let as_child = kind == Kind::SelfDrawn && child_fits(target);
        // An always-on-top window's owned plate is always on top too (else it stays below it).
        let topmost = GetWindowLongW(target, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
        let made = if as_child { create(Some(target), false).ok().map(|h| (h, true)) } else { None };
        let Some((hwnd, child)) = made.or_else(|| create(None, topmost).ok().map(|h| (h, false))) else {
            sh.done.store(true, SeqCst);
            return;
        };
        if child {
            // Above the window's own children (its title bar's input windows).
            let _ = SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        } else {
            // Owned by its window: right above it in z-order, minimized and moved between
            // desktops with it. (Attaches the two input queues: why this runs on a thread of its
            // own; a child does the same.)
            SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, target.0 as isize);
        }
        if crate::util::debug() {
            crate::util::log(&format!("traffic: {:?} plate {}", target.0, if child { "child" } else { "owned" }));
        }
        TARGET.with(|c| c.set(target.0 as isize));
        ME.with(|c| c.set(hwnd.0 as isize));
        IS_CHILD.with(|c| c.set(child));
        sh.hwnd.store(hwnd.0 as isize, SeqCst);
        // An older Aroot tinted this window's caption: its own colours back.
        if !GetPropW(target, PROP).is_invalid() {
            untint(target);
        }
        let want = sh.want.lock().map(|g| *g).unwrap_or_default();
        set_hooks(target, !want.suspended);
        PLATE.with(|c| {
            *c.borrow_mut() = Some(Plate {
                hwnd,
                target,
                kind,
                sh: sh.clone(),
                want,
                layout: t::layout(1.0),
                look: Look { active: want.active, dark: want.dark, ..Look::default() },
                patch: None,
                frame: RECT::default(),
                drawn: None,
                px: Vec::new(),
                shown: false,
                moving: false,
                settling: false,
                zoomed: IsZoomed(target).as_bool(),
                arranged: IsWindowArranged(target).as_bool(),
                probe: None,
                colours: [None; 3],
                margin: Vec::new(),
                head: Vec::new(),
                sampled: false,
                translucent: translucent_hint(target),
                texture: None,
                last_strip: None,
                same: 0,
                last_event: std::time::Instant::now(),
                watched: None,
                dpi: 0,
                rescaled: None,
                child,
                cpos: None,
                verified: false,
                last_loc: std::time::Instant::now() - std::time::Duration::from_secs(1),
                last_rel: None,
                stale: false,
                inside: false,
                hover: false,
                down: None,
                through: false,
                self_move: no_handoff(target),
                drag: None,
                caption: None,
            })
        });
        if !sh.quit.load(SeqCst) {
            update();
            // The first rest right away: a child plate is checked (shown and under the lights)
            // even when its window never moves; else a covered one (Opera GX: its composition
            // layer draws over child windows) took clicks unseen, with the app's own buttons
            // showing, until the window was first moved (seen after a restart).
            with(|p| at_rest_later(p));
            let mut msg = MSG::default();
            while !sh.quit.load(SeqCst) && GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        set_hooks(target, false);
        crate::ui::liquid::watch(hwnd, None, 0);
        if let Some(c) = PLATE.with(|c| c.try_borrow_mut().ok().and_then(|mut o| o.take())).and_then(|p| p.caption) {
            show_caption(c, Some(hwnd));
        }
        // Nothing posts to the handle once the window is gone (its value can be reused).
        sh.hwnd.store(0, SeqCst);
        let _ = DestroyWindow(hwnd);
        sh.done.store(true, SeqCst);
    }
}

/// A child plate fits `h`: per-monitor v2 (as the plate's thread) and its title bar is client
/// area (the client area starts at the visible frame's top and reaches its right edge).
/// Windows Terminal (known by its drag bar window). Its move loop can't be driven from the
/// plate: a posted `SC_MOVE` only takes the capture, a sent one runs the loop but the window
/// doesn't follow the pointer (with or without waiting; measured on our own Terminal windows,
/// while a drag from its own title bar follows 1:1). So the plate moves it itself.
fn no_handoff(h: HWND) -> bool {
    unsafe { FindWindowExW(Some(h), None, w!("DRAG_BAR_WINDOW_CLASS"), None).is_ok_and(|c| !c.is_invalid()) }
}

fn child_fits(h: HWND) -> bool {
    #[cfg(aroot_dev)]
    {
        if OWNED_ONLY.load(SeqCst) {
            return false;
        }
    }
    unsafe {
        if !AreDpiAwarenessContextsEqual(GetWindowDpiAwarenessContext(h), DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).as_bool() {
            return false;
        }
        // Windows Terminal: its composition layer is drawn above child windows (a child plate
        // takes clicks but can't be seen; seen live).
        if no_handoff(h) {
            return false;
        }
        let Some(f) = frame_rect(h) else { return false };
        let mut o = POINT::default();
        let mut rc = RECT::default();
        if !ClientToScreen(h, &mut o).as_bool() || GetClientRect(h, &mut rc).is_err() {
            return false;
        }
        if crate::util::debug() {
            crate::util::log(&format!("traffic: {:?} client at {o:?} {rc:?}, frame {f:?}", h.0));
        }
        o.y <= f.top + 1 && o.x + rc.right >= f.right - 2
    }
}

/// The plate window: a layered child of `parent`, or a layered popup (owned afterwards).
unsafe fn create(parent: Option<HWND>, topmost: bool) -> Result<HWND> {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    // Double-clicks on the patch's title bar part zoom the window.
    crate::ui::window::class(CLASS, CS_DBLCLKS, Some(wndproc));
    match parent {
        // Layered child (Windows 8+, the manifest says so): no WM_PARENTNOTIFY to the app.
        Some(p) => CreateWindowExW(WS_EX_LAYERED | WS_EX_NOPARENTNOTIFY | WS_EX_NOACTIVATE, CLASS, w!("aroot traffic lights"), WS_CHILD | WS_CLIPSIBLINGS, 0, 0, 1, 1, Some(p), None, Some(hinst.into()), None),
        // Layered (per-pixel alpha), never activated, not in Alt+Tab, not topmost.
        None => CreateWindowExW(WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | if topmost { WS_EX_TOPMOST } else { WINDOW_EX_STYLE(0) }, CLASS, w!("aroot traffic lights"), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None),
    }
}

/// The child plate didn't hold (something of the app is above it, or it doesn't show): an
/// owned plate from now on (the same window, made top-level and owned).
fn to_owned(p: &mut Plate) {
    if !p.child {
        return;
    }
    if crate::util::debug() {
        crate::util::log(&format!("traffic: {:?} child plate covered: owned from now on", p.target.0));
    }
    hide(p);
    p.child = false;
    IS_CHILD.with(|c| c.set(false));
    p.cpos = None;
    p.drawn = None;
    unsafe {
        // An always-on-top window's owned plate is always on top too (as in `run`).
        let topmost = if GetWindowLongW(p.target, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 { WS_EX_TOPMOST } else { WINDOW_EX_STYLE(0) };
        SetWindowLongW(p.hwnd, GWL_STYLE, WS_POPUP.0 as i32);
        SetWindowLongW(p.hwnd, GWL_EXSTYLE, (WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | topmost).0 as i32);
        let _ = SetParent(p.hwnd, None);
        SetWindowLongPtrW(p.hwnd, GWLP_HWNDPARENT, p.target.0 as isize);
        let _ = SetWindowPos(p.hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
    update_plate(p);
}

unsafe extern "system" fn on_event(_h: HWINEVENTHOOK, ev: u32, hwnd: HWND, obj: i32, child: i32, _thread: u32, _time: u32) {
    if IS_CHILD.with(|c| c.get()) && (ev == EVENT_OBJECT_REORDER || (ev == EVENT_OBJECT_SHOW && obj == OBJID_WINDOW.0)) {
        // One of the window's own children came up or the order changed (a WinUI 3 window's
        // caption buttons raise themselves): ours on top again, at once, nothing else.
        let me = HWND(ME.with(|c| c.get()) as *mut _);
        let target = TARGET.with(|c| c.get());
        if hwnd != me && (hwnd.0 as isize == target || GetParent(hwnd).is_ok_and(|p| p.0 as isize == target)) && GetWindow(target_hwnd(target), GW_CHILD).is_ok_and(|top| top != me) {
            let _ = SetWindowPos(me, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOSENDCHANGING);
        }
        if ev == EVENT_OBJECT_REORDER {
            return;
        }
    }
    if obj != OBJID_WINDOW.0 || child != 0 || hwnd.0 as isize != TARGET.with(|c| c.get()) {
        return;
    }
    let bit = match ev {
        EVENT_SYSTEM_MOVESIZESTART => E_MOVE_START,
        EVENT_SYSTEM_MOVESIZEEND => E_MOVE_END,
        EVENT_SYSTEM_MINIMIZESTART => E_MIN_START,
        EVENT_SYSTEM_MINIMIZEEND => E_MIN_END,
        EVENT_OBJECT_DESTROY => E_GONE,
        EVENT_OBJECT_LOCATIONCHANGE => E_LOC,
        EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE | EVENT_OBJECT_CLOAKED | EVENT_OBJECT_UNCLOAKED => E_STATE,
        _ => return,
    };
    EVENTS.with(|c| c.set(c.get() | bit));
    if !POSTED.with(|c| c.replace(true)) {
        let _ = PostMessageW(Some(HWND(ME.with(|c| c.get()) as *mut _)), WM_PLATE_EVENT, WPARAM(0), LPARAM(0));
    }
}

fn target_hwnd(t: isize) -> HWND {
    HWND(t as *mut _)
}

fn hide(p: &mut Plate) {
    p.inside = false;
    p.hover = false;
    p.look.hover = false;
    p.look.pressed = None;
    p.down = None;
    if p.watched.take().is_some() {
        crate::ui::liquid::watch(p.hwnd, None, 0);
    }
    if p.shown {
        p.shown = false;
        unsafe {
            let _ = ShowWindow(p.hwnd, SW_HIDE);
        }
    }
}

/// The app's own caption buttons back (the plate is away for a while).
fn release_caption(p: &mut Plate) {
    if let Some(c) = p.caption.take() {
        show_caption(c, Some(p.hwnd));
    }
}

/// Away for the window's animation (minimize, maximize, snap), placed again and its title bar
/// read again once it is over.
fn settle(p: &mut Plate, ms: u32) {
    hide(p);
    p.settling = true;
    p.sampled = false;
    p.probe = None;
    unsafe { SetTimer(Some(p.hwnd), T_SETTLE, ms, None) };
}

/// Read the title bar again: now, and once more after `late` ms (the app may still repaint).
fn resample(p: &mut Plate, soon: u32, late: u32) {
    unsafe {
        SetTimer(Some(p.hwnd), T_SAMPLE, soon.max(1), None);
        SetTimer(Some(p.hwnd), T_SAMPLE_LATE, late.max(soon + 1), None);
    }
}

/// The window moved within the last `REST_MS` or is inside its move / size loop: nothing but
/// placing the plate now (no probe, no screen read: the screen still shows the last frame).
fn in_motion(p: &Plate) -> bool {
    p.moving || p.last_loc.elapsed() < std::time::Duration::from_millis(REST_MS as u64)
}

/// Do the deferred work once the window has been still for `REST_MS` (re-armed by every move).
fn at_rest_later(p: &Plate) {
    unsafe { SetTimer(Some(p.hwnd), T_REST, REST_MS, None) };
}

fn on_events(p: &mut Plate, ev: u32) {
    p.last_event = std::time::Instant::now();
    if ev & E_MOVE_START != 0 {
        // The plate keeps following: Windows' buttons never show during a drag.
        p.moving = true;
    }
    if ev & E_MIN_START != 0 && !p.child {
        hide(p);
    }
    if ev & E_MIN_END != 0 && !p.child {
        // Restored: once the restore animation is over. (A child plate is part of its window:
        // DWM animates it along.)
        settle(p, 260);
        return;
    }
    if ev & E_MOVE_END != 0 {
        p.moving = false;
        // A drag from the patch is over: the lights take the pointer again.
        pass_through(p, false);
        // Sized: the buttons may have moved inside a self-drawn title bar; the app paints its
        // title bar for the new size a moment later. Both at rest.
        p.stale = true;
        p.sampled = false;
        at_rest_later(p);
    }
    if ev & E_LOC != 0 {
        p.last_loc = std::time::Instant::now();
        at_rest_later(p);
    }
    if ev & E_LOC != 0 && !p.settling {
        let (z, a) = unsafe { (IsZoomed(p.target).as_bool(), IsWindowArranged(p.target).as_bool()) };
        let f = frame_rect(p.target);
        // Onto a monitor of another scale (dragged, Win+Shift+arrow): the window rescales itself
        // there. Not an animation: the plate stays, its buttons are scaled from the last ones
        // found and asked for again once the window is at rest (title bar read again then too).
        let md = f.map(|f| shown_dpi(p.target, &f)).unwrap_or(p.dpi);
        if p.dpi != 0 && md != p.dpi {
            p.dpi = md;
            p.stale = true;
            p.sampled = false;
            p.rescaled = Some(std::time::Instant::now());
        }
        // (The app's own resize for the new scale may come a moment after the move.)
        let rescaling = p.rescaled.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(600));
        // A big jump in size outside a drag: a snap (Win+arrow, a snap layout) animating there.
        let jump = p.shown && !p.moving && !rescaling && f.is_some_and(|f| ((f.right - f.left) - (p.frame.right - p.frame.left)).abs() > 32 || ((f.bottom - f.top) - (p.frame.bottom - p.frame.top)).abs() > 32);
        if z != p.zoomed || a != p.arranged || jump {
            p.zoomed = z;
            p.arranged = a;
            p.stale = true;
            p.sampled = false;
            // Maximize / restore / snap by a command: DWM animates the window there; an owned
            // plate is away for the animation (it would sit at the end while the window is still
            // on its way). Dragged out of maximized / snapped, or a child plate (animated along
            // with its window): it just follows.
            if !p.moving && !p.child {
                settle(p, 240);
                return;
            }
        }
    }
    if p.settling {
        return;
    }
    update_plate(p);
}

/// The window is at rest: ask for its buttons again if they were carried over, read its title
/// bar if asked, and check a child plate (once per rest after a change).
fn rest(p: &mut Plate) {
    if p.moving || p.settling {
        return;
    }
    // Moved since it was last placed (its location events not delivered yet: a timer can come
    // first): still in motion, not at rest.
    if p.shown && frame_rect(p.target).is_some_and(|f| f != p.frame) {
        p.last_loc = std::time::Instant::now();
        update_plate(p);
        at_rest_later(p);
        return;
    }
    if p.stale {
        p.probe = None;
        p.stale = false;
    }
    let was = p.patch;
    update_plate(p);
    if p.child && p.shown && (!p.verified || p.patch != was) {
        check_child(p);
    }
}

/// A child plate holds where the lights are what the pointer reaches (raised above the app's own
/// title bar windows first) and its pixels are what the screen shows there (a DirectComposition
/// layer of the app's own can cover child windows). Else: owned from now on.
fn check_child(p: &mut Plate) {
    #[cfg(aroot_dev)]
    {
        if SAMPLER.lock().is_ok_and(|g| g.is_some()) {
            p.verified = true;
            return;
        }
    }
    let Some(patch) = p.patch else { return };
    unsafe {
        let _ = SetWindowPos(p.hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOSENDCHANGING);
    }
    let l = p.layout;
    let c = POINT { x: patch.rect.left + patch.lights.0 + l.cx[0] as i32, y: patch.rect.top + patch.lights.1 + l.cy as i32 };
    // Off every monitor or under another window: nothing to tell now (checked at the next rest).
    let top = unsafe { WindowFromPoint(c) };
    if unsafe { MonitorFromPoint(c, MONITOR_DEFAULTTONULL).is_invalid() } || top.is_invalid() || unsafe { GetAncestor(top, GA_ROOT) } != p.target {
        return;
    }
    if top != p.hwnd {
        to_owned(p);
        return;
    }
    // The lights' own pixels (where they differ from the patch body) against the screen.
    let w = patch.rect.right - patch.rect.left;
    let body = p.colours[1].or(p.colours[0]).unwrap_or(t::fallback_colour(p.want.dark));
    let r = RECT { left: patch.rect.left + patch.lights.0, top: patch.rect.top + patch.lights.1, right: patch.rect.left + patch.lights.0 + l.w, bottom: patch.rect.top + patch.lights.1 + l.h };
    let Some(screen) = grab(p.target, r) else { return };
    let (mut n, mut same) = (0, 0);
    for y in (0..l.h).step_by(2) {
        for x in (0..l.w).step_by(2) {
            let i = ((patch.lights.1 + y) * w + patch.lights.0 + x) as usize;
            let Some(&ours) = p.px.get(i) else { continue };
            // 12, not more: inactive (grey) lights on a dark title bar differ from it by only ~40,
            // and those are exactly the pixels that tell a covered child (Terminal's composition
            // layer draws over child windows) from a visible one.
            if ours >> 24 != 0xFF || diff(ours & 0xFF_FFFF, body) < 12 {
                continue;
            }
            n += 1;
            if screen.get((y * l.w + x) as usize).is_some_and(|&s| diff(s, ours & 0xFF_FFFF) <= 24) {
                same += 1;
            }
        }
    }
    if n >= 8 && same * 10 < n * 7 {
        to_owned(p);
        return;
    }
    // The whole patch too: an app can draw its own caption glyphs above child windows (WinUI 3
    // apps such as Apple Music: - [] x showed through the lights; seen live), which the lights'
    // pixels alone barely notice. Any visible difference in a few % of the patch: owned.
    let h = patch.rect.bottom - patch.rect.top;
    if let Some(all) = grab(p.target, patch.rect) {
        let (mut m, mut bad) = (0, 0);
        for y in (0..h).step_by(2) {
            for x in (patch.feather..w).step_by(2) {
                let i = (y * w + x) as usize;
                let Some(&ours) = p.px.get(i) else { continue };
                if ours >> 24 != 0xFF {
                    continue;
                }
                m += 1;
                if all.get(i).is_some_and(|&s| diff(s, ours & 0xFF_FFFF) > 40) {
                    bad += 1;
                }
            }
        }
        if m >= 32 && bad * 100 > m * 2 {
            to_owned(p);
            return;
        }
    }
    p.verified = n >= 8;
}

/// Largest channel difference between two colours.
fn diff(a: u32, b: u32) -> i32 {
    (0..3).map(|i| (((a >> (8 * i)) & 0xFF) as i32 - ((b >> (8 * i)) & 0xFF) as i32).abs()).max().unwrap_or(0)
}

fn update() {
    with(update_plate);
}

/// Covers its monitor (full screen): never a plate. A maximized window with a caption is an
/// ordinary window (it overhangs its monitor by its resize borders); a maximized frameless one
/// counts only when it reaches the edges exactly (the game rule, on its own monitor).
fn fills_monitor(h: HWND) -> bool {
    use crate::system::fullscreen as fs;
    fs::geometry(h).is_some_and(|g| fs::fills(&g, &g.monitor))
}

fn frame_rect(h: HWND) -> Option<RECT> {
    unsafe {
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).ok()?;
        let _ = DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32);
        (r.right > r.left && r.bottom > r.top).then_some(r)
    }
}

/// The effective dpi of the monitor `r` (screen px) is mostly on.
fn monitor_dpi(r: &RECT) -> u32 {
    let (mut dx, mut dy) = (0u32, 0u32);
    unsafe {
        let m = MonitorFromRect(r, MONITOR_DEFAULTTONEAREST);
        if GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_err() {
            dx = 0;
        }
    }
    dx.max(96)
}

/// The scale the window's title bar shows at on the screen (dpi): a per-monitor aware window
/// draws at its own dpi (which follows its monitor once the app has rescaled); a dpi-unaware or
/// system-aware one is stretched by DWM to its monitor's.
fn shown_dpi(h: HWND, frame: &RECT) -> u32 {
    unsafe {
        let ctx = GetWindowDpiAwarenessContext(h);
        if GetAwarenessFromDpiAwarenessContext(ctx) == DPI_AWARENESS_PER_MONITOR_AWARE {
            let d = GetDpiForWindow(h);
            if d >= 96 {
                return d;
            }
        }
    }
    monitor_dpi(frame)
}

/// Where the patch goes now (and the layout and frame it was placed for); None = no plate.
/// The lights are sized for the scale the window shows at (`shown_dpi`).
fn geometry(p: &mut Plate) -> Option<(t::Patch, Layout, RECT)> {
    let h = p.target;
    let frame = frame_rect(h)?;
    let dpi = shown_dpi(h, &frame);
    let wdpi = monitor_dpi(&frame);
    let l = t::layout(dpi as f32 / 96.0);
    let zoomed = unsafe { IsZoomed(h).as_bool() };
    let arranged = unsafe { IsWindowArranged(h).as_bool() };
    // DWM's caption button bounds, unless they don't fit this monitor's scale (a scaled window's
    // own coordinates): then asked like a self-drawn title bar.
    let native = match p.kind {
        Kind::Native => t::button_bounds(h).filter(|g| t::plausible_group(g, l.scale) && g.right <= frame.right + 2 && g.top >= frame.top - 2),
        Kind::SelfDrawn => None,
    };
    let group = match native {
        Some(g) => g,
        None => {
            let key = (frame.right - frame.left, frame.bottom - frame.top, zoomed, dpi * 1000 + wdpi);
            // The last buttons found, scaled to this dpi (they sit at the right edge, sized in pt).
            let carried = p.last_rel.map(|(d, r)| {
                let k = |v: i32| (v as f32 * dpi as f32 / d.max(1) as f32).round() as i32;
                RECT { left: k(r.left), top: k(r.top), right: k(r.right), bottom: k(r.bottom) }
            });
            let rel = match p.probe {
                Some((k, b)) if k == key => b.or(if p.stale { carried } else { None }),
                // Moving or rescaling: never asked per frame (the app may not have laid itself out
                // for the new scale yet); asked again at rest.
                _ if carried.is_some() && in_motion(p) => {
                    p.stale = true;
                    carried
                }
                // Never found and in motion (a live resize of a window that answers HTCLIENT
                // everywhere): not asked per frame either, only at rest.
                _ if in_motion(p) => {
                    p.stale = true;
                    None
                }
                _ => {
                    let b = probe_buttons(p, &frame, l.scale);
                    if crate::util::debug() {
                        crate::util::log(&format!("traffic: {:?} buttons {b:?}", h.0));
                    }
                    let rel = b.map(|g| RECT { left: g.left - frame.right, top: g.top - frame.top, right: g.right - frame.right, bottom: g.bottom - frame.top });
                    p.probe = Some((key, rel));
                    match rel {
                        Some(r) => {
                            p.last_rel = Some((dpi, r));
                            p.stale = false;
                            Some(r)
                        }
                        // Not found right after a rescale (the app is still laying itself out):
                        // the last ones, scaled, and asked again at rest; found missing at rest
                        // twice in a row: no plate.
                        None if p.rescaled.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(1500)) && carried.is_some() => {
                            p.stale = true;
                            carried
                        }
                        None => None,
                    }
                }
            }?;
            RECT { left: frame.right + rel.left, top: frame.top + rel.top, right: frame.right + rel.right, bottom: frame.top + rel.bottom }
        }
    };
    if !t::plausible_group(&group, l.scale) {
        return None;
    }
    let shape = t::shape(l.scale, winstyle::get(h, winstyle::ATTR_CORNER), zoomed, arranged);
    let patch = t::patch(&frame, &group, &l, shape)?;
    Some((patch, l, frame))
}

/// The caption buttons of a self-drawn title bar (screen px): asked along the top-right strip,
/// then each edge narrowed down. `WM_NCHITTEST` only, 50 ms at most each, never to a hung window.
fn probe_buttons(p: &Plate, frame: &RECT, scale: f32) -> Option<RECT> {
    let h = p.target;
    // A child plate is one of the window's children: passed over while asking (hit-testing only).
    let ex = unsafe { GetWindowLongW(p.hwnd, GWL_EXSTYLE) };
    if p.child {
        unsafe { SetWindowLongW(p.hwnd, GWL_EXSTYLE, ex | WS_EX_TRANSPARENT.0 as i32) };
    }
    let r = probe_inner(h, frame, scale);
    if p.child {
        unsafe { SetWindowLongW(p.hwnd, GWL_EXSTYLE, ex) };
    }
    r
}

fn probe_inner(h: HWND, frame: &RECT, scale: f32) -> Option<RECT> {
    let code = |x: i32, y: i32| -> Option<isize> {
        let p = POINT { x, y };
        let child = t::hit_child(h, p);
        let mut c = *t::probe(child, &[p]).first()?;
        if child != h && !t::is_button_code(c) {
            // The child let it through (HTTRANSPARENT / HTCLIENT): the top-level window decides.
            c = *t::probe(h, &[p]).first()?;
        }
        (c != -1).then_some(c)
    };
    let is_in = |x: i32, y: i32| code(x, y).map(t::is_button_code);
    let y = frame.top + (10.0 * scale).round() as i32;
    let xs = t::strip_xs(frame, scale);
    let mut scan = Vec::with_capacity(xs.len());
    let (mut seen, mut miss) = (false, 0);
    for &x in &xs {
        let c = code(x, y)?;
        scan.push((x, c));
        if t::is_button_code(c) {
            seen = true;
            miss = 0;
        } else if seen {
            miss += 1;
            if miss > 1 {
                break;
            }
        }
    }
    let (lx, rx) = t::button_span(&scan)?;
    let step = if xs.len() > 1 { xs[0] - xs[1] } else { 4 };
    let left = t::bisect(lx, lx - step, |x| is_in(x, y));
    let right = t::bisect(rx, (rx + step).min(frame.right), |x| is_in(x, y));
    // Vertically, inside the close button.
    let cx = right - (6.0 * scale).round() as i32;
    let top = t::bisect(y, frame.top - 1, |yy| is_in(cx, yy));
    let bottom = t::bisect(y, y + (64.0 * scale).round() as i32, |yy| is_in(cx, yy));
    let g = RECT { left, top, right: right + 1, bottom: bottom + 1 };
    t::plausible_group(&g, scale).then_some(g)
}

/// Screen pixels of `r` (0xRRGGBB, rows top to bottom): a few pixels of the screen DC, no
/// access to the app. None off every monitor.
fn grab(target: HWND, r: RECT) -> Option<Vec<u32>> {
    #[cfg(aroot_dev)]
    {
        let f = SAMPLER.lock().ok().and_then(|g| *g);
        if let Some(f) = f {
            return f(target, r);
        }
    }
    let _ = target;
    screen_px(r, SRCCOPY)
}

/// Screen pixels of `r` (0xRRGGBB). `SRCCOPY` alone leaves top-level layered windows out (our
/// owned plates: never read back as the title bar); `CAPTUREBLT` takes them in (the motion test).
fn screen_px(r: RECT, rop: ROP_CODE) -> Option<Vec<u32>> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return None;
    }
    unsafe {
        let screen = GetDC(None);
        let mdc = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let mut out = None;
        if let Ok(bmp) = CreateDIBSection(Some(mdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(mdc, bmp.into());
            if BitBlt(mdc, 0, 0, w, h, Some(screen), r.left, r.top, rop).is_ok() {
                let px = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize);
                out = Some(px.iter().map(|p| p & 0xFF_FFFF).collect());
            }
            SelectObject(mdc, old);
            let _ = DeleteObject(bmp.into());
        }
        let _ = DeleteDC(mdc);
        ReleaseDC(None, screen);
        out
    }
}

/// Is the screen at `pt` the window's own (on a monitor, no other window in front of it there)?
fn shows_target(target: HWND, pt: POINT) -> bool {
    #[cfg(aroot_dev)]
    {
        if SAMPLER.lock().is_ok_and(|g| g.is_some()) {
            return true;
        }
    }
    unsafe {
        if MonitorFromPoint(pt, MONITOR_DEFAULTTONULL).is_invalid() {
            return false;
        }
        let w = WindowFromPoint(pt);
        !w.is_invalid() && GetAncestor(w, GA_ROOT) == target
    }
}

/// The title bar's colour at each sample row, read from a short run of screen pixels just left
/// of the patch. A row whose run isn't the window's own on the screen keeps what it had.
/// The strip of title bar just left of the patch the plate reads (screen px): 12 pt wide, 2 pt
/// away from the patch, as tall as the patch.
fn strip_rect(patch: &t::Patch, l: &Layout) -> RECT {
    let run = ((12.0 * l.scale).round() as i32).max(8);
    let x1 = patch.rect.left - ((2.0 * l.scale).round() as i32).max(1);
    RECT { left: x1 - run, top: patch.rect.top, right: x1, bottom: patch.rect.bottom }
}

/// The title bar's own hint that it is see-through: Windows Terminal, or a DWM acrylic backdrop.
/// Mica (2) and tabbed Mica (4) don't count: they are tinted once from the wallpaper and don't
/// show what moves behind the window (the row colours carry them), and Chromium browsers set
/// Mica but paint their title bar opaque over it (Opera GX: its title bar was tiled from the
/// strip, search button and all; seen live). Window class and a DWM attribute: nothing is sent
/// to the window.
fn translucent_hint(h: HWND) -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut buf) }.max(0) as usize;
    if t::translucent_class(&String::from_utf16_lossy(&buf[..n.min(buf.len())])) {
        return true;
    }
    let mut v = 0u32;
    // DWMWA_SYSTEMBACKDROP_TYPE: 2 Mica, 3 acrylic, 4 tabbed.
    unsafe { DwmGetWindowAttribute(h, DWMWINDOWATTRIBUTE(38), &mut v as *mut _ as *mut _, 4) }.is_ok() && v == 3
}

fn sample(p: &mut Plate, patch: &t::Patch, l: &Layout) {
    let rows = t::sample_rows(patch, l);
    let h = patch.rect.bottom - patch.rect.top;
    let strip = strip_rect(patch, l);
    let (x0, x1, y0) = (strip.left, strip.right, strip.top);
    let run = x1 - x0;
    let Some(px) = grab(p.target, strip) else { return };
    let shows = |y: i32| shows_target(p.target, POINT { x: x0, y }) && shows_target(p.target, POINT { x: x1 - 1, y });
    let read = |y: i32| -> Option<u32> {
        if !shows(y) {
            return None;
        }
        let i = ((y - y0) * run) as usize;
        px.get(i..i + run as usize).and_then(t::pick_colour)
    };
    // Seen changing while the window did nothing (a quiet moment, same place, same state): the
    // screen behind it shows through.
    let state = (p.want.active, p.want.dark);
    // Not while the pointer is over the title bar: what changes then is the app's own hover
    // state (Opera GX's search button sits right in the strip; its highlight made the plate
    // see-through for good, and the patch was tiled from the button: red streaks; seen live).
    let pointer_near = unsafe {
        let mut c = POINT::default();
        let pad = (24.0 * l.scale).round() as i32;
        GetCursorPos(&mut c).is_ok() && frame_rect(p.target).is_some_and(|f| c.x >= f.left && c.x < f.right && c.y >= f.top && c.y < strip.bottom + pad)
    };
    if !p.translucent && !pointer_near {
        if let Some((r, s, old)) = &p.last_strip {
            if *r == strip && *s == state && p.last_event.elapsed() > std::time::Duration::from_millis(400) && t::strip_changed(old, &px) {
                p.translucent = true;
                if crate::util::debug() {
                    crate::util::log(&format!("traffic: {:?} title bar changes by itself: translucent", p.target.0));
                }
            }
        }
    }
    // See-through: the patch is tiled from these very pixels (where the strip is all the
    // window's own on the screen; else the row colours below).
    p.texture = (p.translucent && shows(strip.top) && shows(strip.bottom - 1)).then(|| (run, h, px.clone()));
    // A read with the pointer near is no reference for the next one either.
    p.last_strip = (!pointer_near).then(|| (strip, state, px.clone()));
    for (k, &r) in rows.iter().enumerate() {
        if let Some(c) = read(patch.rect.top + r) {
            p.colours[k] = Some(c);
        }
    }
    let n = (h - patch.below).max(0) as usize;
    p.margin.resize(n, None);
    for (k, m) in p.margin.iter_mut().enumerate() {
        if let Some(c) = read(patch.rect.top + patch.below + k as i32) {
            *m = Some(c);
        }
    }
    // Above the lights, row by row (the run there is plain title bar on every app seen).
    let n = patch.lights.1.clamp(0, h) as usize;
    p.head.resize(n, None);
    for (k, m) in p.head.iter_mut().enumerate() {
        if let Some(c) = read(patch.rect.top + k as i32) {
            *m = Some(c);
        }
    }
    if crate::util::debug() {
        crate::util::log(&format!("traffic: {:?} title bar {:06X?}", p.target.0, p.colours));
    }
}

/// Put the plate where its window is now, with the look it should have, or away. Pixels are
/// drawn again only when something they show changed; a move only moves the window.
fn update_plate(p: &mut Plate) {
    let h = p.target;
    let alive = unsafe { IsWindow(Some(h)).as_bool() };
    // Away for a moment (the window's animation, minimized, hidden, another desktop): nobody
    // sees its caption buttons meanwhile, they stay as they are.
    let brief = alive && (p.settling || unsafe { !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() } || crate::system::sysinfo::is_cloaked(h));
    let away = !alive || p.want.suspended || brief || fills_monitor(h);
    let Some((patch, layout, frame)) = (if away { None } else { geometry(p) }) else {
        hide(p);
        // Away for good or for a while (game mode, a full-screen app, no buttons found, too
        // narrow): the app's own buttons are its only ones then.
        if !brief {
            release_caption(p);
        }
        return;
    };
    let size = (patch.rect.right - patch.rect.left, patch.rect.bottom - patch.rect.top);
    if p.patch.is_some_and(|q| (q.rect.right - q.rect.left, q.rect.bottom - q.rect.top, q.lights, q.below) != (size.0, size.1, patch.lights, patch.below)) {
        p.sampled = false;
    }
    // The screen is read only at rest: in motion it still shows the window's last frame (and the
    // strip there may be anything); the colours read before are kept meanwhile.
    if !p.sampled && (!in_motion(p) || p.drawn.is_none()) {
        sample(p, &patch, &layout);
        p.sampled = true;
    }
    let body = match &p.texture {
        // A see-through title bar: its own pixels, mirrored across.
        Some((sw, sh, px)) => t::tile_strip(px, *sw, *sh, size.0, size.1),
        None => {
            // The blend down to the lights' row starts from the last row read above them (not
            // from the top row, which may be a border line).
            let (mut at, mut cs) = (t::sample_rows(&patch, &layout), p.colours);
            if let Some((i, Some(c))) = p.head.iter().enumerate().next_back() {
                if (i as i32) > at[0] && (i as i32) <= at[1] {
                    at[0] = i as i32;
                    cs[0] = Some(*c);
                }
            }
            let mut rows = t::row_colours(size.1, patch.below, at, cs, &p.margin, t::fallback_colour(p.want.dark));
            for (r, h) in rows.iter_mut().zip(&p.head) {
                if let Some(c) = h {
                    *r = *c;
                }
            }
            t::row_body(size.0, size.1, &rows)
        }
    };
    // Follow what shows through it: the strip is watched in Liquid Glass's capture.
    let strip = strip_rect(&patch, &layout);
    let watch = p.translucent.then_some(strip);
    if watch != p.watched {
        p.watched = watch;
        crate::ui::liquid::watch(p.hwnd, watch, WM_PLATE_LIVE);
    }
    p.dpi = (layout.scale * 96.0).round() as u32;
    let mid = p.colours[1].or(p.colours[0]);
    let style = unsafe { GetWindowLongW(h, GWL_STYLE) } as u32;
    let disabled = match p.kind {
        // Windows greys its own buttons by these bits; a self-drawn title bar decides itself.
        Kind::Native => [false, style & WS_MINIMIZEBOX.0 == 0, style & WS_MAXIMIZEBOX.0 == 0],
        Kind::SelfDrawn => [false; 3],
    };
    // Grey lights in the title bar's own light / dark.
    p.look = Look { active: p.want.active, dark: mid.map_or(p.want.dark, t::is_dark), hover: p.hover || p.want.hover, pressed: p.look.pressed, disabled };
    p.layout = layout;
    p.frame = frame;
    let key: DrawKey = (size, patch.feather, patch.radius.to_bits(), patch.lights, p.look, body);
    let pos = (patch.rect.left, patch.rect.top);
    let moved = p.patch.is_none_or(|q| (q.rect.left, q.rect.top) != pos);
    p.patch = Some(patch);
    // A child plate sits in its window's client coordinates: a move of the window is no move of
    // the plate.
    let cpos = if p.child {
        let mut o = POINT::default();
        unsafe {
            let _ = ClientToScreen(h, &mut o);
        }
        Some((pos.0 - o.x, pos.1 - o.y))
    } else {
        None
    };
    let redraw = p.drawn.as_ref() != Some(&key) || !p.shown;
    if redraw {
        let mut px = t::render_body(size.0, size.1, &key.5, patch.feather, patch.radius);
        t::blit(&mut px, size.0, patch.lights.0, patch.lights.1, &t::render(&layout, p.look), layout.w, layout.h);
        p.px = px;
        p.drawn = Some(key);
    }
    match cpos {
        Some(c) => {
            if redraw {
                present(p, size, None);
            }
            // Where it is really (Windows may have moved it with its window's rescale).
            let mut now = RECT::default();
            let at = unsafe { GetWindowRect(p.hwnd, &mut now) }.ok().map(|_| (now.left, now.top));
            if p.cpos != Some(c) || at != Some(pos) {
                p.cpos = Some(c);
                unsafe {
                    let _ = SetWindowPos(p.hwnd, None, c.0, c.1, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSENDCHANGING | SWP_NOREDRAW | SWP_NOCOPYBITS);
                }
            }
            if moved && !redraw {
                snap(p, size, pos, false);
            }
        }
        // Owned: pixels and position in one call when redrawn, else only moved (nothing else
        // happens in a move: no probe, no screen read, no redraw).
        None if redraw => present(p, size, Some(pos)),
        None if moved => {
            unsafe {
                let _ = SetWindowPos(p.hwnd, None, pos.0, pos.1, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOSENDCHANGING | SWP_NOREDRAW | SWP_NOCOPYBITS);
            }
            snap(p, size, pos, false);
        }
        None => {}
    }
    if !p.shown {
        p.shown = true;
        if p.caption.is_none() {
            p.caption = hide_caption(h, p.hwnd);
        }
        unsafe {
            let _ = ShowWindow(p.hwnd, SW_SHOWNOACTIVATE);
        }
    }
}

/// Count a present / move for `--traffic-test` (pixels copied only when they changed).
fn snap(p: &Plate, size: (i32, i32), pos: (i32, i32), pixels: bool) {
    if let Ok(mut s) = p.sh.snap.lock() {
        s.0 = s.0.wrapping_add(1);
        match (&mut s.1, pixels) {
            (Some(v), false) => v.3 = pos,
            (v, _) => *v = Some((size.0, size.1, p.px.clone(), pos)),
        }
        s.2 = p.patch;
    }
}

/// Upload the pixels (and, owned, the screen position at the same time; a child is placed
/// in its window's client coordinates by `SetWindowPos`).
fn present(p: &Plate, size: (i32, i32), pos: Option<(i32, i32)>) {
    let px = &p.px;
    if px.len() != (size.0 * size.1).max(0) as usize || px.is_empty() {
        return;
    }
    unsafe {
        let screen = GetDC(None);
        let mdc = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: size.0, biHeight: -size.1, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        if let Ok(bmp) = CreateDIBSection(Some(mdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u32, px.len());
            let old = SelectObject(mdc, bmp.into());
            let dst = pos.map(|q| POINT { x: q.0, y: q.1 });
            let sz = SIZE { cx: size.0, cy: size.1 };
            let src = POINT::default();
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            let _ = UpdateLayeredWindow(p.hwnd, Some(screen), dst.as_ref().map(|d| d as *const POINT), Some(&sz), Some(mdc), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA);
            SelectObject(mdc, old);
            let _ = DeleteObject(bmp.into());
        }
        let _ = DeleteDC(mdc);
        ReleaseDC(None, screen);
    }
    let at = pos.unwrap_or_else(|| p.patch.map_or((0, 0), |q| (q.rect.left, q.rect.top)));
    snap(p, size, at, true);
}

/// A new look (hover, press) or a title bar to read again: redrawn in place.
fn restyle(f: impl FnOnce(&mut Plate)) {
    with(|p| {
        let before = (p.hover, p.look.pressed);
        f(p);
        if ((p.hover, p.look.pressed) != before || !p.sampled) && p.shown {
            update_plate(p);
        }
    });
}

/// What shows through a translucent title bar changed: read the strip again and redraw if it
/// differs, then wait out the rate limit (`T_LIVE`) before the next read.
fn live(p: &mut Plate) {
    // Never while the window moves: the strip on the screen lags the window then.
    if p.shown && !p.settling && p.watched.is_some() && !in_motion(p) {
        p.sampled = false;
        let before = p.last_strip.take();
        update_plate(p);
        // (None = not read, or read with the pointer near: counts as a change.)
        let same = before.is_some() && before == p.last_strip;
        p.same = if same { p.same.saturating_add(1) } else { 0 };
    }
    // (Also after a skip: the timer re-arms the watch.)
    unsafe { SetTimer(Some(p.hwnd), T_LIVE, live_gap(p.same), None) };
}

/// How long until the strip is read again (ms), after `same` reads in a row that found the same
/// pixels: a live wallpaper changes the whole screen all the time, but not a title bar that
/// doesn't let it through after all. The first read that differs is back at the shortest gap.
fn live_gap(same: u32) -> u32 {
    crate::ui::liquid::WATCH_GAP_MS << same.min(4)
}

fn mouse(lp: LPARAM) -> (f32, f32) {
    ((lp.0 & 0xFFFF) as i16 as f32 + 0.5, ((lp.0 >> 16) & 0xFFFF) as i16 as f32 + 0.5)
}

/// (x, y) (plate px) in the lights' coordinates.
fn in_lights(p: &Plate, x: f32, y: f32) -> (f32, f32) {
    let o = p.patch.map_or((0, 0), |q| q.lights);
    (x - o.0 as f32, y - o.1 as f32)
}

/// Is (x, y) (plate px) over the lights' group (hover: glyphs)?
fn over_group(p: &Plate, x: f32, y: f32) -> bool {
    let (lx, ly) = in_lights(p, x, y);
    lx >= 0.0 && ly >= 0.0 && lx < p.layout.w as f32 && ly < p.layout.h as f32
}

/// The light under (x, y) (plate px), if the window offers it.
fn button_at(p: &Plate, x: f32, y: f32) -> Option<t::Button> {
    let (lx, ly) = in_lights(p, x, y);
    let b = t::hit(&p.layout, lx, ly)?;
    let i = t::Button::ALL.iter().position(|&c| c == b)?;
    (!p.look.disabled[i]).then_some(b)
}

/// A screen point as `lParam` for the window (a dpi-unaware window gets its logical point).
fn point_lparam(target: HWND, pt: POINT) -> LPARAM {
    let mut q = pt;
    unsafe {
        let _ = PhysicalToLogicalPointForPerMonitorDPI(Some(target), &mut q);
    }
    LPARAM((((q.y as i16 as u16 as u32) << 16) | (q.x as i16 as u16 as u32)) as i32 as isize)
}

/// While the window's own move loop runs a drag that began on the patch, the plate is
/// see-through to the pointer (layered + `WS_EX_TRANSPARENT`): the pointer is over the window
/// itself, as in a drag from its native title bar, so every move reaches the loop (with the plate
/// under the pointer, moves went to the plate until the window was in front; measured).
fn pass_through(p: &mut Plate, on: bool) {
    if p.through == on {
        return;
    }
    p.through = on;
    unsafe {
        let ex = GetWindowLongW(p.hwnd, GWL_EXSTYLE) as u32;
        let ex = if on { ex | WS_EX_TRANSPARENT.0 } else { ex & !WS_EX_TRANSPARENT.0 };
        SetWindowLongW(p.hwnd, GWL_EXSTYLE, ex as i32);
        if on {
            SetTimer(Some(p.hwnd), T_THROUGH, THROUGH_MS, None);
        } else {
            let _ = KillTimer(Some(p.hwnd), T_THROUGH);
        }
    }
}

/// The window comes to the front first when it isn't (a press on a background window's plate).
fn front(target: HWND) {
    unsafe {
        if GetForegroundWindow() != target {
            let _ = SetForegroundWindow(target);
        }
    }
}

/// The plate starts moving the window (`self_move`) from the press at `d` (screen px). A
/// maximized window is restored first, under the pointer at the same share of its width (as
/// Windows does when a maximized window is dragged by its title bar).
fn start_drag(p: &mut Plate, d: POINT) {
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(p.target, &mut r).is_err() {
            return;
        }
        let mut c = POINT::default();
        let _ = GetCursorPos(&mut c);
        if IsZoomed(p.target).as_bool() {
            let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(p.target, &mut wp).is_ok() {
                let n = wp.rcNormalPosition;
                let (w, h) = (n.right - n.left, n.bottom - n.top);
                let share = (d.x - r.left) as f32 / (r.right - r.left).max(1) as f32;
                // Placement rects are in workspace coordinates (screen minus the work area's
                // offset on its monitor).
                let (ox, oy) = work_offset(p.target);
                let left = c.x - (share * w as f32).round() as i32;
                let top = c.y - (d.y - r.top).clamp(0, h);
                wp.rcNormalPosition = RECT { left: left - ox, top: top - oy, right: left - ox + w, bottom: top - oy + h };
                wp.showCmd = SW_SHOWNORMAL.0 as u32;
                wp.flags = WINDOWPLACEMENT_FLAGS(0);
                let _ = SetWindowPlacement(p.target, &wp);
                if GetWindowRect(p.target, &mut r).is_err() {
                    return;
                }
                p.drag = Some(POINT { x: c.x - r.left, y: c.y - r.top });
                return;
            }
        }
        // From the press point, so the point that was grabbed stays under the pointer.
        p.drag = Some(POINT { x: d.x - r.left, y: d.y - r.top });
        drag_to(p);
    }
}

/// The window to the pointer (`self_move`). Asynchronous: a busy window never holds up this
/// thread; the plate follows the window's own location change, as in a system move.
fn drag_to(p: &mut Plate) {
    let Some(off) = p.drag else { return };
    unsafe {
        let mut c = POINT::default();
        if GetCursorPos(&mut c).is_ok() {
            let _ = SetWindowPos(p.target, None, c.x - off.x, c.y - off.y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
        }
    }
}

/// The end of a drag the plate made (`self_move`): let go at the top of a screen, the window
/// zooms; at its left or right edge, it fills that half of the work area (Windows' own snap
/// for a drag from a title bar). An edge counts only where no other monitor continues.
fn drop_at_edge(target: HWND) {
    unsafe {
        let mut c = POINT::default();
        if GetCursorPos(&mut c).is_err() || !IsWindow(Some(target)).as_bool() {
            return;
        }
        let mon = MonitorFromPoint(c, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return;
        }
        let (m, w) = (mi.rcMonitor, mi.rcWork);
        let open = |x: i32, y: i32| MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL).is_invalid();
        let style = GetWindowLongW(target, GWL_STYLE) as u32;
        if c.y <= m.top && open(c.x, m.top - 1) {
            if style & WS_MAXIMIZEBOX.0 != 0 {
                let _ = PostMessageW(Some(target), WM_SYSCOMMAND, WPARAM(SC_MAXIMIZE as usize), LPARAM(0));
            }
            return;
        }
        let half = if c.x <= m.left && open(m.left - 1, c.y) {
            RECT { left: w.left, top: w.top, right: w.left + (w.right - w.left) / 2, bottom: w.bottom }
        } else if c.x >= m.right - 1 && open(m.right, c.y) {
            RECT { left: w.left + (w.right - w.left) / 2, top: w.top, right: w.right, bottom: w.bottom }
        } else {
            return;
        };
        if style & WS_THICKFRAME.0 == 0 {
            return;
        }
        // The visible frame fills the half: the invisible resize borders lie outside it.
        let mut r = RECT::default();
        let f = frame_rect(target);
        let (l, t, rr, b) = match (GetWindowRect(target, &mut r).is_ok(), f) {
            (true, Some(f)) => (f.left - r.left, f.top - r.top, r.right - f.right, r.bottom - f.bottom),
            _ => (0, 0, 0, 0),
        };
        let _ = SetWindowPos(target, None, half.left - l, half.top - t, half.right - half.left + l + rr, half.bottom - half.top + t + b, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
    }
}

/// Screen minus workspace coordinates for the window (`WINDOWPLACEMENT`): the work area's
/// offset on its monitor.
fn work_offset(h: HWND) -> (i32, i32) {
    unsafe {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            (mi.rcWork.left - mi.rcMonitor.left, mi.rcWork.top - mi.rcMonitor.top)
        } else {
            (0, 0)
        }
    }
}

/// `WM_SETTINGCHANGE` for the light / dark or accent colour ("ImmersiveColorSet").
unsafe fn is_colour_set(lp: LPARAM) -> bool {
    if lp.0 == 0 {
        return false;
    }
    PCWSTR(lp.0 as *const u16).to_string().is_ok_and(|s| s == "ImmersiveColorSet")
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Never the active window: the app keeps the focus.
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_PLATE_EVENT => {
            POSTED.with(|c| c.set(false));
            let ev = EVENTS.with(|c| c.replace(0));
            if ev & E_GONE != 0 {
                notify_ui();
                PostQuitMessage(0);
                return LRESULT(0);
            }
            if ev & E_STATE != 0 {
                // Shown, hidden, cloaked: the UI thread looks at the window list again.
                notify_ui();
            }
            with(|p| on_events(p, ev));
            return LRESULT(0);
        }
        WM_PLATE_WANT => {
            with(|p| {
                let w = p.sh.want.lock().map(|g| *g).unwrap_or(p.want);
                p.last_event = std::time::Instant::now();
                if w.active != p.want.active || w.dark != p.want.dark {
                    // The app repaints its title bar for the new state: read it again then.
                    resample(p, 50, 130);
                }
                if w.suspended && !p.want.suspended {
                    // Away (game mode, Mission Control, a full-screen app): no hooks and no
                    // timers, so nothing of ours runs or posts until it comes back.
                    set_hooks(p.target, false);
                    for id in [T_SETTLE, T_SAMPLE, T_SAMPLE_LATE, T_LIVE, T_REST, T_THROUGH] {
                        let _ = KillTimer(Some(hwnd), id);
                    }
                    EVENTS.with(|c| c.set(0));
                    p.settling = false;
                    p.moving = false;
                }
                if !w.suspended && p.want.suspended {
                    set_hooks(p.target, true);
                    // Whatever the window did meanwhile went unseen: its state, buttons and
                    // title bar are read again.
                    p.sampled = false;
                    p.probe = None;
                    p.zoomed = IsZoomed(p.target).as_bool();
                    p.arranged = IsWindowArranged(p.target).as_bool();
                }
                p.want = w;
                update_plate(p);
            });
            return LRESULT(0);
        }
        WM_PLATE_QUIT => {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        WM_PLATE_LIVE => {
            with(live);
            return LRESULT(0);
        }
        WM_TIMER => {
            let id = wp.0;
            with(|p| match id {
                T_SETTLE => {
                    let _ = KillTimer(Some(hwnd), T_SETTLE);
                    p.settling = false;
                    update_plate(p);
                    // The window's title bar after the animation, once it has painted.
                    resample(p, 80, 200);
                }
                T_SAMPLE | T_SAMPLE_LATE => {
                    let _ = KillTimer(Some(hwnd), id);
                    p.sampled = false;
                    if in_motion(p) {
                        // Read at rest instead.
                        at_rest_later(p);
                    } else if !p.settling {
                        // Also when away because the buttons weren't found yet: asked again.
                        if p.patch.is_none() || !p.shown {
                            p.probe = None;
                        }
                        update_plate(p);
                    }
                }
                T_REST => {
                    let _ = KillTimer(Some(hwnd), T_REST);
                    rest(p);
                    // Carried-over buttons not found again yet (the app still laying itself out
                    // for a new scale): once more, for at most the rescale's 1.5 s.
                    if p.stale && p.rescaled.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(1500)) {
                        at_rest_later(p);
                    }
                }
                T_THROUGH => {
                    let _ = KillTimer(Some(hwnd), T_THROUGH);
                    // Still no move loop (the app ignored the press): the lights take the
                    // pointer again. Inside the loop, its end does it.
                    if !p.moving {
                        pass_through(p, false);
                    }
                }
                T_LIVE => {
                    let _ = KillTimer(Some(hwnd), T_LIVE);
                    if crate::ui::liquid::watch_tick(hwnd) {
                        live(p);
                    }
                }
                _ => {}
            });
            return LRESULT(0);
        }
        WM_DWMCOLORIZATIONCOLORCHANGED | WM_THEMECHANGED | WM_SYSCOLORCHANGE => {
            with(|p| resample(p, 100, 300));
        }
        WM_SETTINGCHANGE if is_colour_set(lp) => {
            with(|p| resample(p, 100, 300));
        }
        WM_DPICHANGED => {
            // The plate is placed from its window's dpi (on its window's own location change),
            // not by the suggested rect; nothing to do here (no re-read mid-move).
            return LRESULT(0);
        }
        WM_DESTROY => {
            // Our window went with its owner: the thread ends.
            PostQuitMessage(0);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut tme);
            let (x, y) = mouse(lp);
            if with(|p| p.drag.is_some()) == Some(true) {
                with(drag_to);
                return LRESULT(0);
            }
            // A press on the patch's title bar part that moved past the drag threshold: the
            // window's own move loop takes over, as from its native title bar (snap, shake,
            // dragging out of maximized, the app's WM_ENTERSIZEMOVE: all Windows' own). Started
            // from the press point, so the point that was grabbed stays under the pointer.
            // (Handing over at the press itself instead let the loop miss the first moves when
            // the window wasn't in front yet: measured.)
            let drag = with(|p| {
                let d = p.down?;
                let q = POINT { x: p.patch?.rect.left + x as i32, y: p.patch?.rect.top + y as i32 };
                if (q.x - d.x).abs() <= GetSystemMetrics(SM_CXDRAG) && (q.y - d.y).abs() <= GetSystemMetrics(SM_CYDRAG) {
                    return None;
                }
                p.down = None;
                if p.self_move {
                    // The pointer stays with the plate, which moves the window (`drag_to`).
                    start_drag(p, d);
                    return None;
                }
                // Out of the pointer's way first, so the loop gets every move (see
                // `pass_through`).
                pass_through(p, true);
                Some((p.target, d))
            })
            .flatten();
            let dragging = with(|p| p.drag.is_some()) == Some(true);
            if drag.is_some() || dragging {
                // No hover glyphs while the window is being dragged.
                restyle(|p| {
                    p.inside = false;
                    p.hover = false;
                });
            }
            if dragging {
                return LRESULT(0);
            }
            if let Some((target, d)) = drag {
                let _ = ReleaseCapture();
                if IsWindow(Some(target)).as_bool() {
                    // `SC_MOVE | HTCAPTION`: what DefWindowProc itself makes of a press on the
                    // caption, the same `WM_SYSCOMMAND` the lights send. Not `WM_NCLBUTTONDOWN`:
                    // a self-drawn title bar (Chromium: Edge, Opera GX, ...) hit-tests that
                    // message's point itself, and the point lies on its own caption buttons under
                    // the plate, so it took the press as a press on its minimize button (captured
                    // the pointer, no move loop: the window stood still, then jumped on release;
                    // measured on our own Edge window).
                    // (Windows Terminal takes neither: `no_handoff`.)
                    let _ = PostMessageW(Some(target), WM_SYSCOMMAND, WPARAM((SC_MOVE | HT_CAPTION as u32) as usize), point_lparam(target, d));
                }
                return LRESULT(0);
            }
            restyle(|p| {
                if !p.inside {
                    // The pointer came in: the app's own hover state nearby (a button right
                    // beside the patch, e.g. Opera GX's search) fades out now; read the title bar
                    // again once it has (read at once, the fading highlight became the patch's
                    // colour; seen live).
                    p.inside = true;
                    resample(p, 250, 500);
                }
                p.hover = over_group(p, x, y);
            });
            return LRESULT(0);
        }
        0x02A3 /* WM_MOUSELEAVE */ => {
            restyle(|p| {
                p.inside = false;
                p.hover = false;
                p.look.pressed = None;
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = mouse(lp);
            let job = with(|p| (button_at(p, x, y), p.target, p.patch.map(|q| POINT { x: q.rect.left + x as i32, y: q.rect.top + y as i32 })));
            let Some((b, target, Some(pt))) = job else { return LRESULT(0) };
            if b.is_some() {
                SetCapture(hwnd);
                restyle(|p| p.look.pressed = b);
                return LRESULT(0);
            }
            if msg == WM_LBUTTONDBLCLK {
                // Double-click on the title bar: zoom (macOS's default), when the window can.
                with(|p| p.down = None);
                let _ = ReleaseCapture();
                let style = GetWindowLongW(target, GWL_STYLE) as u32;
                if IsWindow(Some(target)).as_bool() && style & WS_MAXIMIZEBOX.0 != 0 {
                    front(target);
                    let cmd = if IsZoomed(target).as_bool() { SC_RESTORE } else { SC_MAXIMIZE };
                    let _ = PostMessageW(Some(target), WM_SYSCOMMAND, WPARAM(cmd as usize), LPARAM(0));
                }
                return LRESULT(0);
            }
            // A press on the patch's title bar part: the window comes forward (as a press on its
            // title bar does) and the press is held until it moves past the drag threshold
            // (`WM_MOUSEMOVE` hands it to the window's move loop) or is let go (a click, or the
            // first half of a double-click).
            front(target);
            with(|p| p.down = Some(pt));
            SetCapture(hwnd);
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            // Someone else took the pointer mid-press (or we let it go): no drag from it.
            with(|p| {
                p.down = None;
                p.drag = None;
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            if let Some(Some(target)) = with(|p| p.drag.take().map(|_| p.target)) {
                let _ = ReleaseCapture();
                drop_at_edge(target);
                return LRESULT(0);
            }
            let (x, y) = mouse(lp);
            let _ = ReleaseCapture();
            let job = with(|p| {
                p.down = None;
                (p.look.pressed, button_at(p, x, y), p.target)
            });
            restyle(|p| p.look.pressed = None);
            if let Some((Some(pr), Some(b), target)) = job {
                if pr == b && IsWindow(Some(target)).as_bool() {
                    let cmd = t::command(b, IsZoomed(target).as_bool());
                    // The same message the window's own caption buttons send.
                    let _ = PostMessageW(Some(target), WM_SYSCOMMAND, WPARAM(cmd as usize), LPARAM(0));
                }
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            // Right-click on the patch: the window's own system menu, at the pointer.
            let (x, y) = mouse(lp);
            let job = with(|p| p.patch.map(|q| (p.target, POINT { x: q.rect.left + x as i32, y: q.rect.top + y as i32 }))).flatten();
            if let Some((target, pt)) = job {
                if IsWindow(Some(target)).as_bool() {
                    front(target);
                    // WM_POPUPSYSTEMMENU: what DefWindowProc shows on a right-click in a caption.
                    let _ = PostMessageW(Some(target), 0x0313, WPARAM(0), point_lparam(target, pt));
                }
            }
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(None, IDC_ARROW).ok());
            return LRESULT(1);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::live_gap;
    use crate::ui::liquid::WATCH_GAP_MS;

    /// Every unchanged read waits twice as long as the one before, up to about a second; a read
    /// that differs starts over.
    #[test]
    fn an_unchanged_title_bar_is_read_less_often() {
        assert_eq!(live_gap(0), WATCH_GAP_MS);
        assert_eq!(live_gap(1), WATCH_GAP_MS * 2);
        assert!((1..20).all(|n| live_gap(n) >= live_gap(n - 1)));
        assert!((1000..1100).contains(&live_gap(u32::MAX)));
    }
}
