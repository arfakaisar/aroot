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
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        // Double-clicks on the patch's title bar part zoom the window.
        style: CS_DBLCLKS,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst.into(),
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        lpszClassName: CLASS,
        ..Default::default()
    };
    // Fails once the class exists: fine.
    RegisterClassExW(&wc);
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

// ---------------------------------------------------------------- dev: --traffic-test

/// The plate of `target`: its window, how many presents / moves it made, its last pixels and patch.
#[cfg(aroot_dev)]
type PlateSnap = (HWND, u32, Option<Snapshot>, Option<t::Patch>);

#[cfg(aroot_dev)]
fn snapshot(target: HWND) -> Option<PlateSnap> {
    LIST.with(|l| {
        let l = l.try_borrow().ok()?;
        let h = l.iter().find(|h| h.target == target.0 as isize)?;
        let s = h.shared.snap.lock().ok()?;
        Some((HWND(h.shared.hwnd.load(SeqCst) as *mut _), s.0, s.1.clone(), s.2))
    })
}

#[cfg(aroot_dev)]
unsafe fn pump() {
    let mut msg = MSG::default();
    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

/// Pump our own test windows' messages (the plates' probes reach them) until `done` or 2 s.
#[cfg(aroot_dev)]
unsafe fn wait(mut done: impl FnMut() -> bool) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(2) {
        pump();
        if done() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    false
}

/// Pump for `ms` (the plates' late re-reads of the title bar happen meanwhile).
#[cfg(aroot_dev)]
unsafe fn idle(ms: u64) {
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_millis(ms) {
        pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// The test window with a self-drawn title bar: its client area covers the caption, it paints
/// its own coloured gradient title bar (32 pt) and answers the caption button codes over its
/// own three 46 pt buttons (white glyphs: any that peeks out shows).
#[cfg(aroot_dev)]
static CUSTOM_DARK: AtomicBool = AtomicBool::new(false);
#[cfg(aroot_dev)]
static CUSTOM_ACTIVE: AtomicBool = AtomicBool::new(true);

/// The self-drawn title bar's gradient (top, bottom) for its state.
#[cfg(aroot_dev)]
fn custom_bar() -> (u32, u32) {
    match (CUSTOM_DARK.load(SeqCst), CUSTOM_ACTIVE.load(SeqCst)) {
        (false, true) => (0x5B8DEF, 0x3D6FD8),
        (false, false) => (0xA9BEE6, 0x97AFDD),
        (true, true) => (0x6A2C91, 0x4B1D6B),
        (true, false) => (0x3E3345, 0x322A38),
    }
}

#[cfg(aroot_dev)]
unsafe extern "system" fn custom_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let dpi = GetDpiForWindow(h).max(96) as i32;
    let pt = |v: i32| v * dpi / 96;
    match m {
        WM_DPICHANGED => {
            take_suggested(h, l);
            return LRESULT(0);
        }
        WM_NCCALCSIZE if w.0 != 0 => {
            // Keep the side and bottom borders, take the caption into the client area.
            let p = &mut *(l.0 as *mut NCCALCSIZE_PARAMS);
            let top = p.rgrc[0].top;
            let r = DefWindowProcW(h, m, w, l);
            p.rgrc[0].top = top;
            return r;
        }
        WM_NCHITTEST => {
            let r = DefWindowProcW(h, m, w, l);
            if r.0 != 1 {
                return r;
            }
            let mut q = POINT { x: (l.0 & 0xFFFF) as i16 as i32, y: ((l.0 >> 16) & 0xFFFF) as i16 as i32 };
            let _ = ScreenToClient(h, &mut q);
            let mut rc = RECT::default();
            let _ = GetClientRect(h, &mut rc);
            if q.y < pt(32) {
                let from_right = rc.right - q.x;
                let code = match from_right / pt(46) {
                    0 => t::HT_CLOSE,
                    1 => t::HT_MAXBUTTON,
                    2 => t::HT_MINBUTTON,
                    _ => HT_CAPTION,
                };
                return LRESULT(code);
            }
            return r;
        }
        WM_PRINTCLIENT => {
            // PrintWindow (the test's screen stand-in) asks for the client area this way.
            paint_custom(h, HDC(w.0 as *mut _));
            return LRESULT(0);
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            paint_custom(h, dc);
            let _ = EndPaint(h, &ps);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(h, m, w, l)
}

/// The self-drawn test window's client area: body, gradient title bar, its own button glyphs.
#[cfg(aroot_dev)]
unsafe fn paint_custom(h: HWND, dc: HDC) {
    let dpi = GetDpiForWindow(h).max(96) as i32;
    let pt = |v: i32| v * dpi / 96;
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let cref = |c: u32| COLORREF(((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF));
    let fill = |r: RECT, c: u32| {
        let b = CreateSolidBrush(cref(c));
        FillRect(dc, &r, b);
        let _ = DeleteObject(b.into());
    };
    fill(rc, if CUSTOM_DARK.load(SeqCst) { 0x1A1A1A } else { 0xFFFFFF });
    let (a, b) = custom_bar();
    let bar = pt(32);
    for y in 0..bar {
        let t = y as f32 / (bar - 1).max(1) as f32;
        let ch = |sh: u32| {
            let (x, z) = (((a >> sh) & 0xFF) as f32, ((b >> sh) & 0xFF) as f32);
            ((x + (z - x) * t).round() as u32) << sh
        };
        fill(RECT { left: rc.left, top: y, right: rc.right, bottom: y + 1 }, ch(16) | ch(8) | ch(0));
    }
    // Its own buttons: white glyph boxes (what the plate has to cover).
    for i in 0..3 {
        let cx = rc.right - pt(46) * i - pt(23);
        fill(RECT { left: cx - pt(5), top: pt(15), right: cx + pt(5), bottom: pt(17) }, 0xFFFFFF);
    }
    // The motion test finds the window on the screen by these marks (left: magenta; right, just
    // below the title bar and the plate: cyan).
    fill(RECT { left: pt(MARK.0), top: pt(MARK.1), right: pt(MARK.0 + 6), bottom: pt(MARK.1 + 6) }, 0xFF00FF);
    fill(RECT { left: rc.right - pt(12), top: pt(44), right: rc.right - pt(6), bottom: pt(50) }, 0x00FFFF);
}

/// Where the self-drawn test window's magenta mark is (client pt).
#[cfg(aroot_dev)]
const MARK: (i32, i32) = (20, 8);

#[cfg(aroot_dev)]
unsafe extern "system" fn native_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_DPICHANGED {
        take_suggested(h, l);
        return LRESULT(0);
    }
    DefWindowProcW(h, m, w, l)
}

/// What a per-monitor aware app does on `WM_DPICHANGED`: take the suggested rect.
#[cfg(aroot_dev)]
unsafe fn take_suggested(h: HWND, l: LPARAM) {
    let r = &*(l.0 as *const RECT);
    let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
    // Everything is drawn for the new dpi.
    let _ = InvalidateRect(Some(h), None, true);
}

/// The see-through stand-in (Windows Terminal's acrylic over an animated wallpaper): its
/// self-drawn title bar is a gradient whose colours drift with this phase, with fixed grain.
#[cfg(aroot_dev)]
static GLASS_PHASE: AtomicU32 = AtomicU32::new(0);

/// The stand-in's title bar pixel at (x, y) of a bar `w` x `bar` px (0xRRGGBB).
#[cfg(aroot_dev)]
fn glass_px(x: i32, y: i32, w: i32, bar: i32, phase: u32) -> u32 {
    let t = phase as f32 * 0.9;
    let (fx, fy) = (x as f32 / w.max(1) as f32, y as f32 / bar.max(1) as f32);
    let grain = ((x as u32).wrapping_mul(73_856_093) ^ (y as u32).wrapping_mul(19_349_663)).wrapping_mul(2_654_435_761) >> 28;
    let n = (grain as f32 - 7.5) * 0.8;
    let ch = |k: f32| (105.0 + 60.0 * (t + k + fx * 1.3 + fy * 0.5).sin() + n).round().clamp(0.0, 255.0) as u32;
    ch(0.0) << 16 | ch(2.1) << 8 | ch(4.2)
}

#[cfg(aroot_dev)]
unsafe extern "system" fn glass_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_PRINTCLIENT => {
            paint_glass(h, HDC(w.0 as *mut _));
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            paint_glass(h, dc);
            let _ = EndPaint(h, &ps);
            LRESULT(0)
        }
        _ => custom_proc(h, m, w, l),
    }
}

/// The stand-in's client area: the self-drawn window's, with the drifting grainy title bar.
#[cfg(aroot_dev)]
unsafe fn paint_glass(h: HWND, dc: HDC) {
    paint_custom(h, dc);
    let dpi = GetDpiForWindow(h).max(96) as i32;
    let pt = |v: i32| v * dpi / 96;
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let (w, bar) = (rc.right, pt(32));
    if w <= 0 {
        return;
    }
    let phase = GLASS_PHASE.load(SeqCst);
    let mut px: Vec<u32> = (0..bar).flat_map(|y| (0..w).map(move |x| glass_px(x, y, w, bar, phase))).collect();
    // Its own buttons: white glyph boxes.
    for i in 0..3 {
        let cx = w - pt(46) * i - pt(23);
        for y in pt(15)..pt(17) {
            for x in cx - pt(5)..cx + pt(5) {
                px[(y * w + x) as usize] = 0xFFFFFF;
            }
        }
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -bar, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
        ..Default::default()
    };
    SetDIBitsToDevice(dc, 0, 0, w as u32, bar as u32, 0, 0, 0, bar as u32, px.as_ptr() as *const _, &bmi, DIB_RGB_COLORS);
}

/// The see-through stand-in with its plate now: PNGs (`traffic-glass-{name}.png` and the corner
/// blown up), (`texture_match`, presents so far, patch, frame, scale, PNG paths).
#[cfg(aroot_dev)]
type GlassShot = ((f32, f32), u32, t::Patch, RECT, f32, String);

#[cfg(aroot_dev)]
unsafe fn glass_shot(dir: &std::path::Path, win: HWND, name: &str) -> Option<GlassShot> {
    let (_, n, Some((ow, oh, px, opos)), Some(patch)) = snapshot(win)? else { return None };
    let mut wr = RECT::default();
    GetWindowRect(win, &mut wr).ok()?;
    let (ww, wh) = (wr.right - wr.left, wr.bottom - wr.top);
    let mut img = capture_with(win, ww, wh, 0);
    t::blit(&mut img, ww, opos.0 - wr.left, opos.1 - wr.top, &px, ow, oh);
    let frame = frame_rect(win).unwrap_or(wr);
    let l = t::layout(shown_dpi(win, &frame) as f32 / 96.0);
    let m = texture_match(&img, ww, (wr.left, wr.top), &patch, &l, &strip_rect(&patch, &l));
    let s = l.scale;
    let top = RECT { left: frame.left - wr.left, top: frame.top - wr.top, right: frame.right - wr.left, bottom: frame.top - wr.top + ((64.0 * s) as i32).min(wh) };
    let path = dir.join(format!("traffic-glass-{name}.png"));
    let _ = write_crop(&path, &img, ww, top, 1);
    let corner = RECT { left: patch.rect.left - wr.left - (40.0 * s) as i32, top: frame.top - wr.top - 2, right: frame.right - wr.left + 2, bottom: patch.rect.bottom - wr.top + (6.0 * s) as i32 };
    let zpath = dir.join(format!("traffic-glass-{name}-zoom.png"));
    let _ = write_crop(&zpath, &img, ww, corner, 4);
    Some((m, n, patch, frame, s, format!("{} {}", path.display(), zpath.display())))
}

/// A window position off every monitor and its nearest monitor's dpi.
#[cfg(aroot_dev)]
type Spot = ((i32, i32), u32);

/// Spots off every monitor whose nearest monitors differ in scale.
#[cfg(aroot_dev)]
unsafe fn dpi_spots(w: i32, h: i32) -> Option<(Spot, Spot)> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<RECT>);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(m, &mut mi).as_bool() {
            v.push(mi.rcMonitor);
        }
        TRUE
    }
    let mut mons: Vec<RECT> = Vec::new();
    let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut mons as *mut _ as isize));
    let vl = mons.iter().map(|m| m.left).min()?;
    let vt = mons.iter().map(|m| m.top).min()?;
    let vr = mons.iter().map(|m| m.right).max()?;
    let vb = mons.iter().map(|m| m.bottom).max()?;
    let mut spots = Vec::new();
    for m in &mons {
        for (x, y) in [(vr + 150, m.top + 10), (m.left + 10, vb + 150), (vl - 150 - w, m.top + 10), (m.left + 10, vt - 150 - h)] {
            let d = monitor_dpi(&RECT { left: x, top: y, right: x + w, bottom: y + h });
            spots.push(((x, y), d));
        }
    }
    let a = *spots.first()?;
    let b = *spots.iter().find(|s| s.1 != a.1)?;
    Some((a, b))
}

