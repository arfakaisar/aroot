//! Badges and progress for the Dock (`dock_badges`, ADR-027): what apps tell the Windows taskbar
//! through `ITaskbarList3`.
//!
//! How it works (part of the tray host, plain user-mode messaging):
//! - `ITaskbarList3` finds the first `Shell_TrayWnd` (our tray host, ADR-009) and sends its calls
//!   to the window in that one's `TaskbandHWND` property. The property is set on **our own**
//!   window only and names a message-only window on the tray thread. Explorer's windows and
//!   property are read, never changed.
//! - Every call is passed on to Explorer's taskbar and waits for its answer, so Explorer always
//!   has the full state. Text, buttons and images travel in shared memory made for one process:
//!   Explorer gets its own copy of the block.
//! - The app's icon is copied into pixels before its call returns (it is gone after that).
//! - Undo: the property and the window go with the tray host, also in a crash. An app's taskbar
//!   object whose window is gone looks for the taskbar again and finds Explorer's.
//! - The buttons apps put under their taskbar thumbnail are read from the same calls
//!   (`thumbbar`, ADR-047): the Dock's window previews show them.
//! - No timer, no thread of its own, no process handle but Explorer's (the shared memory).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};

use std::cell::Cell;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{VirtualQuery, MEMORY_BASIC_INFORMATION};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{SHAllocShared, SHFreeShared, SHLockShared, SHUnlockShared};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::system::tray::explorer_tray;
use crate::ui::dockmark::{Badge, Progress, State};
use crate::util::log;

pub mod thumbbar;
use thumbbar::{Button, Toolbar};

/// Posted to the app's control window when a badge or progress changed (coalesced).
pub const WM_APP_TASKBAND: u32 = WM_APP + 200;

const PROP: PCWSTR = w!("TaskbandHWND");
const CLASS: PCWSTR = w!("arootTaskband");

// What ITaskbarList4 sends (measured, ADR-027).
const ACTIVATE: u32 = WM_USER + 50;
const FULLSCREEN: u32 = WM_USER + 60;
const PROGRESS_VALUE: u32 = WM_USER + 64;
const PROGRESS_STATE: u32 = WM_USER + 65;
const REGISTER_TAB: u32 = WM_USER + 67;
const UNREGISTER_TAB: u32 = WM_USER + 68;
const TAB_ORDER: u32 = WM_USER + 71;
const TAB_ACTIVE: u32 = WM_USER + 72;
const THUMB_ADD: u32 = WM_USER + 76;
const THUMB_UPDATE: u32 = WM_USER + 77;
const THUMB_IMAGES: u32 = WM_USER + 78;
const OVERLAY: u32 = WM_USER + 79;
const TOOLTIP: u32 = WM_USER + 80;
const CLIP: u32 = WM_USER + 81;
const OVERLAY_TEXT: u32 = WM_USER + 85;
const TAB_PROPERTIES: u32 = WM_USER + 87;
/// Their lParam is a block of shared memory (or 0).
const SHARED: [u32; 6] = [THUMB_ADD, THUMB_UPDATE, THUMB_IMAGES, TOOLTIP, CLIP, OVERLAY_TEXT];
const PLAIN: [u32; 10] = [ACTIVATE, FULLSCREEN, PROGRESS_VALUE, PROGRESS_STATE, REGISTER_TAB, UNREGISTER_TAB, TAB_ORDER, TAB_ACTIVE, OVERLAY, TAB_PROPERTIES];

/// A full bar, as ITaskbarList3 scales it.
const FULL: f32 = 65534.0;
/// Progress is taken in steps: an app that reports every byte doesn't repaint the Dock each time.
const STEPS: f32 = 128.0;
/// Overlay images are 16 px art; a badge on a big Dock icon is at most this.
const IMAGE_PX: i32 = 48;
/// Thumbnail buttons are drawn at 16 DIP: sharp up to 200 %.
const BUTTON_PX: i32 = 32;
/// Explorer's answer takes no longer than this (a hung one is given up on at once).
const ANSWER_MS: u32 = 1000;
const MAX_WINDOWS: usize = 256;
const MAX_BLOCK: usize = 4 << 20;

