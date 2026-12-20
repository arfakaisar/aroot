//! Get Info (Windows' Properties sheet) in a process of its own (ADR-030). The sheet loads
//! whatever property pages other programs registered for the file's type; they run in
//! `aroot --properties …`, a short-lived copy of our exe, never in Aroot.
//!
//! The helper ends when its last sheet closes (it listens to its own windows coming and going,
//! no polling), when nothing opened within `START_MS`, or when the Aroot that started it ends
//! (an update replaces the exe: nothing of ours may stay behind).

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Shell::{SHObjectProperties, SHOP_FILEPATH};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::{log, wide};

/// No sheet by then (a share that is gone, a page that never loads): the helper ends.
const START_MS: u32 = 60_000;
/// The last window went: a page that opens another one gets this long.
const SETTLE_MS: u32 = 1_000;

// ---------------------------------------------------------------- Aroot's side

/// The helpers started and not seen to end yet. Holding a child's handle keeps its pid from
/// being used again, so `is_helper` can never mean another process.
static HELPERS: Mutex<Vec<std::process::Child>> = Mutex::new(Vec::new());
static ANY: AtomicBool = AtomicBool::new(false);

/// Open the Properties sheets of `paths`, on `page` ("Details") or the first one. Returns at
/// once; the process starts on a short-lived thread.
pub fn open(paths: Vec<String>, page: Option<&'static str>) {
    if paths.is_empty() {
        return;
    }
    let spawned = std::thread::Builder::new().name("aroot-properties".into()).spawn(move || {
        let Ok(exe) = std::env::current_exe() else { return };
        // The list is never held while the process starts (a virus scanner can make that slow,
        // and `is_helper` asks on the UI thread). The helper needs far longer to its first
        // window than it takes to put it in the list.
        match std::process::Command::new(exe).args(helper_args(std::process::id(), page, &paths)).spawn() {
            Ok(c) => {
                let pid = c.id();
                if let Ok(mut list) = HELPERS.lock() {
                    list.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
                    list.push(c);
                }
                ANY.store(true, Ordering::Release);
                unsafe {
                    let _ = AllowSetForegroundWindow(pid);
                }
            }
            Err(e) => log(&format!("properties: not started: {e}")),
        }
    });
    if let Err(e) = spawned {
        log(&format!("properties: not started: {e}"));
    }
}

/// A Get Info helper of ours (or the Open dialog's, `pick`): its sheets are not apps in the Dock.
pub fn is_helper(pid: u32) -> bool {
    super::pick::is_helper(pid) || ANY.load(Ordering::Acquire) && HELPERS.lock().is_ok_and(|l| l.iter().any(|c| c.id() == pid))
}

/// `--properties <Aroot's pid> <page or -> <path>...`
fn helper_args(pid: u32, page: Option<&str>, paths: &[String]) -> Vec<String> {
    let mut v = vec!["--properties".to_string(), pid.to_string(), page.unwrap_or("-").to_string()];
    v.extend(paths.iter().cloned());
    v
}

/// What `helper_args` said (without the flag): (pid, page, paths).
fn parse_args(args: &[String]) -> Option<(u32, Option<&str>, &[String])> {
    let [pid, page, paths @ ..] = args else { return None };
    let pid = pid.parse().ok()?;
    (!paths.is_empty()).then_some((pid, Some(page.as_str()).filter(|p| *p != "-"), paths))
}

// ---------------------------------------------------------------- the helper

thread_local! {
    /// One of our windows came or went since the last look.
    static CHANGED: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "system" fn on_window(_: HWINEVENTHOOK, _event: u32, _h: HWND, object: i32, child: i32, _: u32, _: u32) {
    if object == OBJID_WINDOW.0 && child == 0 {
        CHANGED.with(|c| c.set(true));
    }
}

/// A window of this process shows.
fn any_window() -> bool {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == GetCurrentProcessId() && IsWindowVisible(h).as_bool() {
            *(lp.0 as *mut bool) = true;
            return FALSE;
        }
        TRUE
    }
    let mut any = false;
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut any as *mut _ as isize));
    }
    any
}

/// How long the helper may still wait for a window: None = as long as it likes (one shows),
/// Some(0) = time to end. `since` = ms since the start, or since the last window went.
fn patience(shows: bool, seen: bool, since: u64) -> Option<u32> {
    if shows {
        return None;
    }
    let limit = if seen { SETTLE_MS } else { START_MS };
    Some((limit as u64).saturating_sub(since) as u32)
}

pub fn cli(args: &[String]) {
    let Some((parent, page, paths)) = parse_args(args) else { return };
    // By name before any handle (a pid used again by something else is never opened).
    if !crate::system::sysinfo::is_aroot_pid(parent) {
        return;
    }
    unsafe {
        let Ok(aroot) = OpenProcess(PROCESS_SYNCHRONIZE, false, parent) else { return };
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if OleInitialize(None).is_err() {
            return;
        }
        let me = GetCurrentProcessId();
        let hook = |a, b| SetWinEventHook(a, b, None, Some(on_window), me, 0, WINEVENT_OUTOFCONTEXT);
        let hooks = [hook(EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE)];
        let page = page.map(wide);
        let mut opened = false;
        for p in paths {
            let file = wide(p);
            let page = page.as_ref().map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr()));
            if SHObjectProperties(None, SHOP_FILEPATH, PCWSTR(file.as_ptr()), page).as_bool() {
                opened = true;
            } else {
                log("properties: Windows has no sheet for an item");
            }
        }
        if opened {
            pump(aroot);
        }
        for h in hooks {
            let _ = UnhookWinEvent(h);
        }
        OleUninitialize();
    }
}

/// Messages (the sheets' threads use COM objects of this one) until the last sheet is gone.
unsafe fn pump(aroot: HANDLE) {
    let mut seen = false;
    let mut shows = any_window();
    let mut mark = std::time::Instant::now();
    loop {
        seen |= shows;
        let wait = match patience(shows, seen, mark.elapsed().as_millis() as u64) {
            Some(0) => return,
            Some(ms) => ms,
            None => INFINITE,
        };
        let r = MsgWaitForMultipleObjectsEx(Some(&[aroot]), wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        if r == WAIT_OBJECT_0 || r == WAIT_FAILED {
            return;
        }
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if CHANGED.with(|c| c.take()) {
            let was = std::mem::replace(&mut shows, any_window());
            if was && !shows {
                mark = std::time::Instant::now();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_round_trip() {
        let paths = vec!["C:\\A b\\c.txt".to_string(), "-".to_string()];
        let v = helper_args(7, Some("Details"), &paths);
        assert_eq!(v[0], "--properties");
        assert_eq!(parse_args(&v[1..]), Some((7, Some("Details"), &paths[..])));
        let v = helper_args(7, None, &paths);
        assert_eq!(parse_args(&v[1..]), Some((7, None, &paths[..])));
        for bad in [vec![], vec!["7"], vec!["7", "-"], vec!["x", "-", "C:\\a"]] {
            let bad: Vec<String> = bad.into_iter().map(String::from).collect();
            assert_eq!(parse_args(&bad), None, "{bad:?}");
        }
    }

    #[test]
    fn it_waits_for_a_sheet_and_ends_after_the_last() {
        assert_eq!(patience(true, true, 999_999), None, "a sheet is open: no time limit");
        assert_eq!(patience(false, false, 0), Some(START_MS));
        assert_eq!(patience(false, false, START_MS as u64 + 5), Some(0));
        assert_eq!(patience(false, true, 400), Some(SETTLE_MS - 400));
        assert_eq!(patience(false, true, SETTLE_MS as u64), Some(0));
    }
}