/// How closely the patch carries on a see-through title bar, in the composite `img` (`w` wide,
/// origin `o`): (largest difference of a row's mean colour between patch body and strip, the
/// smallest ratio of the patch's grain to the strip's). The lights, the feather and the rounded
/// corner are left out.
#[cfg(aroot_dev)]
fn texture_match(img: &[u32], w: i32, o: (i32, i32), p: &t::Patch, l: &Layout, strip: &RECT) -> (f32, f32) {
    let at = |x: i32, y: i32| img.get(((y - o.1) * w + (x - o.0)) as usize).copied().unwrap_or(0) & 0xFF_FFFF;
    let r = p.rect;
    let lights = RECT { left: r.left + p.lights.0 - 1, top: r.top + p.lights.1 - 1, right: r.left + p.lights.0 + l.w + 1, bottom: r.top + p.lights.1 + l.h + 1 };
    let stats = |xs: &mut dyn Iterator<Item = u32>| -> ([f32; 3], f32) {
        let v: Vec<u32> = xs.collect();
        let n = v.len().max(1) as f32;
        let mut mean = [0f32; 3];
        for c in &v {
            for (i, m) in mean.iter_mut().enumerate() {
                *m += ((c >> (16 - 8 * i)) & 0xFF) as f32 / n;
            }
        }
        let var = v.iter().map(|c| (0..3).map(|i| (((c >> (16 - 8 * i)) & 0xFF) as f32 - mean[i]).powi(2)).sum::<f32>()).sum::<f32>() / n;
        (mean, var.sqrt())
    };
    let (mut worst, mut grain) = (0f32, f32::MAX);
    let corner = p.radius.ceil() as i32 + 1;
    for y in r.top..r.bottom {
        let (sm, ss) = stats(&mut (strip.left..strip.right).map(|x| at(x, y)));
        let (pm, ps) = stats(&mut (r.left + p.feather..r.right - corner).filter(|&x| !(x >= lights.left && x < lights.right && y >= lights.top && y < lights.bottom)).map(|x| at(x, y)));
        worst = worst.max((0..3).map(|i| (sm[i] - pm[i]).abs()).fold(0.0, f32::max));
        if ss > 2.0 {
            grain = grain.min(ps / ss);
        }
    }
    (worst, if grain == f32::MAX { 1.0 } else { grain })
}