/// What one window told the taskbar.
#[derive(Clone, Default)]
struct Told {
    progress: Option<Progress>,
    image: Option<Arc<crate::ui::icons::Pixels>>,
    text: String,
    /// The buttons under its thumbnail (ADR-047).
    bar: Toolbar,
}

impl Told {
    fn same(&self, o: &Told) -> bool {
        let image = match (&self.image, &o.image) {
            (Some(a), Some(b)) => a.data == b.data,
            (a, b) => a.is_none() && b.is_none(),
        };
        image && self.progress == o.progress && self.text == o.text && self.bar.same(&o.bar)
    }

    fn is_empty(&self) -> bool {
        self.progress.is_none() && self.image.is_none() && self.bar.is_empty()
    }
}

static ON: AtomicBool = AtomicBool::new(false);
static CTRL: AtomicIsize = AtomicIsize::new(0);
static POSTED: AtomicBool = AtomicBool::new(false);
static UNKNOWN: AtomicBool = AtomicBool::new(false);
static TOLD: Mutex<Option<HashMap<isize, Told>>> = Mutex::new(None);

thread_local! {
    /// Our window for the host of this tray thread. Per thread: a host that is stopping never
    /// takes the next one's away.
    static HOOK: Cell<isize> = const { Cell::new(0) };
}

fn told<R>(f: impl FnOnce(&mut HashMap<isize, Told>) -> R) -> R {
    f(TOLD.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new))
}

/// Wanted or not (`dock_badges`); the tray thread acts on it (`sync`).
pub fn set_on(on: bool, ctrl: HWND) {
    CTRL.store(ctrl.0 as isize, Ordering::Relaxed);
    ON.store(on, Ordering::Release);
    if !on {
        told(|m| m.clear());
    }
}

/// The message was taken: the next change posts again.
pub fn ack() {
    POSTED.store(false, Ordering::Release);
}

/// Badge and progress of an app from what its windows told (the first that has one).
pub fn mark(windows: &[HWND]) -> (Option<Badge>, Option<Progress>) {
    told(|m| {
        let mine: Vec<&Told> = windows.iter().filter_map(|h| m.get(&(h.0 as isize))).collect();
        let badge = mine.iter().find_map(|t| {
            let image = t.image.clone()?;
            Some(count(&t.text).map_or(Badge::Image(image), Badge::Count))
        });
        (badge, mine.iter().find_map(|t| t.progress))
    })
}

/// The buttons window `h` has under its thumbnail (none while `dock_badges` is off).
pub fn buttons(h: HWND) -> Vec<Button> {
    told(|m| m.get(&(h.0 as isize)).map(|t| t.bar.shown()).unwrap_or_default())
}

/// A click on button `id` of window `h`, as the taskbar tells it: the documented `WM_COMMAND` with
/// `THBN_CLICKED`. Posted; false = refused (an app running as administrator).
pub fn click(h: HWND, id: u16) -> bool {
    const THBN_CLICKED: usize = 0x1800;
    unsafe { PostMessageW(Some(h), WM_COMMAND, WPARAM(THBN_CLICKED << 16 | id as usize), LPARAM(0)) }.is_ok()
}

/// Forget windows that are gone.
pub fn prune() {
    told(|m| m.retain(|h, _| unsafe { IsWindow(Some(HWND(*h as *mut _))) }.as_bool()));
}

/// The unread count in an overlay's description ("3 unread messages", "99+ notifications"): the
/// only number in it. Anything else ("Busy", "Update 2 of 5") is no count.
fn count(text: &str) -> Option<String> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let rest = &text[start..];
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    let (n, after) = rest.split_at(end);
    if after.contains(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let n = n.trim_start_matches('0');
    match n.len() {
        0 => None,
        1..=3 => Some(format!("{n}{}", if after.starts_with('+') { "+" } else { "" })),
        _ => Some("999+".into()),
    }
}

// ---------------------------------------------------------------- tray thread

