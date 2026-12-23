//! Tray host (ADR-009): the notification area lives in the menu bar while aroot hides the
//! Windows taskbar.
//!
//! How it works (the Cairo / RetroBar / ManagedShell method, plain user-mode messaging):
//! - A hidden window of class `Shell_TrayWnd` on its own thread, kept above Explorer's in the
//!   z-order, so `Shell_NotifyIcon` (which finds the first `Shell_TrayWnd`) talks to us.
//! - Every message is forwarded **unchanged and synchronously** to Explorer's real tray window,
//!   so Explorer always has the full state: AppBar traffic (`SHAppBarMessage`, full-screen
//!   detection) keeps working, and if aroot goes away nothing is lost.
//! - Icons are copied into pixels the moment they arrive (the app may destroy its HICON).
//! - We only ever message a tray app's window after a click by the user.
//! - No injection, no hooks, no process handles (exe names come from a Toolhelp snapshot),
//!   no timers while idle: the thread sleeps in GetMessage.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::features::ipc::COPYDATASTRUCT;
use crate::ui::icons::Pixels;
use crate::util::{from_wide, log};

/// Posted to the app's control window when the icon list changed (coalesced).
pub const WM_APP_TRAY: u32 = WM_APP + 61;
const WM_TRAY_REASSERT: u32 = WM_APP + 1;
const WM_TRAY_RESCALE: u32 = WM_APP + 2;
/// Shell mode: the menu bar moved; take its rect (`place`).
const WM_TRAY_PLACE: u32 = WM_APP + 3;
/// Badges and progress for the Dock were turned on or off (`system::taskband`).
const WM_TRAY_TASKBAND: u32 = WM_APP + 4;
const TIMER_REBROADCAST: usize = 1;

const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;
const NIF_MESSAGE: u32 = 0x1;
const NIF_ICON: u32 = 0x2;
const NIF_TIP: u32 = 0x4;
const NIF_STATE: u32 = 0x8;
const NIF_GUID: u32 = 0x20;
/// A balloon notification (szInfo, szInfoTitle, dwInfoFlags, hBalloonIcon).
const NIF_INFO: u32 = 0x10;
/// Discard the balloon if it can't be shown now.
const NIF_REALTIME: u32 = 0x40;
/// dwInfoFlags: the balloon carries its own icon (hBalloonIcon, else hIcon).
const NIIF_USER: u32 = 4;
const NIIF_ICON_MASK: u32 = 0xF;
/// Balloon events a tray app hears (in its callback message), as the taskbar sends them.
pub const NIN_BALLOONTIMEOUT: u32 = WM_USER + 4;
pub const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;
/// Posted to the app's control window when balloons arrived (`take_balloons`).
pub const WM_APP_BALLOON: u32 = WM_APP + 151;
/// Most balloons waiting for the app (a spamming app can't fill memory).
const MAX_BALLOONS: usize = 16;
const NIS_HIDDEN: u32 = 0x1;
const NIN_SELECT: u32 = WM_USER;
const TRAY_SIGNATURE: u32 = 0x3475_3423;
/// Most icons kept, in all and per process (one app can't fill memory or the menu bar).
const MAX_ICONS: usize = 256;
const MAX_ICONS_PER_PROCESS: usize = 32;
/// A balloon's own icon is copied at this size (the banner shows it at 32 DIP).
const BALLOON_ICON_PX: i32 = 64;

#[derive(Clone)]
pub struct TrayIcon {
    /// Our own id for this icon (stable while it exists).
    pub id: u64,
    pub owner: HWND,
    pub uid: u32,
    pub guid: Option<GUID>,
    pub callback: u32,
    pub version: u32,
    pub tip: String,
    pub hidden: bool,
    pub pixels: Option<Arc<Pixels>>,
    pub pid: u32,
    /// Exe name of the owner, lowercase (from a Toolhelp snapshot, no process handle).
    pub exe: String,
    /// Stable key for pins: "exe#uid" or "exe#{guid}".
    pub pin_key: String,
    /// Windows shows this icon on the taskbar (Settings > Taskbar > Other system tray icons).
    pub promoted: bool,
    /// Bumped whenever the picture changes.
    pub gen: u64,
}

impl TrayIcon {
    /// The app's name for a notification banner: the exe name ("discord.exe" -> "Discord"),
    /// or the tooltip's first line up to " - " when it names the app ("Steam - 2 friends").
    pub fn app_name(&self) -> String {
        let stem = self.exe.trim_end_matches(".exe");
        let pretty = {
            let mut c = stem.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => "Unknown".into(),
            }
        };
        let tip = self.tip.lines().next().unwrap_or("").split(" - ").next().unwrap_or("").trim();
        if !stem.is_empty() && !tip.is_empty() && tip.chars().count() <= 32 && tip.to_lowercase().contains(&stem.to_lowercase()) {
            tip.to_string()
        } else {
            pretty
        }
    }

    /// What the menu shows for it: the first line of its tooltip, else the exe name.
    pub fn name(&self) -> String {
        let t = self.tip.lines().next().unwrap_or("").trim().to_string();
        if !t.is_empty() {
            return t;
        }
        let stem = self.exe.trim_end_matches(".exe");
        let mut c = stem.chars();
        match c.next() {
            Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            None => "Unknown".into(),
        }
    }
}

#[derive(Default)]
struct Shared {
    icons: Vec<TrayIcon>,
    next_id: u64,
    next_gen: u64,
}

// HWNDs are plain values here (never dereferenced), safe to move between threads.
unsafe impl Send for Shared {}

static SHARED: Mutex<Shared> = Mutex::new(Shared { icons: Vec::new(), next_id: 1, next_gen: 1 });
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
/// A host thread is starting and has no window yet (`start` doesn't wait for it long).
static STARTING: AtomicBool = AtomicBool::new(false);
static CTRL: AtomicIsize = AtomicIsize::new(0);
static POSTED: AtomicBool = AtomicBool::new(false);
static ICON_PX: AtomicI32 = AtomicI32::new(16);
/// GetTickCount of our own last TaskbarCreated broadcast (one every 10 s at most).
static OWN_BROADCAST: AtomicU32 = AtomicU32::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------- balloon notifications