/// The whole window (its window rect) as the screen would show it, DWM's caption included.
#[cfg(aroot_dev)]
unsafe fn capture(win: HWND, w: i32, h: i32) -> Vec<u32> {
    capture_with(win, w, h, 2)
}

/// `flags` 2 (`PW_RENDERFULLCONTENT`): DWM's frame of the window, its caption included; 0: the
/// window paints itself into our DC now (`WM_PRINT` / `WM_PRINTCLIENT`).
#[cfg(aroot_dev)]
unsafe fn capture_with(win: HWND, w: i32, h: i32, flags: u32) -> Vec<u32> {
    use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
    let mut out = vec![0xFFFFFFFFu32; (w * h).max(1) as usize];
    let screen = GetDC(None);
    let mdc = CreateCompatibleDC(Some(screen));
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    if let Ok(bmp) = CreateDIBSection(Some(mdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
        let old = SelectObject(mdc, bmp.into());
        let _ = PrintWindow(win, mdc, PRINT_WINDOW_FLAGS(flags));
        std::ptr::copy_nonoverlapping(bits as *const u32, out.as_mut_ptr(), (w * h) as usize);
        SelectObject(mdc, old);
        let _ = DeleteObject(bmp.into());
    }
    let _ = DeleteDC(mdc);
    ReleaseDC(None, screen);
    for p in out.iter_mut() {
        *p |= 0xFF00_0000;
    }
    out
}

/// The title bar read from a capture of the (off-screen) window, as `grab` reads the screen.
#[cfg(aroot_dev)]
fn test_sampler(target: HWND, r: RECT) -> Option<Vec<u32>> {
    unsafe {
        let mut wr = RECT::default();
        GetWindowRect(target, &mut wr).ok()?;
        let (ww, wh) = (wr.right - wr.left, wr.bottom - wr.top);
        // DWM's frame of an off-screen window can lag a repaint of its client area: the
        // self-drawn window (whose title bar is client area) paints itself into the capture.
        let mut class = [0u16; 32];
        let n = GetClassNameW(target, &mut class).max(0) as usize;
        let own_bar = matches!(String::from_utf16_lossy(&class[..n.min(32)]).as_str(), "ArootTrafficCustom" | "ArootTrafficGlass");
        let img = capture_with(target, ww, wh, if own_bar { 0 } else { 2 });
        let mut out = Vec::with_capacity(((r.right - r.left) * (r.bottom - r.top)).max(0) as usize);
        for y in r.top..r.bottom {
            for x in r.left..r.right {
                let (cx, cy) = (x - wr.left, y - wr.top);
                if cx < 0 || cy < 0 || cx >= ww || cy >= wh {
                    return None;
                }
                out.push(img[(cy * ww + cx) as usize] & 0xFF_FFFF);
            }
        }
        Some(out)
    }
}

/// Write `px` (`w` wide) cropped to `r` and blown up `zoom` times (nearest: every device pixel
/// shows).
#[cfg(aroot_dev)]
fn write_crop(path: &std::path::Path, px: &[u32], w: i32, r: RECT, zoom: i32) -> bool {
    let h = px.len() as i32 / w.max(1);
    let (cw, ch) = ((r.right - r.left) * zoom, (r.bottom - r.top) * zoom);
    if cw <= 0 || ch <= 0 {
        return false;
    }
    let mut out = Vec::with_capacity((cw * ch) as usize);
    for y in 0..ch {
        for x in 0..cw {
            let (sx, sy) = (r.left + x / zoom, r.top + y / zoom);
            out.push(if sx >= 0 && sy >= 0 && sx < w && sy < h { px[(sy * w + sx) as usize] | 0xFF00_0000 } else { 0xFFFF00FF });
        }
    }
    crate::ui::gfx::write_png(path, cw as u32, ch as u32, &out, false).is_ok()
}

/// How far the patch's opaque body (outside the lights) differs from the title bar just left of
/// it, row by row, in the composite `img` (`w` wide, origin `o` = window rect's top-left):
/// the largest channel difference. 0..3 = no visible seam.
#[cfg(aroot_dev)]
fn seam(img: &[u32], w: i32, o: (i32, i32), p: &t::Patch, l: &Layout) -> i32 {
    let r = p.rect;
    let at = |x: i32, y: i32| img.get(((y - o.1) * w + (x - o.0)) as usize).copied().unwrap_or(0);
    let lights = RECT { left: r.left + p.lights.0 - 1, top: r.top + p.lights.1 - 1, right: r.left + p.lights.0 + l.w + 1, bottom: r.top + p.lights.1 + l.h + 1 };
    let mut worst = 0;
    for y in r.top..r.bottom {
        let reference = at(r.left - 4, y);
        for x in r.left..r.right - p.radius.ceil() as i32 - 1 {
            if x >= lights.left && x < lights.right && y >= lights.top && y < lights.bottom {
                continue;
            }
            worst = worst.max(diff(at(x, y), reference));
        }
    }
    worst
}

/// A Windows 11 window's top-right corner drawn by hand at `scale` (gradient title bar 32 pt,
/// 1 px border, rounded or square, the native buttons' glyphs), with the plate's patch on it:
/// the shape checked without any window. (pixels, width, patch).
#[cfg(aroot_dev)]
fn synthetic(scale: f32, zoomed: bool, look: Look) -> (Vec<u32>, i32, t::Patch) {
    let pt = |v: f32| (v * scale).round() as i32;
    let (w, h) = (pt(260.0), pt(56.0));
    let frame = RECT { left: 0, top: pt(8.0), right: w - pt(8.0), bottom: h };
    let sh = t::shape(scale, None, zoomed, false);
    let bar = pt(32.0);
    let (a, b) = (0x5B8DEFu32, 0x3D6FD8u32);
    let mut img = vec![0xFF80_8080u32; (w * h) as usize];
    let outer = sh.radius;
    for y in frame.top..frame.bottom {
        for x in frame.left..frame.right {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // Coverage of the window's rounded top-right corner and its distance from the edge.
            let (cx, cy) = (frame.right as f32 - outer, frame.top as f32 + outer);
            let edge = if outer > 0.0 && fx > cx && fy < cy { outer - ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() } else { (frame.right as f32 - fx).min(fy - frame.top as f32) + 0.5 };
            let cover = (edge + 0.5).clamp(0.0, 1.0);
            if cover <= 0.0 {
                continue;
            }
            let ry = y - frame.top;
            let c = if ry < bar {
                let t = ry as f32 / (bar - 1) as f32;
                let ch = |s: u32| ((((a >> s) & 0xFF) as f32 + (((b >> s) & 0xFF) as f32 - ((a >> s) & 0xFF) as f32) * t).round() as u32) << s;
                ch(16) | ch(8) | ch(0)
            } else {
                0xFFFFFF
            };
            // The 1 px border (not when maximised).
            let c = if !zoomed && edge < 1.0 { 0x7A9AD8 } else { c };
            let src = 0xFF00_0000 | c;
            let d = img[(y * w + x) as usize];
            let mixc = |s: u32| ((((src >> s) & 0xFF) as f32 * cover + ((d >> s) & 0xFF) as f32 * (1.0 - cover)).round() as u32) << s;
            img[(y * w + x) as usize] = 0xFF00_0000 | mixc(16) | mixc(8) | mixc(0);
        }
    }
    // Native buttons: 46 pt each, white glyph bars.
    let bw = pt(46.0);
    for i in 0..3 {
        let cx = frame.right - bw * i - bw / 2;
        for y in frame.top + pt(15.0)..frame.top + pt(16.0) + 1 {
            for x in cx - pt(5.0)..cx + pt(5.0) {
                img[(y * w + x) as usize] = 0xFFFFFFFF;
            }
        }
    }
    let l = t::layout(scale);
    let group = RECT { left: frame.right - 3 * bw, top: frame.top, right: frame.right, bottom: frame.top + bar };
    let p = t::patch(&frame, &group, &l, sh).expect("synthetic patch");
    let rows: Vec<u32> = (0..p.rect.bottom - p.rect.top)
        .map(|y| {
            let yy = p.rect.top + y;
            img[(yy * w + p.rect.left - pt(4.0)) as usize] & 0xFF_FFFF
        })
        .collect();
    let (pw, ph) = (p.rect.right - p.rect.left, p.rect.bottom - p.rect.top);
    let mut px = t::render_patch(pw, ph, &rows, p.feather, p.radius);
    t::blit(&mut px, pw, p.lights.0, p.lights.1, &t::render(&l, look), l.w, l.h);
    t::blit(&mut img, w, p.rect.left, p.rect.top, &px, pw, ph);
    (img, w, p)
}

/// `aroot --traffic-test [dir]`: two test windows of our own (off-screen, never activated), one
/// with a native caption (light and dark) and one drawing its own gradient title bar with
/// caption buttons at the right. Each gets its plate through the real path (own thread, owned
/// window, hooks, button bounds / probes, title bar read from a capture of the window) in the
/// active, inactive and hover looks; PNGs (PrintWindow of our window + the plate's pixels, and
/// the corner blown up), hand-drawn corners at 100/125/150/200 %, traffic-test.txt. No other
/// window is touched.
#[cfg(aroot_dev)]
pub fn self_test(dir: &std::path::Path) -> String {
    let _ = std::fs::create_dir_all(dir);
    let mut out = Vec::new();
    let mut fails = 0;
    let mut check = |ok: bool, what: String, out: &mut Vec<String>| {
        if !ok {
            fails += 1;
        }
        out.push(format!("{} {what}", if ok { "PASS" } else { "FAIL" }));
    };
    unsafe {
        // PNGs go through WIC.
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // The hand-drawn corners: shape and placement at every scale, no window needed.
        for s in [1.0f32, 1.25, 1.5, 2.0] {
            for (state, zoomed, look) in [("round", false, Look { active: true, ..Look::default() }), ("round-hover", false, Look { active: true, hover: true, ..Look::default() }), ("maximised", true, Look::default())] {
                let (img, w, p) = synthetic(s, zoomed, look);
                let l = t::layout(s);
                let path = dir.join(format!("traffic-synth-{}-{state}.png", (s * 100.0) as i32));
                let crop = RECT { left: p.rect.left - (24.0 * s) as i32, top: 0, right: w, bottom: p.rect.bottom + (6.0 * s) as i32 };
                check(write_crop(&path, &img, w, crop, 4), format!("wrote {}", path.display()), &mut out);
                let sm = seam(&img, w, (0, 0), &p, &l);
                check(sm <= 3, format!("synthetic {s} {state}: seam {sm}"), &mut out);
            }
        }
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let classes: [(PCWSTR, WNDPROC); 3] = [(w!("ArootTrafficNative"), Some(native_proc)), (w!("ArootTrafficCustom"), Some(custom_proc)), (w!("ArootTrafficGlass"), Some(glass_proc))];
        for (name, proc_) in classes {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: proc_,
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as *mut _),
                lpszClassName: name,
                ..Default::default()
            };
            RegisterClassExW(&wc);
        }
        // Off every monitor: nothing appears on the screen.
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXVIRTUALSCREEN) + 200;
        let mk = |class: PCWSTR, title: PCWSTR, y: i32| CreateWindowExW(WINDOW_EX_STYLE(0), class, title, WS_OVERLAPPEDWINDOW, vx, y, 900, 300, None, None, Some(hinst.into()), None);
        let (Ok(native), Ok(custom)) = (mk(w!("ArootTrafficNative"), w!("Traffic lights test \u{2014} Documents"), 100), mk(w!("ArootTrafficCustom"), w!("Self-drawn title bar"), 500)) else {
            return "FAIL cannot create the test windows".into();
        };
        for w in [native, custom] {
            let _ = SetWindowPos(w, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            let _ = ShowWindow(w, SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(w);
        }
        pump();
        out.push(format!("test windows at {} dpi", GetDpiForWindow(native)));
        if let Ok(mut g) = SAMPLER.lock() {
            *g = Some(test_sampler);
        }
        // An older Aroot's tint on the native window: put back when its plate starts.
        winstyle::set(native, winstyle::ATTR_CAPTION, 0x00E9E9E9);
        let _ = SetPropW(native, PROP, Some(HANDLE(std::ptr::dangling_mut())));
        let cases = [("active", true, false, false), ("inactive", false, false, false), ("hover", true, false, true), ("dark", true, true, false), ("inactive-dark", false, true, false)];
        for (case, active, dark, hover) in cases {
            CUSTOM_DARK.store(dark, SeqCst);
            CUSTOM_ACTIVE.store(active, SeqCst);
            winstyle::set(native, winstyle::ATTR_DARK, dark as u32);
            for w in [native, custom] {
                // Our own windows only: drawn active / inactive without taking the focus.
                SendMessageW(w, WM_NCACTIVATE, Some(WPARAM(active as usize)), Some(LPARAM(0)));
                let _ = RedrawWindow(Some(w), None, None, RDW_INVALIDATE | RDW_FRAME | RDW_UPDATENOW | RDW_ERASE);
            }
            idle(120);
            let before: Vec<u32> = [native, custom].iter().map(|&w| snapshot(w).map_or(0, |s| s.1)).collect();
            let want = Want { active, dark, suspended: false, hover };
            sync(&[(native, Kind::Native, want), (custom, Kind::SelfDrawn, want)]);
            let ok = wait(|| [native, custom].iter().zip(&before).all(|(&w, &b)| snapshot(w).is_some_and(|s| s.1 != b && s.2.is_some())));
            if !ok {
                check(false, format!("{case}: plates did not present"), &mut out);
                continue;
            }
            // The plates read the title bar again a little later (as after a real activation).
            idle(250 + REST_MS as u64);
            for (label, win) in [("native", native), ("selfdrawn", custom)] {
                let Some((plate, _, Some((ow, oh, px, opos)), Some(patch))) = snapshot(win) else {
                    check(false, format!("{label} {case}: no plate"), &mut out);
                    continue;
                };
                let mut wr = RECT::default();
                let _ = GetWindowRect(win, &mut wr);
                let (ww, wh) = (wr.right - wr.left, wr.bottom - wr.top);
                let mut img = capture(win, ww, wh);
                t::blit(&mut img, ww, opos.0 - wr.left, opos.1 - wr.top, &px, ow, oh);
                let frame = frame_rect(win).unwrap_or(wr);
                let dpi = GetDpiForWindow(win).max(96);
                let l = t::layout(dpi as f32 / 96.0);
                let strip = RECT { left: frame.left - wr.left, top: frame.top - wr.top, right: frame.right - wr.left, bottom: frame.top - wr.top + (64 * dpi as i32 / 96).min(wh) };
                let path = dir.join(format!("traffic-{label}-{case}.png"));
                check(write_crop(&path, &img, ww, strip, 1), format!("wrote {} plate {ow}x{oh} at {opos:?}", path.display()), &mut out);
                let corner = RECT { left: patch.rect.left - wr.left - (24 * dpi as i32 / 96), top: frame.top - wr.top - 2, right: frame.right - wr.left + 2, bottom: patch.rect.bottom - wr.top + (6 * dpi as i32 / 96) };
                let zpath = dir.join(format!("traffic-{label}-{case}-zoom.png"));
                check(write_crop(&zpath, &img, ww, corner, 4), format!("wrote {}", zpath.display()), &mut out);
                let sm = seam(&img, ww, (wr.left, wr.top), &patch, &l);
                check(sm <= 3, format!("{label} {case}: patch matches the title bar (largest channel difference {sm})"), &mut out);
                let zoom_right = patch.rect.left + patch.lights.0 + l.w - l.pad;
                check(frame.right - zoom_right == (12.0 * l.scale).round() as i32, format!("{label} {case}: zoom light {} px from the right edge", frame.right - zoom_right), &mut out);
                if case == "active" {
                    if win == native {
                        check(GetWindow(plate, GW_OWNER).ok() == Some(win), format!("{label}: the plate is owned by its window"), &mut out);
                    } else {
                        // Title bar in its client area, per-monitor v2: a child plate.
                        check(GetAncestor(plate, GA_PARENT) == win && GetWindowLongW(plate, GWL_STYLE) as u32 & WS_CHILD.0 != 0, format!("{label}: the plate is a child of its window"), &mut out);
                    }
                    check(GetWindowThreadProcessId(plate, None) != GetWindowThreadProcessId(win, None), format!("{label}: the plate runs on a thread of its own"), &mut out);
                    check(GetWindowLongW(plate, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE.0 != 0, format!("{label}: never activated"), &mut out);
                    // Windows' buttons covered whole, with the margin: nothing of them peeks out.
                    let g = if win == native {
                        t::button_bounds(native)
                    } else {
                        let s = dpi as i32;
                        let mut rc = RECT::default();
                        let _ = GetClientRect(custom, &mut rc);
                        let mut o = POINT::default();
                        let _ = ClientToScreen(custom, &mut o);
                        Some(RECT { left: o.x + rc.right - 3 * (46 * s / 96), top: o.y, right: o.x + rc.right, bottom: o.y + 32 * s / 96 })
                    };
                    let r = patch.rect;
                    let covered = g.is_some_and(|g| r.left + patch.feather < g.left && r.bottom > g.bottom && r.top <= g.top.max(frame.top) + 1 && r.right >= g.right.min(frame.right) - 1);
                    check(covered, format!("{label}: buttons {g:?} covered by {r:?} (feather {})", patch.feather), &mut out);
                }
            }
        }
        // A see-through title bar (Windows Terminal's acrylic over a moving wallpaper): the patch
        // is tiled from the strip's own pixels and follows what shows through, at most 15 Hz.
        if let Ok(glass) = mk(w!("ArootTrafficGlass"), w!("Translucent title bar"), 900) {
            let _ = SetWindowPos(glass, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            let _ = ShowWindow(glass, SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(glass);
            // Acrylic, as the app would ask DWM (our own window).
            let v = 3u32;
            let _ = DwmSetWindowAttribute(glass, DWMWINDOWATTRIBUTE(38), &v as *const _ as *const _, 4);
            GLASS_PHASE.store(0, SeqCst);
            let want = Want { active: true, ..Want::default() };
            let all = [(native, Kind::Native, want), (custom, Kind::SelfDrawn, want), (glass, Kind::SelfDrawn, want)];
            sync(&all);
            let shown = wait(|| snapshot(glass).is_some_and(|s| s.2.is_some()));
            idle(350);
            let plate_of = |w: HWND| snapshot(w).map(|s| s.0).unwrap_or_default();
            check(shown && crate::ui::liquid::dev_watched(plate_of(glass)), "glass: the translucent title bar's strip is watched".into(), &mut out);
            check(!crate::ui::liquid::dev_watched(plate_of(native)) && !crate::ui::liquid::dev_watched(plate_of(custom)), "opaque title bars: not watched (one-shot reads)".into(), &mut out);
            let strip_now = || snapshot(glass).and_then(|s| s.3).map(|p| strip_rect(&p, &t::layout(shown_dpi(glass, &frame_rect(glass).unwrap_or_default()) as f32 / 96.0)));
            match glass_shot(dir, glass, "a") {
                Some(((m, g), _, _, _, _, paths)) => check(m <= 3.0 && g >= 0.5, format!("glass: patch carries the title bar on (row mean diff {m:.1}, grain ratio {g:.2}) {paths}"), &mut out),
                None => check(false, "glass: no plate".into(), &mut out),
            }
            // What shows through changes: the capture reports the strip dirty.
            let c0 = snapshot(glass).map_or(0, |s| s.1);
            GLASS_PHASE.store(3, SeqCst);
            let _ = RedrawWindow(Some(glass), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
            if let Some(r) = strip_now() {
                crate::ui::liquid::dev_dirty(&[r]);
            }
            let followed = wait(|| snapshot(glass).is_some_and(|s| s.1 != c0));
            idle(120);
            match glass_shot(dir, glass, "b") {
                Some(((m, g), _, _, _, _, paths)) => check(followed && m <= 3.0 && g >= 0.5, format!("glass: follows a change behind it (row mean diff {m:.1}, grain ratio {g:.2}) {paths}"), &mut out),
                None => check(false, "glass: no plate after the change".into(), &mut out),
            }
            // A burst (an animated wallpaper): at most 15 re-reads a second, the last one kept.
            let c0 = snapshot(glass).map_or(0, |s| s.1);
            let start = std::time::Instant::now();
            for i in 0..30u32 {
                GLASS_PHASE.store(4 + i, SeqCst);
                let _ = RedrawWindow(Some(glass), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
                if let Some(r) = strip_now() {
                    crate::ui::liquid::dev_dirty(&[r]);
                }
                idle(10);
            }
            let ms = start.elapsed().as_millis() as u32;
            idle(250);
            let n = snapshot(glass).map_or(0, |s| s.1).wrapping_sub(c0);
            let most = ms / crate::ui::liquid::WATCH_GAP_MS + 3;
            check(n >= 2 && n <= most, format!("glass: {n} redraws for 30 changes in {ms} ms (at most {most})"), &mut out);
            match glass_shot(dir, glass, "c") {
                Some(((m, _), _, _, _, _, _)) => check(m <= 3.0, format!("glass: the last change is shown (row mean diff {m:.1})"), &mut out),
                None => check(false, "glass: no plate after the burst".into(), &mut out),
            }
            // Onto a monitor of another scale (off-screen spots nearest to each): the plate
            // follows, re-asks the buttons and is laid out at the new scale.
            let mut wr = RECT::default();
            let _ = GetWindowRect(glass, &mut wr);
            match dpi_spots(wr.right - wr.left, wr.bottom - wr.top) {
                None => out.push("SKIP dpi move: no two monitors of different scale".into()),
                Some((a, b)) => {
                    for (tag, ((x, y), d)) in [("dpi-a", a), ("dpi-b", b), ("dpi-back", a)] {
                        let p0 = snapshot(glass).and_then(|s| s.3);
                        let _ = SetWindowPos(glass, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                        let _ = RedrawWindow(Some(glass), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
                        let _ = wait(|| snapshot(glass).and_then(|s| s.3) != p0);
                        idle(500);
                        let wdpi = GetDpiForWindow(glass);
                        let Some(((m, _), _, patch, frame, s, paths)) = glass_shot(dir, glass, tag) else {
                            check(false, format!("{tag}: no plate at {d} dpi"), &mut out);
                            continue;
                        };
                        let visible = snapshot(glass).is_some_and(|q| IsWindowVisible(q.0).as_bool());
                        let l = t::layout(s);
                        let zoom_right = patch.rect.left + patch.lights.0 + l.w - l.pad;
                        let pt = |v: i32| v * wdpi as i32 / 96;
                        let mut rc = RECT::default();
                        let _ = GetClientRect(glass, &mut rc);
                        let mut o = POINT::default();
                        let _ = ClientToScreen(glass, &mut o);
                        let g = RECT { left: o.x + rc.right - 3 * pt(46), top: o.y, right: o.x + rc.right, bottom: o.y + pt(32) };
                        let r = patch.rect;
                        let covered = r.left + patch.feather < g.left && r.bottom > g.bottom && r.top <= g.top.max(frame.top) + 1 && r.right >= g.right.min(frame.right) - 1;
                        check(
                            visible && covered && (s * 96.0).round() as u32 == wdpi && frame.right - zoom_right == (12.0 * s).round() as i32 && m <= 3.0,
                            format!("{tag}: nearest monitor {d} dpi, window {wdpi} dpi (lights at the window's): shown {visible}, buttons {g:?} covered by {r:?}: {covered}, zoom light {} px from the right, row mean diff {m:.1} {paths}", frame.right - zoom_right),
                            &mut out,
                        );
                    }
                }
            }
            sync(&all[..2]);
            let _ = DestroyWindow(glass);
            idle(50);
        }
        // RemovePropW may be refused from another thread; the colour going back is what counts.
        let cap = winstyle::get(native, winstyle::ATTR_CAPTION);
        let unmarked = GetPropW(native, PROP).is_invalid();
        check(cap.is_none_or(|c| c != 0x00E9E9E9) || unmarked, format!("an older tint was put back (caption {cap:08X?}, unmarked {unmarked}); no colour set by the plates"), &mut out);
        // A move: the plate follows at once, moved, not redrawn.
        let s0 = snapshot(native);
        let p0 = s0.as_ref().and_then(|s| s.2.as_ref()).map(|s| s.3);
        let _ = SetWindowPos(native, None, vx + 40, 140, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        let moved = wait(|| snapshot(native).and_then(|s| s.2).map(|s| s.3) != p0);
        let p1 = snapshot(native).and_then(|s| s.2).map(|s| s.3);
        check(moved && p1.zip(p0).is_some_and(|(a, b)| a.0 - b.0 == 40), format!("the plate follows a move: {p0:?} -> {p1:?}"), &mut out);
        check(snapshot(native).is_some_and(|s| IsWindowVisible(s.0).as_bool()), "still shown after the move".into(), &mut out);
        // Suspended (game mode): both away.
        suspend_all();
        let away = wait(|| [native, custom].iter().all(|&w| snapshot(w).is_some_and(|s| !IsWindowVisible(s.0).as_bool())));
        check(away, "suspended: every plate hidden".into(), &mut out);
        destroy_all();
        check(count() == 0, "destroyed: no plates".into(), &mut out);
        // A plate goes with its window.
        sync(&[(custom, Kind::SelfDrawn, Want { active: true, ..Want::default() })]);
        let _ = wait(|| snapshot(custom).is_some_and(|s| s.2.is_some()));
        let _ = DestroyWindow(custom);
        let gone = wait(|| LIST.with(|l| l.borrow().iter().all(|h| h.shared.done.load(SeqCst))));
        check(gone, "the plate's thread ends with its window".into(), &mut out);
        destroy_all();
        if let Ok(mut g) = SAMPLER.lock() {
            *g = None;
        }
        let _ = DestroyWindow(native);
        // On the real screen: the plate during a fast drag, across monitors and back.
        if std::env::args().any(|a| a == "--no-screen") {
            out.push("SKIP motion test (--no-screen)".into());
        } else {
            for (ok, line) in motion_test(dir) {
                check(ok, line, &mut out);
            }
        }
    }
    out.push(if fails == 0 { "ALL PASS".into() } else { format!("{fails} FAIL") });
    out.join("\n")
}

/// What one captured frame of the motion test showed.
#[cfg(aroot_dev)]
#[derive(Clone, Copy, Debug, Default)]
struct Frame {
    /// The window's left mark (screen px), if on the screen.
    mark: Option<(i32, i32)>,
    /// The window's right mark's top-right (screen px).
    right: Option<(i32, i32)>,
    /// The close light's centre (screen px, x10 for sub-pixel), if on the screen.
    light: Option<(i32, i32)>,
    /// Pixels of the window's own button glyphs that show.
    native: i32,
    /// The patch's body just left of the close light against the title bar well left of the
    /// patch, same row: largest channel difference (a colour flash when large).
    seam: Option<i32>,
}

/// Find the mark, the close light and the button glyphs in a capture of `r`. `glyphs` = the
/// glyph centres relative to the mark at rest (for this window size).
#[cfg(aroot_dev)]
fn read_frame(r: RECT, px: &[u32], glyphs: &[(i32, i32)]) -> Frame {
    let w = r.right - r.left;
    let mut f = Frame::default();
    let (mut mx, mut my, mut mx1) = (i32::MAX, i32::MAX, i32::MIN);
    let (mut rx, mut ry) = (i32::MIN, i32::MAX);
    let (mut sx, mut sy, mut n) = (0i64, 0i64, 0i64);
    for (i, &c) in px.iter().enumerate() {
        let (x, y) = (r.left + i as i32 % w, r.top + i as i32 / w);
        if diff(c, 0xFF00FF) <= 6 {
            mx = mx.min(x);
            mx1 = mx1.max(x);
            my = my.min(y);
        } else if diff(c, 0x00FFFF) <= 6 {
            rx = rx.max(x);
            ry = ry.min(y);
        } else if diff(c, 0xFF5F57) <= 14 {
            sx += x as i64;
            sy += y as i64;
            n += 1;
        }
    }
    if mx != i32::MAX {
        f.mark = Some((mx, my));
    }
    if rx != i32::MIN {
        f.right = Some((rx, ry));
    }
    // The scale the screen shows the window at, from the mark (6 pt wide).
    if let (Some(l), true) = (f.light, mx != i32::MAX) {
        let s = (mx1 - mx + 1) as f32 / 6.0;
        let (lx, ly) = (l.0 / 10, l.1 / 10);
        let at = |x: i32| (x >= r.left && x < r.right && ly >= r.top && ly < r.bottom).then(|| px[((ly - r.top) * w + x - r.left) as usize] & 0xFF_FFFF);
        if let (Some(a), Some(b)) = (at(lx - (10.0 * s).round() as i32), at(lx - (100.0 * s).round() as i32)) {
            f.seam = Some(diff(a, b));
        }
    }
    if n >= 20 {
        f.light = Some(((sx * 10 / n) as i32, (sy * 10 / n) as i32));
    }
    if let Some((mx, my)) = f.mark {
        for &(gx, gy) in glyphs {
            for dx in -2..=2 {
                let (x, y) = (mx + gx + dx, my + gy);
                if x >= r.left && x < r.right && y >= r.top && y < r.bottom && px[((y - r.top) * w + x - r.left) as usize] & 0xFF_FFFF == 0xFF_FFFF {
                    f.native += 1;
                }
            }
        }
    }
    f
}

/// At rest: (light minus mark, x10), the window's glyphs relative to the mark, the capture
/// rect, the window's width.
#[cfg(aroot_dev)]
type Rest = ((i32, i32), Vec<(i32, i32)>, RECT, i32);

/// Two monitors of different scale side by side: (left one, right one).
#[cfg(aroot_dev)]
unsafe fn monitor_pair() -> Option<(RECT, RECT)> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<RECT>);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(m, &mut mi).as_bool() {
            v.push(mi.rcMonitor);
        }
        TRUE
    }
    let mut mons: Vec<RECT> = Vec::new();
    let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut mons as *mut _ as isize));
    for a in &mons {
        for b in &mons {
            if a.right == b.left && monitor_dpi(a) != monitor_dpi(b) && a.top.max(b.top) + 420 < a.bottom.min(b.bottom) {
                return Some((*a, *b));
            }
        }
    }
    None
}

/// `--traffic-test`, on the real screen: our own self-drawn test window (always on top, never
/// activated) is moved every step like a fast drag (16 px a step, a composition between steps),
/// across the boundary of two monitors of different scale and back, three times; each step the
/// screen is captured and the plate's close light is compared with where it belongs on the window
/// (measured at rest on each monitor). Child plate and owned plate, with and without a move loop.
/// Blink = a frame with the window but no plate; native = a frame where the window's own button
/// glyphs show.
#[cfg(aroot_dev)]
fn motion_test(dir: &std::path::Path) -> Vec<(bool, String)> {
    use windows::Win32::Graphics::Dwm::DwmFlush;
    let mut res = Vec::new();
    let mut log = String::from("mode,variant,step,x,mark_x,mark_y,err_px,blink,native,seam\n");
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let pair = monitor_pair();
        let (a, b) = match pair {
            Some(p) => p,
            None => {
                let m = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
                let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
                let _ = GetMonitorInfoW(m, &mut mi);
                res.push((true, "motion: no two monitors of different scale side by side: one monitor only".into()));
                (mi.rcMonitor, mi.rcMonitor)
            }
        };
        let (ww, wh) = (560, 200);
        let y = a.top.max(b.top) + 120;
        // Fully on the left monitor .. mostly on the right one (or along one monitor).
        let (x0, x1) = if pair.is_some() { (a.right - ww - 60, a.right + 40) } else { (a.left + 100, a.left + 500) };
        for owned in [false, true] {
            OWNED_ONLY.store(owned, SeqCst);
            let mode = if owned { "owned" } else { "child" };
            // Always on top (nothing of the desktop covers it), never activated.
            let Ok(win) = CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOACTIVATE, w!("ArootTrafficCustom"), w!("Motion test"), WS_OVERLAPPEDWINDOW, x0, y, ww, wh, None, None, Some(hinst.into()), None) else {
                res.push((false, format!("{mode}: cannot create the motion window")));
                continue;
            };
            CUSTOM_DARK.store(false, SeqCst);
            CUSTOM_ACTIVE.store(true, SeqCst);
            let _ = SetWindowPos(win, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            let _ = ShowWindow(win, SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(win);
            sync(&[(win, Kind::SelfDrawn, Want { active: true, ..Want::default() })]);
            let _ = wait(|| snapshot(win).is_some_and(|s| s.2.is_some()));
            idle(400);
            let child = snapshot(win).is_some_and(|s| GetWindowLongW(s.0, GWL_STYLE) as u32 & WS_CHILD.0 != 0);
            res.push((child != owned, format!("{mode}: the plate is a {} of its window", if child { "child" } else { "owned popup" })));
            // At rest on each monitor: where the light belongs relative to the mark, and the
            // window's own glyphs.
            let at_rest = |x: i32| -> Option<Rest> {
                let _ = SetWindowPos(win, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                let _ = RedrawWindow(Some(win), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
                idle(450);
                let _ = DwmFlush();
                let dpi = GetDpiForWindow(win) as i32;
                let pt = |v: i32| v * dpi / 96;
                let mut rc = RECT::default();
                let _ = GetClientRect(win, &mut rc);
                let mut wr = RECT::default();
                let _ = GetWindowRect(win, &mut wr);
                let r = RECT { left: wr.left - 40, top: wr.top - 20, right: wr.right + 80, bottom: wr.top + pt(60) };
                let px = screen_px(r, SRCCOPY | CAPTUREBLT)?;
                let f = read_frame(r, &px, &[]);
                let _ = write_crop(&dir.join(format!("traffic-motion-{}-rest-{x}.png", if OWNED_ONLY.load(SeqCst) { "owned" } else { "child" })), &px, r.right - r.left, RECT { left: 0, top: 0, right: r.right - r.left, bottom: r.bottom - r.top }, 1);
                let plate = snapshot(win).map(|s| s.0).unwrap_or_default();
                let mut pr = RECT::default();
                let _ = GetWindowRect(plate, &mut pr);
                if crate::util::debug() {
                    crate::util::log(&format!("motion rest {x}: {f:?} capture {r:?} plate visible {} at {pr:?} ex {:08X}", IsWindowVisible(plate).as_bool(), GetWindowLongW(plate, GWL_EXSTYLE)));
                }
                let (m, l) = (f.right?, f.light?);
                let glyphs = (0..3).map(|i| (rc.right - pt(46) * i - pt(23) - pt(MARK.0), pt(16) - pt(MARK.1))).collect();
                Some(((l.0 - m.0 * 10, l.1 - m.1 * 10), glyphs, r, wr.right - wr.left))
            };
            let ref_a = at_rest(x0);
            let ref_b = at_rest(x1);
            let (Some((ra, ga, shot_a, wa)), Some((rb, gb, _, wb))) = (ref_a.clone(), ref_b) else {
                res.push((false, format!("{mode}: the plate was not found on the screen at rest ({:?})", ref_a.map(|r| r.0))));
                sync(&[]);
                let _ = DestroyWindow(win);
                continue;
            };
            let _ = shot_a;
            for drag in [false, true] {
                let variant = if drag { "drag" } else { "set" };
                let _ = SetWindowPos(win, None, x0, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                idle(450);
                if drag {
                    // The move loop's start, as Windows announces it for a drag (our own window).
                    windows::Win32::UI::Accessibility::NotifyWinEvent(EVENT_SYSTEM_MOVESIZESTART, win, OBJID_WINDOW.0, 0);
                    idle(20);
                }
                let mut path: Vec<i32> = Vec::new();
                for _ in 0..3 {
                    path.extend((0..=(x1 - x0) / 16).map(|k| x0 + k * 16));
                    path.extend((0..=(x1 - x0) / 16).map(|k| x1 - k * 16));
                }
                let (mut frames, mut blinks, mut natives, mut worst, mut sum, mut off, mut unmeasured) = (0, 0, 0, 0f32, 0f32, 0, 0);
                let (mut flashes, mut worst_seam) = (0, 0);
                let mut worst_shot: Option<(RECT, Vec<u32>)> = None;
                for (k, &x) in path.iter().enumerate() {
                    let _ = SetWindowPos(win, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    pump();
                    let _ = DwmFlush();
                    let mut wr = RECT::default();
                    let _ = GetWindowRect(win, &mut wr);
                    // Tall enough for either scale (the screen may still show the last one).
                    let r = RECT { left: wr.left - 60, top: wr.top - 20, right: wr.right + 120, bottom: wr.top + 240 };
                    let Some(px) = screen_px(r, SRCCOPY | CAPTUREBLT) else { continue };
                    // The glyphs of the size the window has now (the screen may lag a frame).
                    let glyphs = if ((wr.right - wr.left) - wa).abs() <= ((wr.right - wr.left) - wb).abs() { &ga } else { &gb };
                    let f = read_frame(r, &px, glyphs);
                    let Some(m) = f.mark else {
                        off += 1;
                        continue;
                    };
                    frames += 1;
                    let err = f.light.zip(f.right).map(|(l, m)| {
                        let d = (l.0 - m.0 * 10, l.1 - m.1 * 10);
                        let e = |q: (i32, i32)| (((d.0 - q.0) as f32).powi(2) + ((d.1 - q.1) as f32).powi(2)).sqrt() / 10.0;
                        e(ra).min(e(rb))
                    });
                    let blink = f.light.is_none();
                    blinks += blink as i32;
                    natives += (f.native > 0) as i32;
                    let e = err.unwrap_or(0.0);
                    unmeasured += (err.is_none() && !blink) as i32;
                    let flash = f.seam.is_some_and(|d| d > 16);
                    flashes += flash as i32;
                    worst_seam = worst_seam.max(f.seam.unwrap_or(0));
                    sum += e;
                    if e > worst || (blink && worst_shot.is_none()) {
                        worst = worst.max(e);
                        worst_shot = Some((r, px));
                    }
                    log.push_str(&format!("{mode},{variant},{k},{x},{},{},{e:.1},{},{},{}\n", m.0, m.1, blink as i32, f.native, f.seam.unwrap_or(-1)));
                }
                if drag {
                    windows::Win32::UI::Accessibility::NotifyWinEvent(EVENT_SYSTEM_MOVESIZEEND, win, OBJID_WINDOW.0, 0);
                }
                idle(450);
                // At rest again: in place.
                let _ = DwmFlush();
                let mut wr = RECT::default();
                let _ = GetWindowRect(win, &mut wr);
                let r = RECT { left: wr.left - 40, top: wr.top - 20, right: wr.right + 80, bottom: wr.top + 240 };
                let end_px = screen_px(r, SRCCOPY | CAPTUREBLT);
                if let Some(px) = &end_px {
                    let _ = write_crop(&dir.join(format!("traffic-motion-{mode}-{variant}-end.png")), px, r.right - r.left, RECT { left: 0, top: 0, right: r.right - r.left, bottom: r.bottom - r.top }, 1);
                }
                let end = end_px.map(|px| read_frame(r, &px, &ga));
                let end_err = end.and_then(|f| Some((f.right?, f.light?))).map(|(m, l)| (((l.0 - m.0 * 10 - ra.0) as f32).powi(2) + ((l.1 - m.1 * 10 - ra.1) as f32).powi(2)).sqrt() / 10.0);
                if let Some((r, px)) = &worst_shot {
                    let _ = write_crop(&dir.join(format!("traffic-motion-{mode}-{variant}-worst.png")), px, r.right - r.left, RECT { left: 0, top: 0, right: r.right - r.left, bottom: r.bottom - r.top }, 1);
                }
                let mean = sum / frames.max(1) as f32;
                // Child: composed with the window (no lag); owned: a frame behind at most.
                let lag_ok = if owned { true } else { worst <= 2.0 };
                res.push((
                    frames > path.len() as i32 / 2 && blinks == 0 && flashes == 0 && lag_ok && end_err.is_some_and(|e| e <= 1.5),
                    format!("{mode} {variant}: {frames} frames ({off} without the window, {unmeasured} without the right mark): blink frames {blinks}, colour flashes {flashes} (largest seam {worst_seam}), frames with Windows' glyphs showing {natives}, light error mean {mean:.1} px max {worst:.1} px, at rest after {end_err:?} px"),
                ));
            }
            sync(&[]);
            let _ = DestroyWindow(win);
            idle(100);
        }
        OWNED_ONLY.store(false, SeqCst);
        let path = dir.join("traffic-motion.csv");
        let _ = std::fs::write(&path, log);
        res.push((true, format!("motion log {}", path.display())));
    }
    res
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