/// On the tray thread, whenever the setting or the host changed: set the property, or take it
/// back. `tray` = our own `Shell_TrayWnd`. true = just turned on: apps that found no taskbar
/// window to talk to before should look again.
pub unsafe fn sync(tray: HWND) -> bool {
    let hook = HWND(HOOK.get() as *mut _);
    let on = ON.load(Ordering::Acquire);
    if on && hook.is_invalid() {
        match create() {
            Ok(h) => {
                HOOK.set(h.0 as isize);
                if SetPropW(tray, PROP, Some(HANDLE(h.0))).is_ok() {
                    log("dock badges: on");
                    return true;
                }
                close(tray);
                log("dock badges: the window property was refused");
            }
            Err(e) => log(&format!("dock badges: cannot create window: {e}")),
        }
    } else if !on && !hook.is_invalid() {
        close(tray);
        log("dock badges: off");
    }
    false
}

/// Take the property back and close the window: apps find Explorer's taskbar again (also when
/// the tray host goes).
pub unsafe fn close(tray: HWND) {
    let hook = HWND(HOOK.replace(0) as *mut _);
    if !hook.is_invalid() {
        let _ = RemovePropW(tray, PROP);
        let _ = DestroyWindow(hook);
        // (Still wanted: the next host is already collecting.)
        if !ON.load(Ordering::Acquire) {
            told(|m| m.clear());
        }
    }
}

unsafe fn create() -> Result<HWND> {
    let hinst = GetModuleHandleW(None)?;
    // (A second time this fails, and the class registered first is used.)
    RegisterClassExW(&WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst.into(),
        lpszClassName: CLASS,
        ..Default::default()
    });
    let h = CreateWindowExW(Default::default(), CLASS, w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(hinst.into()), None)?;
    // Explorer's taskbar takes these from apps of any integrity level.
    for m in SHARED.iter().chain(&PLAIN).copied().chain([shell_hook()]) {
        let _ = ChangeWindowMessageFilterEx(h, m, MSGFLT_ALLOW, None);
    }
    Ok(h)
}

/// AddTab, DeleteTab and ActivateTab arrive as the shell hook's message.
fn shell_hook() -> u32 {
    static MSG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("SHELLHOOK")) })
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg < WM_USER {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    if SHARED.contains(&msg) && lp.0 != 0 {
        let Some(block) = read_block(lp.0) else { return LRESULT(0) };
        match msg {
            OVERLAY_TEXT => tell(wp, |t| t.text = text_of(&block)),
            THUMB_ADD | THUMB_UPDATE | THUMB_IMAGES if ON.load(Ordering::Acquire) => toolbar(msg, wp, &block),
            _ => {}
        }
        return pass_block(msg, wp, &block);
    }
    if SHARED.contains(&msg) || PLAIN.contains(&msg) || msg == shell_hook() {
        // Taken in first: Explorer may be slow, and an app that gives up destroys its icon.
        match msg {
            PROGRESS_VALUE => tell(wp, |t| t.progress = after_value(t.progress, lp.0)),
            PROGRESS_STATE => tell(wp, |t| t.progress = after_state(t.progress, lp.0)),
            OVERLAY => {
                let image = if lp.0 == 0 { None } else { crate::system::tray::icon_pixels(HICON(lp.0 as *mut _), IMAGE_PX).map(Arc::new) };
                // (Its description follows in a message of its own.)
                tell(wp, |t| (t.image, t.text) = (image, String::new()));
            }
            OVERLAY_TEXT => tell(wp, |t| t.text.clear()),
            _ => {}
        }
        return pass(msg, wp, lp);
    }
    // A message no documented call sends: its lParam may be a handle that means something else
    // in Explorer, so it is not passed on.
    if !UNKNOWN.swap(true, Ordering::Relaxed) {
        log(&format!("dock badges: unknown taskbar message {msg:#x} dropped"));
    }
    LRESULT(0)
}

/// Take in a thumbnail toolbar call. A block we don't understand: that window has no buttons (it
/// gets them back with its next whole set).
fn toolbar(msg: u32, wp: WPARAM, block: &[u8]) {
    if msg == THUMB_IMAGES {
        // (An image list of another kind: buttons that use it have no picture and don't show.)
        let list = thumbbar::images(block).unwrap_or_default();
        return tell(wp, |t| t.bar.set_images(list));
    }
    match thumbbar::parse(block) {
        // The icons are copied before the call returns, as the overlay's is (and before the lock).
        Some(c) => {
            let mut icons: HashMap<u32, _> = c.iter().filter_map(|c| c.icon()).map(|h| (h, crate::system::tray::icon_pixels(HICON(h as i32 as isize as *mut _), BUTTON_PX))).collect();
            tell(wp, |t| t.bar.apply(msg == THUMB_ADD, c, |h| icons.remove(&h).flatten()));
        }
        None => {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                log("thumbnail buttons: a layout this version doesn't know, not shown");
            }
            tell(wp, |t| t.bar = Toolbar::default());
        }
    }
}