/// A balloon (`NIF_INFO`) a tray app asked the taskbar to show. Copied the moment it arrives
/// (the app may destroy its icon right after the call).
#[derive(Clone)]
pub struct Balloon {
    /// The tray icon it belongs to (`TrayIcon::id`): clicks are reported through it.
    pub icon: u64,
    /// The app's name (`TrayIcon::app_name`) and exe (lowercase, from the Toolhelp snapshot).
    pub app: String,
    pub exe: String,
    pub title: String,
    pub text: String,
    /// The balloon's own icon, else the tray icon's picture.
    pub pixels: Option<Arc<Pixels>>,
    /// The app took its balloon back (`NIF_INFO` with empty text).
    pub withdraw: bool,
    /// `NIF_REALTIME`: drop it if it can't be shown now (game mode, Focus).
    pub realtime: bool,
}

/// Keep balloons for the app (shell mode, or "Show tray notifications as banners"). Off: the
/// tray thread doesn't even read them (Explorer shows its own toasts).
static BALLOONS_ON: AtomicBool = AtomicBool::new(false);
static BALLOONS: Mutex<Vec<Balloon>> = Mutex::new(Vec::new());
static BALLOON_POSTED: AtomicBool = AtomicBool::new(false);

/// Take balloons (`on`) or leave them to Explorer.
pub fn set_balloons(on: bool) {
    BALLOONS_ON.store(on, Ordering::Relaxed);
    if !on {
        if let Ok(mut b) = BALLOONS.lock() {
            b.clear();
        }
    }
}

/// The balloons that came in since the last call (call on `WM_APP_BALLOON`).
pub fn take_balloons() -> Vec<Balloon> {
    BALLOON_POSTED.store(false, Ordering::Relaxed);
    BALLOONS.lock().map(|mut b| std::mem::take(&mut *b)).unwrap_or_default()
}

fn push_balloon(b: Balloon) {
    if let Ok(mut q) = BALLOONS.lock() {
        if q.len() >= MAX_BALLOONS {
            q.remove(0);
        }
        q.push(b);
    }
    if !BALLOON_POSTED.swap(true, Ordering::Relaxed) {
        let ctrl = HWND(CTRL.load(Ordering::Relaxed) as *mut _);
        if unsafe { PostMessageW(Some(ctrl), WM_APP_BALLOON, WPARAM(0), LPARAM(0)) }.is_err() {
            BALLOON_POSTED.store(false, Ordering::Relaxed);
        }
    }
}

/// Tell the app owning tray icon `icon` what happened to its balloon, the way the taskbar
/// does: `NIN_BALLOONUSERCLICK` (clicked) or `NIN_BALLOONTIMEOUT` (closed by the user). Only
/// ever called for an action of the user (like `click`); an icon that is gone hears nothing.
pub fn balloon_event(icon: u64, ev: u32) {
    let Some(ic) = SHARED.lock().ok().and_then(|s| s.icons.iter().find(|i| i.id == icon).cloned()) else { return };
    if ic.callback == 0 {
        return;
    }
    unsafe {
        if !IsWindow(Some(ic.owner)).as_bool() {
            return;
        }
        if ev == NIN_BALLOONUSERCLICK {
            // The app usually brings its window up: let it take the foreground.
            let _ = AllowSetForegroundWindow(ic.pid);
        }
        let (wp, lp) = if ic.version >= 4 { (0usize, ((ic.uid as u16 as isize) << 16) | ev as u16 as isize) } else { (ic.uid as usize, ev as isize) };
        let _ = PostMessageW(Some(ic.owner), ic.callback, WPARAM(wp), LPARAM(lp));
    }
}

fn tray_hwnd() -> HWND {
    HWND(TRAY_HWND.load(Ordering::Relaxed) as *mut _)
}

pub fn running() -> bool {
    !tray_hwnd().is_invalid()
}

/// Our own TaskbarCreated carries this in wParam (Explorer's has 0 there, and no app reads it):
/// only Explorer's own means that Explorer restarted, also one that comes right after ours.
const OWN_MARK: usize = u32::from_be_bytes(*b"arot") as usize;

/// Is this TaskbarCreated our own broadcast (the apps are asked for their icons, nothing
/// restarted)?
pub fn own_broadcast(wp: WPARAM) -> bool {
    wp.0 == OWN_MARK
}

/// How long Explorer gets to answer a message passed on to it.
const ANSWER_MS: u32 = 4000;
pub const ANSWER: std::time::Duration = std::time::Duration::from_millis(ANSWER_MS as u64);

static EXPLORER: AtomicIsize = AtomicIsize::new(0);

/// Explorer's own `Shell_TrayWnd` (never ours, never another program's window of that class).
/// Cached while it exists.
pub fn explorer_tray() -> HWND {
    let c = HWND(EXPLORER.load(Ordering::Relaxed) as *mut _);
    if !c.is_invalid() && unsafe { IsWindow(Some(c)).as_bool() } {
        return c;
    }
    let h = find_explorer_tray();
    EXPLORER.store(h.0 as isize, Ordering::Relaxed);
    h
}

/// The `Shell_TrayWnd` of the shell's process (the one that owns the desktop window). Any
/// other process could create a window of that class: its pid gets shared memory from us.
fn find_explorer_tray() -> HWND {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let (out, shell) = &mut *(lp.0 as *mut (HWND, u32));
        if crate::system::sysinfo::class_name(h) == "Shell_TrayWnd" && crate::system::sysinfo::window_pid(h) == *shell {
            *out = h;
            return FALSE;
        }
        TRUE
    }
    let shell = crate::system::sysinfo::shell_pid();
    if shell == 0 || shell == unsafe { GetCurrentProcessId() } {
        return HWND::default();
    }
    let mut found = (HWND::default(), shell);
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut found as *mut _ as isize));
    }
    found.0
}