/// Explorer's own taskbar window and its process.
unsafe fn target() -> Option<(HWND, u32)> {
    let tray = explorer_tray();
    if tray.is_invalid() {
        return None;
    }
    let h = HWND(GetPropW(tray, PROP).0);
    let pid = crate::system::sysinfo::window_pid(tray);
    (!h.is_invalid() && pid != 0 && crate::system::sysinfo::window_pid(h) == pid).then_some((h, pid))
}

unsafe fn pass(msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    target().map_or(LRESULT(0), |(to, _)| send(to, msg, wp, lp))
}

unsafe fn send(to: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let mut res = 0usize;
    let ok = SendMessageTimeoutW(to, msg, wp, lp, SMTO_ABORTIFHUNG | SMTO_NORMAL, ANSWER_MS, Some(&mut res));
    LRESULT(if ok.0 == 0 { 0 } else { res as isize })
}

/// The same call with a copy of its block that Explorer can open.
unsafe fn pass_block(msg: u32, wp: WPARAM, block: &[u8]) -> LRESULT {
    let Some((to, pid)) = target() else { return LRESULT(0) };
    let shared = SHAllocShared(Some(block.as_ptr() as *const _), block.len() as u32, pid);
    if shared.is_invalid() {
        return LRESULT(0);
    }
    let r = send(to, msg, wp, LPARAM(shared.0 as isize));
    let _ = SHFreeShared(shared, pid);
    r
}

/// What is in a block an app shared with us. Its size isn't told: all of the mapping.
unsafe fn read_block(handle: isize) -> Option<Vec<u8>> {
    let p = SHLockShared(HANDLE(handle as *mut _), GetCurrentProcessId());
    if p.is_null() {
        return None;
    }
    let mut mbi = MEMORY_BASIC_INFORMATION::default();
    let known = VirtualQuery(Some(p as *const _), &mut mbi, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) != 0;
    let len = (mbi.BaseAddress as usize + mbi.RegionSize).saturating_sub(p as usize);
    let block = (known && (1..=MAX_BLOCK).contains(&len)).then(|| std::slice::from_raw_parts(p as *const u8, len).to_vec());
    let _ = SHUnlockShared(p);
    block
}

/// The UTF-16 text at the start of a block (a description: its first 260 characters).
fn text_of(block: &[u8]) -> String {
    let t: Vec<u16> = block.as_chunks::<2>().0.iter().take(260).map(|c| u16::from_le_bytes(*c)).take_while(|c| *c != 0).collect();
    String::from_utf16_lossy(&t)
}

/// SetProgressValue also shows a bar that was off or indeterminate.
fn after_value(was: Option<Progress>, value: isize) -> Option<Progress> {
    let part = ((value.clamp(0, FULL as isize) as f32 / FULL) * STEPS).round() / STEPS;
    let state = was.map(|p| p.state).filter(|s| matches!(s, State::Error | State::Paused)).unwrap_or(State::Normal);
    Some(Progress { part, state })
}

/// SetProgressState (TBPFLAG); the value stays.
fn after_state(was: Option<Progress>, flag: isize) -> Option<Progress> {
    let state = match flag {
        1 => State::Busy,
        2 => State::Normal,
        4 => State::Error,
        8 => State::Paused,
        _ => return None,
    };
    Some(Progress { part: was.map_or(0.0, |p| p.part), state })
}