/// Start hosting (once). `icon_px` = icon size in pixels (16 DIP at the menu bar's scale).
pub fn start(ctrl: HWND, icon_px: i32) {
    if running() || STARTING.swap(true, Ordering::AcqRel) {
        return;
    }
    CTRL.store(ctrl.0 as isize, Ordering::Relaxed);
    ICON_PX.store(icon_px.clamp(16, 64), Ordering::Relaxed);
    // A check posted to a host that closed before reading it.
    REASSERT_POSTED.store(false, Ordering::Release);
    let (tx, rx) = std::sync::mpsc::channel::<bool>();
    let spawned = std::thread::Builder::new().name("aroot-tray".into()).spawn(move || unsafe {
        let msg = RegisterWindowMessageW(w!("TaskbarCreated"));
        TASKBAR_CREATED.store(msg, Ordering::Relaxed);
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: w!("Shell_TrayWnd"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let create = || CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, w!("Shell_TrayWnd"), w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(hinst.into()), None);
        // A host stopped just before may unregister the (shared) class right after our
        // RegisterClassExW found it still there: register again and retry once.
        let h = match create().or_else(|_| {
            RegisterClassExW(&wc);
            create()
        }) {
            Ok(h) => h,
            Err(e) => {
                log(&format!("tray host: cannot create window: {e}"));
                STARTING.store(false, Ordering::Release);
                let _ = tx.send(false);
                return;
            }
        };
        TRAY_HWND.store(h.0 as isize, Ordering::Relaxed);
        STARTING.store(false, Ordering::Release);
        mirror_explorer_rect(h);
        take_first_place(h);
        if !we_are_first(h) {
            log("tray host: could not become the first Shell_TrayWnd");
        }
        let _ = tx.send(true);
        crate::system::taskband::sync(h);
        // Apps (re)add their icons to whichever Shell_TrayWnd is first: now us.
        broadcast_created();
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        // Only if still ours: `stop()` already cleared it, and a `start()` right after may have
        // stored the next host's window. (The class stays registered while that one exists:
        // UnregisterClassW then fails, harmlessly.)
        let _ = TRAY_HWND.compare_exchange(h.0 as isize, 0, Ordering::Relaxed, Ordering::Relaxed);
        let _ = UnregisterClassW(w!("Shell_TrayWnd"), Some(hinst.into()));
    });
    // `thread::spawn` would panic here (and a panic ends the shell): Explorer keeps the icons.
    if spawned.is_err() {
        STARTING.store(false, Ordering::Release);
        log("tray host: cannot start its thread");
        return;
    }
    // Never wait long on the thread (its window setup touches Explorer's taskbar).
    match rx.recv_timeout(std::time::Duration::from_secs(2)) {
        Ok(true) => log("tray host: running"),
        Ok(false) => {}
        Err(_) => log("tray host: still starting after 2 s; going on without waiting"),
    }
}