/// Note what window `wp` told; the app hears about it once per batch.
fn tell(wp: WPARAM, f: impl FnOnce(&mut Told)) {
    let h = wp.0 as isize;
    if !ON.load(Ordering::Acquire) || !unsafe { IsWindow(Some(HWND(h as *mut _))) }.as_bool() {
        return;
    }
    let changed = told(|m| {
        let was = m.get(&h).cloned().unwrap_or_default();
        let mut t = was.clone();
        f(&mut t);
        if t.is_empty() {
            m.remove(&h);
        } else if m.len() < MAX_WINDOWS || m.contains_key(&h) {
            m.insert(h, t.clone());
        }
        !t.same(&was)
    });
    if changed && !POSTED.swap(true, Ordering::AcqRel) {
        let ctrl = HWND(CTRL.load(Ordering::Relaxed) as *mut _);
        if unsafe { PostMessageW(Some(ctrl), WM_APP_TASKBAND, WPARAM(0), LPARAM(0)) }.is_err() {
            POSTED.store(false, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_from_descriptions() {
        assert_eq!(count("3 unread messages").as_deref(), Some("3"));
        assert_eq!(count("Ungelesen: 12").as_deref(), Some("12"));
        assert_eq!(count("99+ notifications").as_deref(), Some("99+"));
        assert_eq!(count("12345").as_deref(), Some("999+"));
        for none in ["", "Busy", "0 unread", "Update 2 of 5", "10:30"] {
            assert_eq!(count(none), None, "{none}");
        }
    }

    #[test]
    fn progress_as_the_taskbar_keeps_it() {
        let p = |part, state| Some(Progress { part, state });
        assert_eq!(after_value(None, 0x7fff), p(0.5, State::Normal));
        assert_eq!(after_value(None, 0xfffe), p(1.0, State::Normal));
        assert_eq!(after_value(None, isize::MAX), p(1.0, State::Normal));
        // A value ends "busy", but keeps an error or a pause.
        assert_eq!(after_value(p(0.0, State::Busy), 0), p(0.0, State::Normal));
        assert_eq!(after_value(p(0.25, State::Paused), 0x7fff), p(0.5, State::Paused));
        assert_eq!(after_state(p(0.5, State::Normal), 4), p(0.5, State::Error));
        assert_eq!(after_state(p(0.5, State::Normal), 0), None);
    }

    #[test]
    fn text_ends_at_the_first_zero() {
        let b: Vec<u8> = "3 new\0xx".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(text_of(&b), "3 new");
        assert_eq!(text_of(&[]), "");
    }

    #[test]
    fn each_message_is_handled_one_way() {
        assert!(SHARED.iter().all(|m| !PLAIN.contains(m)));
    }

    /// The thumbnail toolbar calls of this PC's shell32, on a desktop of our own that is never
    /// shown: the taskbar is only looked for on the caller's desktop, so nothing of the user's
    /// hears it. Fails when Windows changes the layout (`thumbbar` then shows no buttons).
    mod shell {
        use super::*;
        use windows::Win32::System::Com::*;
        use windows::Win32::UI::Controls::*;
        use windows::Win32::UI::Shell::*;

        #[link(name = "user32")]
        extern "system" {
            fn CreateDesktopW(name: PCWSTR, dev: PCWSTR, mode: *const u8, flags: u32, access: u32, sa: *const u8) -> isize;
            fn SetThreadDesktop(d: isize) -> i32;
            fn CloseDesktop(d: isize) -> i32;
        }

        static GOT: Mutex<Vec<(u32, isize, Vec<u8>)>> = Mutex::new(Vec::new());

        unsafe extern "system" fn note(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            if !SHARED.contains(&msg) || lp.0 == 0 {
                return DefWindowProcW(h, msg, wp, lp);
            }
            // (Within one process the block is plain heap memory: no size to ask for.)
            let p = SHLockShared(HANDLE(lp.0 as *mut _), GetCurrentProcessId()) as *const u8;
            let len = if msg == THUMB_IMAGES { 4 + (p as *const u32).read_unaligned() as usize } else { 4 + 540 * (p as *const u32).read_unaligned().min(7) as usize };
            let mut b = vec![0u8; len.min(1 << 16)];
            std::ptr::copy_nonoverlapping(p, b.as_mut_ptr(), b.len());
            let _ = SHUnlockShared(p as *const _);
            if msg == THUMB_ADD {
                // The icon is only good during the call.
                let c = thumbbar::parse(&b).unwrap_or_default();
                let mut t = Toolbar::default();
                t.apply(true, c, |h| crate::system::tray::icon_pixels(HICON(h as i32 as isize as *mut _), BUTTON_PX));
                assert!(t.shown()[0].image.is_some());
            }
            GOT.lock().unwrap().push((msg, wp.0 as isize, b));
            LRESULT(1)
        }

        unsafe fn window(class: PCWSTR) -> HWND {
            let inst = GetModuleHandleW(None).unwrap();
            RegisterClassExW(&WNDCLASSEXW { cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(note), hInstance: inst.into(), lpszClassName: class, ..Default::default() });
            CreateWindowExW(Default::default(), class, w!(""), WS_OVERLAPPED, 0, 0, 10, 10, None, None, Some(inst.into()), None).unwrap()
        }

        unsafe fn calls() -> Option<()> {
            let name: Vec<u16> = format!("arootTest{}\0", std::process::id()).encode_utf16().collect();
            const GENERIC_ALL: u32 = 0x1000_0000;
            let d = CreateDesktopW(PCWSTR(name.as_ptr()), PCWSTR::null(), std::ptr::null(), 0, GENERIC_ALL, std::ptr::null());
            // (No desktop to be had, as a service: nothing to check.)
            if d == 0 || SetThreadDesktop(d) == 0 {
                return None;
            }
            let (tray, band, app) = (window(w!("Shell_TrayWnd")), window(w!("arootTestBand")), window(w!("arootTestApp")));
            SetPropW(tray, PROP, Some(HANDLE(band.0))).unwrap();
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            {
                let t: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).unwrap();
                t.HrInit().unwrap();
                let icon = LoadIconW(None, IDI_APPLICATION).unwrap();
                let mut a = THUMBBUTTON { dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS, iId: 0x1234, hIcon: icon, dwFlags: THBF_DISMISSONCLICK, ..Default::default() };
                for (k, c) in "Play".encode_utf16().enumerate() {
                    a.szTip[k] = c;
                }
                let b = THUMBBUTTON { dwMask: THB_BITMAP, iId: 0x5678, iBitmap: 1, ..Default::default() };
                let list = ImageList_Create(16, 16, ILC_COLOR32, 2, 0);
                ImageList_ReplaceIcon(list, -1, icon);
                ImageList_ReplaceIcon(list, -1, icon);
                t.ThumbBarSetImageList(app, list).unwrap();
                t.ThumbBarAddButtons(app, &[a, b]).unwrap();
                a.dwFlags = THBF_DISABLED;
                t.ThumbBarUpdateButtons(app, &[a]).unwrap();
                let _ = ImageList_Destroy(Some(list));
            }
            for h in [app, band, tray] {
                let _ = DestroyWindow(h);
            }
            CoUninitialize();
            CloseDesktop(d);
            let got = GOT.lock().unwrap();
            assert!(got.iter().all(|(_, h, _)| *h == app.0 as isize));
            let block = |m: u32| &got.iter().find(|g| g.0 == m).unwrap_or_else(|| panic!("no message {m:#x}")).2;
            let mut bar = Toolbar::default();
            let images = thumbbar::images(block(THUMB_IMAGES)).unwrap();
            assert_eq!(images.len(), 2);
            bar.set_images(images);
            bar.apply(true, thumbbar::parse(block(THUMB_ADD)).unwrap(), |_| Some(crate::ui::icons::Pixels { w: 1, h: 1, data: vec![255; 4], bbox: (0, 0, 1, 1), full: false }));
            let b = bar.shown();
            assert_eq!(b.iter().map(|b| (b.id, b.tip.as_str(), b.enabled(), b.dismisses())).collect::<Vec<_>>(), [(0x1234, "Play", true, true), (0x5678, "", true, false)]);
            bar.apply(false, thumbbar::parse(block(THUMB_UPDATE)).unwrap(), |_| None);
            assert!(!bar.shown().iter().any(|b| b.id == 0x1234 && b.enabled()));
            Some(())
        }

        #[test]
        fn thumbnail_buttons_as_this_windows_sends_them() {
            // (A thread of its own: its desktop, its windows.)
            let r = std::thread::spawn(|| unsafe { calls() }).join();
            assert!(r.is_ok(), "the layout of the thumbnail toolbar changed");
        }
    }
}