/// Stop hosting: our window goes, Shell_NotifyIcon finds Explorer's again (it has every icon).
/// `running()` is false from here on, so a `start()` right after starts a new host instead of
/// finding the closing one (which only forwards to Explorer until it is gone).
pub fn stop() {
    let h = HWND(TRAY_HWND.swap(0, Ordering::Relaxed) as *mut _);
    if !h.is_invalid() {
        unsafe {
            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    if let Ok(mut s) = SHARED.lock() {
        s.icons.clear();
    }
}

/// The menu bar's scale changed: icons are copied at `icon_px` from now on. The stored ones were
/// copied at the old size and their HICONs may be gone, so the apps are asked to send them again
/// (a TaskbarCreated broadcast, coalesced by a short timer on the tray thread).
pub fn set_icon_px(icon_px: i32) {
    let px = icon_px.clamp(16, 64);
    if ICON_PX.swap(px, Ordering::Relaxed) == px {
        return;
    }
    let h = tray_hwnd();
    if !h.is_invalid() {
        unsafe {
            let _ = PostMessageW(Some(h), WM_TRAY_RESCALE, WPARAM(0), LPARAM(0));
        }
    }
}

/// A `WM_TRAY_REASSERT` is on its way (a burst of foreground changes posts one).
static REASSERT_POSTED: AtomicBool = AtomicBool::new(false);

/// Keep our window first among the `Shell_TrayWnd`s (called on foreground changes: an event,
/// never a timer). Cheap and idempotent: at most one check is queued, and the tray thread only
/// acts when Explorer's window got in front. Safe to skip (game mode): the next call catches up.
pub fn reassert() {
    let h = tray_hwnd();
    if !h.is_invalid() && !REASSERT_POSTED.swap(true, Ordering::AcqRel) {
        let posted = unsafe { PostMessageW(Some(h), WM_TRAY_REASSERT, WPARAM(0), LPARAM(0)) }.is_ok();
        if !posted {
            REASSERT_POSTED.store(false, Ordering::Release);
        }
    }
}

/// Shell mode: the menu bar's rect changed (`crate::shell::tray::set_rects`); the host takes it.
pub fn place() {
    let h = tray_hwnd();
    if !h.is_invalid() {
        unsafe {
            let _ = PostMessageW(Some(h), WM_TRAY_PLACE, WPARAM(0), LPARAM(0));
        }
    }
}

/// `taskband::set_on` changed something: its window lives on the tray thread.
pub fn sync_taskband() {
    let h = tray_hwnd();
    if !h.is_invalid() {
        unsafe {
            let _ = PostMessageW(Some(h), WM_TRAY_TASKBAND, WPARAM(0), LPARAM(0));
        }
    }
}

/// Our id of the icon an app names by window + id or by GUID (shell mode's icon-rect answers).
pub(crate) fn icon_id_for(owner: HWND, uid: u32, guid: Option<GUID>) -> Option<u64> {
    let s = SHARED.lock().ok()?;
    s.icons
        .iter()
        .find(|i| match (guid, i.guid) {
            (Some(a), Some(b)) => a == b,
            _ => i.owner == owner && i.uid == uid,
        })
        .map(|i| i.id)
}

/// Every icon we know, hidden ones included (checks).
#[cfg(aroot_dev)]
pub fn all_icons() -> Vec<TrayIcon> {
    SHARED.lock().map(|s| s.icons.clone()).unwrap_or_default()
}

/// The icons people can use: not hidden, with a picture, and with a callback message (an
/// icon we only ever saw modified has none: a click on it could never reach its app).
pub fn icons() -> Vec<TrayIcon> {
    let Ok(mut s) = SHARED.lock() else { return Vec::new() };
    // An app that crashed or was killed never deletes its icon: drop it once its window is gone
    // (Explorer does the same when the pointer passes over it).
    s.icons.retain(|i| unsafe { IsWindow(Some(i.owner)).as_bool() });
    s.icons.iter().filter(|i| !i.hidden && i.pixels.is_some() && i.callback != 0).cloned().collect()
}

/// The second click of a double click (the first was sent by `click`): the shell sends
/// WM_LBUTTONDBLCLK then WM_LBUTTONUP. Most tray apps open their window on it.
pub fn dbl(id: u64, anchor: POINT) {
    let Some(ic) = SHARED.lock().ok().and_then(|s| s.icons.iter().find(|i| i.id == id).cloned()) else { return };
    if ic.callback == 0 {
        return;
    }
    unsafe {
        let _ = AllowSetForegroundWindow(ic.pid);
    }
    for ev in [WM_LBUTTONDBLCLK, WM_LBUTTONUP] {
        let (wp, lp) = if ic.version >= 4 {
            (((anchor.y as u16 as usize) << 16) | anchor.x as u16 as usize, ((ic.uid as u16 as isize) << 16) | ev as u16 as isize)
        } else {
            (ic.uid as usize, ev as isize)
        };
        unsafe {
            let _ = PostMessageW(Some(ic.owner), ic.callback, WPARAM(wp), LPARAM(lp));
        }
    }
}

/// The user clicked icon `id` (left = its main action, right = its menu). `anchor` = the
/// icon's lower-left corner on screen (version-4 apps place their menu there).
pub fn click(id: u64, right: bool, anchor: POINT) {
    let Some(ic) = SHARED.lock().ok().and_then(|s| s.icons.iter().find(|i| i.id == id).cloned()) else { return };
    unsafe {
        if !IsWindow(Some(ic.owner)).as_bool() {
            return;
        }
        // The app may bring up a window or a menu: let it take the foreground.
        let _ = AllowSetForegroundWindow(ic.pid);
        let send = |ev: u32| {
            let (wp, lp) = if ic.version >= 4 {
                (((anchor.y as u16 as usize) << 16) | anchor.x as u16 as usize, ((ic.uid as u16 as isize) << 16) | ev as u16 as isize)
            } else {
                (ic.uid as usize, ev as isize)
            };
            let _ = PostMessageW(Some(ic.owner), ic.callback, WPARAM(wp), LPARAM(lp));
        };
        if ic.callback == 0 {
            return;
        }
        if right {
            send(WM_RBUTTONDOWN);
            send(WM_RBUTTONUP);
            if ic.version >= 3 {
                send(WM_CONTEXTMENU);
            }
        } else {
            send(WM_LBUTTONDOWN);
            send(WM_LBUTTONUP);
            if ic.version >= 3 {
                send(NIN_SELECT);
            }
        }
    }
}

/// A double click, the way the shell reports one: down, up, (select), double-click, up.
/// Most tray apps open their main window on this.
#[cfg(aroot_dev)]
pub fn double_click(id: u64, anchor: POINT) {
    click(id, false, anchor);
    let Some(ic) = SHARED.lock().ok().and_then(|s| s.icons.iter().find(|i| i.id == id).cloned()) else { return };
    if ic.callback == 0 {
        return;
    }
    let send = |ev: u32| {
        let (wp, lp) = if ic.version >= 4 {
            (((anchor.y as u16 as usize) << 16) | anchor.x as u16 as usize, ((ic.uid as u16 as isize) << 16) | ev as u16 as isize)
        } else {
            (ic.uid as usize, ev as isize)
        };
        unsafe {
            let _ = PostMessageW(Some(ic.owner), ic.callback, WPARAM(wp), LPARAM(lp));
        }
    };
    send(WM_LBUTTONDBLCLK);
    send(WM_LBUTTONUP);
}

fn notify_app() {
    if !POSTED.swap(true, Ordering::Relaxed) {
        let ctrl = HWND(CTRL.load(Ordering::Relaxed) as *mut _);
        unsafe {
            let _ = PostMessageW(Some(ctrl), WM_APP_TRAY, WPARAM(0), LPARAM(0));
        }
    }
}

/// The app read the list (call when handling WM_APP_TRAY): later changes post again.
pub fn ack() {
    POSTED.store(false, Ordering::Relaxed);
}

/// Crash cleanup: will an `SHAppBarMessage` get an answer? It goes to the first `Shell_TrayWnd`:
/// fine when that is not our host (none, or Explorer's back in front), or when the host's thread
/// still answers (it may be the thread that crashed). Waits half a second at most, for Explorer
/// to take its place in front again. No allocation.
pub fn appbar_reachable() -> bool {
    let host = HWND(TRAY_HWND.load(Ordering::Relaxed) as *mut _);
    for _ in 0..5 {
        unsafe {
            if host.is_invalid() || !IsWindow(Some(host)).as_bool() || !we_are_first(host) {
                return true;
            }
            let mut res = 0usize;
            if SendMessageTimeoutW(host, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG | SMTO_BLOCK, 100, Some(&mut res)).0 != 0 {
                return true;
            }
        }
    }
    false
}

/// Is our window the one `Shell_NotifyIcon` finds (the first `Shell_TrayWnd`)?
unsafe fn we_are_first(ours: HWND) -> bool {
    FindWindowW(w!("Shell_TrayWnd"), None).map(|h| h == ours).unwrap_or(false)
}

/// Explorer's taskbar sits in a higher z-order band than any window we can raise, so instead it
/// goes to the bottom (it is hidden while aroot runs; `restore_taskbar` makes it topmost again).
/// This is what ManagedShell does.
unsafe fn take_first_place(ours: HWND) {
    let ex = explorer_tray();
    if !ex.is_invalid() {
        // Asynchronous: a hung Explorer can't hold this thread (ours goes on top below anyway).
        let _ = SetWindowPos(ex, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS);
    }
    let _ = SetWindowPos(ours, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
}

unsafe fn broadcast_created() {
    OWN_BROADCAST.store(GetTickCount().max(1), Ordering::Relaxed);
    let msg = TASKBAR_CREATED.load(Ordering::Relaxed);
    let _ = PostMessageW(Some(HWND_BROADCAST), msg, WPARAM(OWN_MARK), LPARAM(0));
}

/// Same rectangle as Explorer's taskbar: apps that measure `Shell_TrayWnd` get its answer. In
/// shell mode (no Explorer) the menu bar's.
unsafe fn mirror_explorer_rect(h: HWND) {
    let ex = explorer_tray();
    let mut r = RECT::default();
    let own = if ex.is_invalid() && crate::shell::is_shell() { crate::shell::tray::host_rect() } else { None };
    if let Some(r) = own {
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE);
    } else if !ex.is_invalid() && GetWindowRect(ex, &mut r).is_ok() {
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE);
    } else {
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
    }
}

/// Pass a message on to Explorer's tray, unchanged. Sent messages wait for its answer.
unsafe fn forward(msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ex = explorer_tray();
    if ex.is_invalid() {
        return LRESULT(0);
    }
    if (InSendMessageEx(None) & ISMEX_SEND) != 0 || msg == WM_COPYDATA {
        let mut res = 0usize;
        let ok = SendMessageTimeoutW(ex, msg, wp, lp, SMTO_ABORTIFHUNG | SMTO_NORMAL, ANSWER_MS, Some(&mut res));
        if ok.0 == 0 {
            return LRESULT(0);
        }
        LRESULT(res as isize)
    } else {
        let _ = PostMessageW(Some(ex), msg, wp, lp);
        LRESULT(0)
    }
}

/// `SHAppBarMessage` called by aroot itself (menu bar and Dock AppBars). shell32 finds our
/// `Shell_TrayWnd` first, sees that it lives in this process, and passes the block that carries
/// the answer (QUERYPOS / SETPOS rectangles) as an in-process value instead of a shared-memory
/// handle. Explorer can't open that, so it silently ignored our SETPOS and the menu bar reserved
/// no space. Re-share the block for Explorer (`SHAllocShared` into its process), forward, and copy
/// Explorer's answer back. Layout of the 64-byte message (x64): APPBARDATA3264 (40 bytes),
/// dwMessage, padding, hSharedMemory at 48, process id at 56 (the process the handle is valid in).
///
/// Only while aroot itself is inside `SHAppBarMessage` for that very window
/// (`shell::appbar_call_for`): another process can't get us to read or write through a handle
/// it picked.
unsafe fn forward_own_appbar(wp: WPARAM, cds: &COPYDATASTRUCT) -> Option<LRESULT> {
    use windows::Win32::UI::Shell::{SHAllocShared, SHFreeShared, SHLockShared, SHUnlockShared};
    const OFF_SHARED: usize = 48;
    const OFF_PID: usize = 56;
    const ABD_SIZE: usize = 40;
    if cds.cbData < 64 || cds.lpData.is_null() {
        return None;
    }
    let msg = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
    let hs = u64::from_le_bytes(msg[OFF_SHARED..OFF_SHARED + 8].try_into().ok()?);
    let pid = u32::from_le_bytes(msg[OFF_PID..OFF_PID + 4].try_into().ok()?);
    let me = GetCurrentProcessId();
    let appbar = HWND(wp.0 as *mut _);
    if hs == 0 || pid != me || crate::system::sysinfo::window_pid(appbar) != me || !crate::system::shell::appbar_call_for(appbar) {
        return None;
    }
    // A real handle (duplicated into us by an external caller's shell32) is forwarded as it is.
    let mut flags = 0u32;
    if GetHandleInformation(HANDLE(hs as *mut _), &mut flags).is_ok() {
        return None;
    }
    let ex = explorer_tray();
    if ex.is_invalid() {
        return None;
    }
    let ex_pid = crate::system::sysinfo::window_pid(ex);
    let local = SHLockShared(HANDLE(hs as *mut _), me);
    if local.is_null() {
        return None;
    }
    let shared = SHAllocShared(Some(local as *const _), ABD_SIZE as u32, ex_pid);
    if shared.is_invalid() {
        let _ = SHUnlockShared(local);
        return None;
    }
    let mut copy = msg.to_vec();
    copy[OFF_SHARED..OFF_SHARED + 8].copy_from_slice(&(shared.0 as u64).to_le_bytes());
    copy[OFF_PID..OFF_PID + 4].copy_from_slice(&ex_pid.to_le_bytes());
    let fwd = COPYDATASTRUCT { dwData: 0, cbData: cds.cbData, lpData: copy.as_mut_ptr() as *mut _ };
    let mut res = 0usize;
    let ok = SendMessageTimeoutW(ex, WM_COPYDATA, wp, LPARAM(&fwd as *const _ as isize), SMTO_ABORTIFHUNG | SMTO_NORMAL, ANSWER_MS, Some(&mut res));
    let back = SHLockShared(shared, ex_pid);
    if !back.is_null() {
        std::ptr::copy_nonoverlapping(back as *const u8, local as *mut u8, ABD_SIZE);
        let _ = SHUnlockShared(back);
    }
    let _ = SHFreeShared(shared, ex_pid);
    let _ = SHUnlockShared(local);
    Some(LRESULT(if ok.0 == 0 { 0 } else { res as isize }))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COPYDATA => {
            // Any process can send this: no block means nothing to read or forward.
            let Some(cds) = (lp.0 as *const COPYDATASTRUCT).as_ref() else { return LRESULT(0) };
            // A host that is stopping (`stop()` cleared TRAY_HWND) records nothing more.
            if cds.dwData == 1 && !cds.lpData.is_null() && cds.cbData > 0 && hwnd == tray_hwnd() {
                let data = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
                let ours = on_notify(data);
                // Explorer keeps the full state too (its answer is not what the app gets). The one
                // change: a balloon Aroot shows as a banner reaches Explorer without its NIF_INFO
                // flag, so it does not pop up twice (the icon itself is passed on as it is).
                if let Some(mut copy) = without_balloon(data) {
                    let c2 = COPYDATASTRUCT { dwData: cds.dwData, cbData: copy.len() as u32, lpData: copy.as_mut_ptr() as *mut _ };
                    let _ = forward(msg, wp, LPARAM(&c2 as *const _ as isize));
                } else {
                    let _ = forward(msg, wp, lp);
                }
                return LRESULT(ours as isize);
            }
            // Shell mode: nobody else answers icon rectangles and AppBar calls (ADR-022).
            if crate::shell::is_shell() && matches!(cds.dwData, 0 | 3) && hwnd == tray_hwnd() {
                let data = if cds.lpData.is_null() { &[][..] } else { std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize) };
                let r = if cds.dwData == 3 { crate::shell::tray::icon_rect_answer(data, &icon_id_for) } else { crate::shell::tray::appbar_answer(data) };
                return LRESULT(r);
            }
            // Aroot's own AppBar calls need their answer block re-shared for Explorer.
            if cds.dwData == 0 {
                if let Some(r) = forward_own_appbar(wp, cds) {
                    return r;
                }
            }
            // AppBar messages (0), icon rectangles (3) and anything else: Explorer's answer.
            forward(msg, wp, lp)
        }
        WM_TRAY_REASSERT => {
            REASSERT_POSTED.store(false, Ordering::Release);
            if !we_are_first(hwnd) {
                // Explorer came back in front (it re-asserts itself now and then): take the place
                // back, and have the apps re-add what they sent it meanwhile (at most every 10 s).
                take_first_place(hwnd);
                let last = OWN_BROADCAST.load(Ordering::Relaxed);
                if we_are_first(hwnd) && (last == 0 || GetTickCount().wrapping_sub(last) > 10_000) {
                    broadcast_created();
                }
            }
            LRESULT(0)
        }
        WM_TRAY_RESCALE => {
            // Several scale changes in a row end in one broadcast.
            SetTimer(Some(hwnd), TIMER_REBROADCAST, 1000, None);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_REBROADCAST => {
            let _ = KillTimer(Some(hwnd), TIMER_REBROADCAST);
            mirror_explorer_rect(hwnd);
            take_first_place(hwnd);
            broadcast_created();
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_TRAY_PLACE => {
            mirror_explorer_rect(hwnd);
            LRESULT(0)
        }
        WM_TRAY_TASKBAND => {
            // (A host that is stopping takes nothing new on.)
            if hwnd == tray_hwnd() {
                // Turned on: the apps hear TaskbarCreated and find it.
                if crate::system::taskband::sync(hwnd) {
                    broadcast_created();
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            crate::system::taskband::close(hwnd);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        m if m == TASKBAR_CREATED.load(Ordering::Relaxed) && m != 0 => {
            if !own_broadcast(wp) {
                // Explorer restarted: its new tray window is above ours and got the icons.
                // Take the first place back, then ask every app to add its icons again.
                log("tray host: Explorer restarted, taking the tray back");
                if let Ok(mut s) = SHARED.lock() {
                    s.icons.clear();
                }
                notify_app();
                SetTimer(Some(hwnd), TIMER_REBROADCAST, 2000, None);
            }
            LRESULT(0)
        }
        // Private shell messages other apps send to the taskbar (WM_COMMAND "show desktop",
        // WM_USER+n): Explorer's to answer.
        WM_COMMAND => forward(msg, wp, lp),
        m if (WM_USER..0x8000).contains(&m) => forward(msg, wp, lp),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ---------------------------------------------------------------- Shell_NotifyIcon data

fn rd_u32(d: &[u8], off: usize) -> Option<u32> {
    d.get(off..off + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn rd_wstr(d: &[u8], off: usize, chars: usize) -> String {
    let end = (off + chars * 2).min(d.len());
    if off >= end {
        return String::new();
    }
    let w: Vec<u16> = d[off..end].as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
    from_wide(&w)
}

fn rd_guid(d: &[u8], off: usize) -> Option<GUID> {
    let b = d.get(off..off + 16)?;
    Some(GUID::from_values(
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        u16::from_le_bytes([b[4], b[5]]),
        u16::from_le_bytes([b[6], b[7]]),
        [b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]],
    ))
}

/// A Shell_NotifyIcon call (SHELLTRAYDATA: signature, NIM_*, then NOTIFYICONDATA with 32-bit
/// handles). Returns what the app's Shell_NotifyIcon returns.
/// The notify block without its balloon (NIF_INFO cleared) when Aroot takes balloons and this
/// one carries one; None = forward the block as it is.
fn without_balloon(d: &[u8]) -> Option<Vec<u8>> {
    if !BALLOONS_ON.load(Ordering::Relaxed) || rd_u32(d, 0) != Some(TRAY_SIGNATURE) {
        return None;
    }
    let flags = rd_u32(d, 8 + 12)?;
    if flags & NIF_INFO == 0 {
        return None;
    }
    let mut copy = d.to_vec();
    copy[20..24].copy_from_slice(&(flags & !NIF_INFO).to_le_bytes());
    Some(copy)
}

fn on_notify(d: &[u8]) -> bool {
    if rd_u32(d, 0) != Some(TRAY_SIGNATURE) {
        return false;
    }
    let Some(nim) = rd_u32(d, 4) else { return false };
    let n = &d[8.min(d.len())..];
    // NOTIFYICONDATA32 offsets.
    let owner = rd_u32(n, 4).map(|v| HWND(v as i32 as isize as *mut _)).unwrap_or_default();
    let uid = rd_u32(n, 8).unwrap_or(0);
    let flags = rd_u32(n, 12).unwrap_or(0);
    let guid = if flags & NIF_GUID != 0 { rd_guid(n, 936).filter(|g| *g != GUID::zeroed()) } else { None };
    // An icon added with a GUID may later be addressed by window + id (and the other way round).
    let same = |i: &TrayIcon| match (guid, i.guid) {
        (Some(a), Some(b)) => a == b,
        _ => i.owner == owner && i.uid == uid,
    };
    // The slow parts (rasterizing, Toolhelp, registry) run before the lock is taken: the app
    // thread reads the list under it. Only this thread adds or changes icons.
    let pixels = if matches!(nim, NIM_ADD | NIM_MODIFY) && flags & NIF_ICON != 0 {
        // Copied now: the app may destroy this HICON right after the call.
        match rd_u32(n, 20).unwrap_or(0) {
            0 => None,
            h => icon_pixels(HICON(h as i32 as isize as *mut _), ICON_PX.load(Ordering::Relaxed)),
        }
    } else {
        None
    };
    // A balloon (only read when the app takes them): its own icon is copied now, larger.
    let balloon = flags & NIF_INFO != 0 && matches!(nim, NIM_ADD | NIM_MODIFY) && BALLOONS_ON.load(Ordering::Relaxed);
    let balloon_px = if balloon && rd_u32(n, 932).unwrap_or(0) & NIIF_ICON_MASK == NIIF_USER {
        let own = if rd_u32(n, 0).unwrap_or(0) >= 956 { rd_u32(n, 952).unwrap_or(0) } else { 0 };
        let h = if own != 0 { own } else { rd_u32(n, 20).unwrap_or(0) };
        (h != 0).then(|| icon_pixels(HICON(h as i32 as isize as *mut _), BALLOON_ICON_PX)).flatten()
    } else {
        None
    };
    let known = SHARED.lock().is_ok_and(|s| s.icons.iter().any(same));
    // Unknown icon (also a MODIFY for one added before we started): who owns it.
    let owner_info = (!known && matches!(nim, NIM_ADD | NIM_MODIFY)).then(|| {
        let pid = crate::system::sysinfo::window_pid(owner);
        let exe = exe_name(pid);
        let promoted = is_promoted(&exe);
        (pid, exe, promoted)
    });
    let Ok(mut s) = SHARED.lock() else { return false };
    let pos = s.icons.iter().position(same);
    match nim {
        NIM_DELETE => {
            if let Some(p) = pos {
                let gone = s.icons.remove(p);
                drop(s);
                notify_app();
                // Its balloon goes with it (the taskbar hides it too); the app is not messaged.
                if BALLOONS_ON.load(Ordering::Relaxed) {
                    push_balloon(Balloon { icon: gone.id, app: String::new(), exe: gone.exe, title: String::new(), text: String::new(), pixels: None, withdraw: true, realtime: false });
                }
            }
            true
        }
        NIM_SETVERSION => {
            if let Some(p) = pos {
                s.icons[p].version = rd_u32(n, 800).unwrap_or(0);
            }
            true
        }
        NIM_ADD | NIM_MODIFY => {
            // The bar only redraws for what it shows (picture, hidden, clickable): many apps
            // update just the tooltip every second (meters, Steam), which is stored silently.
            let mut changed = nim == NIM_ADD;
            let p = match pos {
                Some(p) => p,
                None => {
                    // None only if the list was cleared between the two locks (`stop()`, Explorer
                    // restart): rare enough to look the owner up under the lock.
                    let (pid, exe, promoted) = owner_info.unwrap_or_else(|| {
                        let pid = crate::system::sysinfo::window_pid(owner);
                        let exe = exe_name(pid);
                        let promoted = is_promoted(&exe);
                        (pid, exe, promoted)
                    });
                    if s.icons.len() >= MAX_ICONS || s.icons.iter().filter(|i| i.pid == pid).count() >= MAX_ICONS_PER_PROCESS {
                        // Explorer still gets it (forwarded); we keep no more.
                        return false;
                    }
                    let id = s.next_id;
                    s.next_id += 1;
                    let key = match guid {
                        Some(g) => format!("{exe}#{g:?}").to_lowercase(),
                        None => format!("{exe}#{uid}"),
                    };
                    s.icons.push(TrayIcon {
                        id,
                        owner,
                        uid,
                        guid,
                        callback: 0,
                        version: 0,
                        tip: String::new(),
                        hidden: false,
                        pixels: None,
                        pid,
                        exe,
                        pin_key: key,
                        promoted,
                        gen: 0,
                    });
                    changed = true;
                    s.icons.len() - 1
                }
            };
            if flags & NIF_MESSAGE != 0 {
                let cb = rd_u32(n, 16).unwrap_or(0);
                changed |= s.icons[p].callback != cb;
                s.icons[p].callback = cb;
            }
            if flags & NIF_TIP != 0 {
                s.icons[p].tip = rd_wstr(n, 24, 128);
            }
            if flags & NIF_STATE != 0 {
                let (st, mask) = (rd_u32(n, 280).unwrap_or(0), rd_u32(n, 284).unwrap_or(0));
                if mask & NIS_HIDDEN != 0 {
                    let hidden = st & NIS_HIDDEN != 0;
                    changed |= s.icons[p].hidden != hidden;
                    s.icons[p].hidden = hidden;
                }
            }
            if let Some(px) = pixels {
                // The same picture again (most MODIFYs carry an unchanged icon) keeps its gen.
                let same_px = s.icons[p].pixels.as_ref().is_some_and(|o| o.w == px.w && o.h == px.h && o.data == px.data);
                if !same_px {
                    s.icons[p].pixels = Some(Arc::new(px));
                    s.next_gen += 1;
                    s.icons[p].gen = s.next_gen;
                    changed = true;
                }
            }
            let note = balloon.then(|| {
                let ic = &s.icons[p];
                Balloon {
                    icon: ic.id,
                    app: ic.app_name(),
                    exe: ic.exe.clone(),
                    title: rd_wstr(n, 804, 64),
                    text: rd_wstr(n, 288, 256),
                    pixels: balloon_px.map(Arc::new).or_else(|| ic.pixels.clone()),
                    withdraw: false,
                    realtime: flags & NIF_REALTIME != 0,
                }
            });
            drop(s);
            if changed {
                notify_app();
            }
            if let Some(mut b) = note {
                b.withdraw = b.text.trim().is_empty();
                push_balloon(b);
            }
            true
        }
        _ => true,
    }
}

/// Exe name of a process from a Toolhelp snapshot (no handle is opened: some tray apps belong
/// to anti-cheat software). One snapshot serves for about a second: after a TaskbarCreated
/// broadcast every app re-adds its icons at once. A pid it doesn't have takes a new one.
fn exe_name(pid: u32) -> String {
    static CACHE: Mutex<Option<(u32, HashMap<u32, String>)>> = Mutex::new(None);
    if pid == 0 {
        return String::new();
    }
    let now = unsafe { GetTickCount() };
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((t, m)) = c.as_ref() {
        if now.wrapping_sub(*t) < 1000 {
            if let Some(e) = m.get(&pid) {
                return e.clone();
            }
        }
    }
    let m = process_names();
    let out = m.get(&pid).cloned().unwrap_or_default();
    *c = Some((now, m));
    out
}

/// pid -> lowercase exe name of every process.
fn process_names() -> HashMap<u32, String> {
    let mut out = HashMap::new();
    crate::system::sysinfo::each_process(|pid, _, exe| {
        out.insert(pid, exe.to_lowercase());
    });
    out
}

/// Windows 11 "Other system tray icons": HKCU\Control Panel\NotifyIconSettings\<id> has
/// ExecutablePath and IsPromoted (= shown on the taskbar). Read when an icon first appears.
fn is_promoted(exe: &str) -> bool {
    static CACHE: Mutex<Option<(u32, HashMap<String, bool>)>> = Mutex::new(None);
    if exe.is_empty() {
        return false;
    }
    let now = unsafe { GetTickCount() };
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let stale = c.as_ref().is_none_or(|(t, m)| now.wrapping_sub(*t) > 5000 && !m.contains_key(exe));
    if stale {
        *c = Some((now, read_promoted()));
    }
    c.as_ref().and_then(|(_, m)| m.get(exe).copied()).unwrap_or(false)
}

fn read_promoted() -> HashMap<String, bool> {
    let mut out = HashMap::new();
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, w!("Control Panel\\NotifyIconSettings"), None, KEY_READ, &mut key) != ERROR_SUCCESS {
            return out;
        }
        for i in 0.. {
            let mut name = [0u16; 64];
            let mut nlen = name.len() as u32;
            if RegEnumKeyExW(key, i, Some(PWSTR(name.as_mut_ptr())), &mut nlen, None, None, None, None) != ERROR_SUCCESS {
                break;
            }
            let sub = HSTRING::from_wide(&name[..nlen as usize]);
            let mut path = [0u16; 520];
            let mut plen = (path.len() * 2) as u32;
            if RegGetValueW(key, &sub, w!("ExecutablePath"), RRF_RT_REG_SZ, None, Some(path.as_mut_ptr() as *mut _), Some(&mut plen)) != ERROR_SUCCESS {
                continue;
            }
            let p = from_wide(&path);
            let exe = p.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
            let mut v = 0u32;
            let mut vlen = 4u32;
            let promoted = RegGetValueW(key, &sub, w!("IsPromoted"), RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as *mut _), Some(&mut vlen)) == ERROR_SUCCESS && v != 0;
            let e = out.entry(exe).or_insert(false);
            *e |= promoted;
        }
        let _ = RegCloseKey(key);
    }
    out
}

/// HICON -> premultiplied BGRA at `size` px (alpha icons as they are; old mask icons get their
/// alpha from the mask).
pub(crate) fn icon_pixels(hicon: HICON, size: i32) -> Option<Pixels> {
    unsafe {
        let mut ii = ICONINFO::default();
        GetIconInfo(hicon, &mut ii).ok()?;
        if !ii.hbmColor.is_invalid() {
            let _ = DeleteObject(ii.hbmColor.into());
        }
        if !ii.hbmMask.is_invalid() {
            let _ = DeleteObject(ii.hbmMask.into());
        }
        let draw = |flags: DI_FLAGS| -> Option<Vec<u8>> {
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size,
                    biHeight: -size,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let mut bits = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            let old = SelectObject(dc, bmp.into());
            let ok = DrawIconEx(dc, 0, 0, hicon, size, size, 0, None, flags).is_ok();
            let _ = GdiFlush();
            let data = std::slice::from_raw_parts(bits as *const u8, (size * size * 4) as usize).to_vec();
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(dc);
            ok.then_some(data)
        };
        let mut data = draw(DI_NORMAL)?;
        if !data.as_chunks::<4>().0.iter().any(|p| p[3] != 0) {
            // No alpha channel: opaque where the mask is black.
            let mask = draw(DI_MASK)?;
            for (p, m) in data.as_chunks_mut::<4>().0.iter_mut().zip(mask.as_chunks::<4>().0) {
                if m[0] < 128 {
                    p[3] = 255;
                } else {
                    p[0] = 0;
                    p[1] = 0;
                    p[2] = 0;
                    p[3] = 0;
                }
            }
        }
        if !data.as_chunks::<4>().0.iter().any(|p| p[3] != 0) {
            return None;
        }
        Some(Pixels { w: size as u32, h: size as u32, data, bbox: (0, 0, size as u32, size as u32), full: false })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_own_broadcast_carries_the_mark() {
        assert!(own_broadcast(WPARAM(OWN_MARK)));
        assert!(!own_broadcast(WPARAM(0)), "Explorer's");
    }

    #[test]
    fn balloons_reach_explorer_without_nif_info_only_while_aroot_takes_them() {
        let mut d = vec![0u8; 8 + 956];
        d[0..4].copy_from_slice(&TRAY_SIGNATURE.to_le_bytes());
        d[4..8].copy_from_slice(&NIM_MODIFY.to_le_bytes());
        d[20..24].copy_from_slice(&(NIF_INFO | NIF_ICON | NIF_TIP).to_le_bytes());
        set_balloons(true);
        let copy = without_balloon(&d).expect("stripped");
        assert_eq!(rd_u32(&copy, 20), Some(NIF_ICON | NIF_TIP));
        assert_eq!(copy.len(), d.len());
        // No balloon in the block: passed on as it is.
        let mut plain = d.clone();
        plain[20..24].copy_from_slice(&NIF_ICON.to_le_bytes());
        assert!(without_balloon(&plain).is_none());
        set_balloons(false);
        assert!(without_balloon(&d).is_none());
    }
}
