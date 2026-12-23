//! Shell-only system services: the shell and taskman windows, minimized windows hidden, the work
//! area per monitor, and the "desktop is ready" signal. Everything runs on the UI thread, once
//! (or on a display change); nothing here is polled.
//!
//! - `SetShellWindow` makes Windows treat a window of ours as the desktop: Explorer started later
//!   (Win+E, a folder) then opens a folder window instead of becoming the shell. The desktop
//!   window component registers itself with `set_desktop_hwnd`; until it does, a hidden window
//!   of ours holds the place.
//! - `SetTaskmanWindow`: the window Windows reports task-list requests to (SC_TASKLIST).
//! - `SPI_SETMINIMIZEDMETRICS` + `ARW_HIDE`: minimized windows have no icon on the desktop
//!   (Explorer sets this as the shell; the old value comes back when Aroot quits).
//! - `SPI_SETWORKAREA`: maximized windows stop under the menu bar and above an always-shown Dock
//!   (with Explorer, the AppBars do this).
//! - `ShellDesktopSwitchEvent`: the sign-in screen waits for the shell to say it is ready.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::log;

// Not in the `windows` crate (undocumented user32 exports; Cairo / ManagedShell use them too).
windows_core::link!("user32.dll" "system" fn SetShellWindow(hwnd: HWND) -> BOOL);
windows_core::link!("user32.dll" "system" fn SetTaskmanWindow(hwnd: HWND) -> BOOL);

/// Our hidden service window (taskman; shell window until the desktop component exists).
static SERVICE: AtomicIsize = AtomicIsize::new(0);
/// The desktop component's window (`set_desktop_hwnd`).
static DESKTOP: AtomicIsize = AtomicIsize::new(0);
/// The arrangement of minimized windows before Aroot set ARW_HIDE (-1 = untouched).
static OLD_ARRANGE: AtomicI32 = AtomicI32::new(-1);
/// The work area was changed by us (put back on quit).
static WORK_SET: AtomicBool = AtomicBool::new(false);

const CLASS: PCWSTR = w!("arootShellService");

fn hwnd_of(a: &AtomicIsize) -> HWND {
    HWND(a.load(Ordering::Relaxed) as *mut _)
}

unsafe extern "system" fn svc_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_SYSCOMMAND && (wp.0 as u32 & 0xFFF0) == SC_TASKLIST {
        // Lone Win / Ctrl+Esc as Windows reports them to the taskman window: Spotlight.
        let h = crate::app::ctrl_hwnd();
        if !h.is_invalid() {
            let _ = PostMessageW(Some(h), super::WM_APP_SHELL, WPARAM(super::OP_TASKLIST), LPARAM(0));
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe fn create_service() -> HWND {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(svc_wndproc),
        hInstance: hinst.into(),
        lpszClassName: CLASS,
        ..Default::default()
    };
    RegisterClassExW(&wc);
    // Hidden, no size, no owner: only a handle for the system to know (never shown).
    match CreateWindowExW(WS_EX_TOOLWINDOW, CLASS, w!("aroot.shell"), WS_POPUP, 0, 0, 0, 0, None, None, Some(hinst.into()), None) {
        Ok(h) => h,
        Err(e) => {
            log(&format!("shell mode: no service window: {e}"));
            HWND::default()
        }
    }
}

/// Main thread, before the app starts (shell mode only).
pub fn early_start() {
    unsafe {
        let svc = create_service();
        SERVICE.store(svc.0 as isize, Ordering::Relaxed);
        if svc.is_invalid() {
            return;
        }
        let desk = hwnd_of(&DESKTOP);
        let shell = if desk.is_invalid() { svc } else { desk };
        let ok = SetShellWindow(shell).as_bool();
        let tm = SetTaskmanWindow(svc).as_bool();
        log(&format!("shell mode: shell window {} ({}), taskman window {}", if ok { "set" } else { "NOT set" }, if shell == svc { "hidden service window" } else { "desktop" }, if tm { "set" } else { "NOT set" }));
    }
    hide_minimized(true);
}

/// The desktop window component (`ui/desktop`) registers its window: it becomes the shell window
/// (Windows keeps it at the bottom). Call on the UI thread. Our placeholder is destroyed first
/// (that is the only way to clear the shell window), and a new service window keeps the taskman
/// role.
#[allow(dead_code)] // called by the desktop window component when it is built in
pub fn set_desktop_hwnd(hwnd: HWND) {
    DESKTOP.store(hwnd.0 as isize, Ordering::Relaxed);
    if !super::is_shell() || hwnd.is_invalid() {
        return;
    }
    let svc = hwnd_of(&SERVICE);
    unsafe {
        if GetShellWindow() == hwnd {
            return;
        }
        if !svc.is_invalid() && GetShellWindow() == svc {
            let _ = DestroyWindow(svc);
            let new = create_service();
            SERVICE.store(new.0 as isize, Ordering::Relaxed);
            if !new.is_invalid() {
                let _ = SetTaskmanWindow(new);
            }
        }
        let ok = SetShellWindow(hwnd).as_bool();
        log(&format!("shell mode: desktop window {} the shell window", if ok { "is now" } else { "could NOT become" }));
    }
}

/// The current shell window is one of ours.
#[cfg_attr(not(aroot_dev), allow(dead_code))]
pub fn shell_window_is_ours() -> bool {
    let sw = unsafe { GetShellWindow() };
    if sw.is_invalid() {
        return false;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(sw, Some(&mut pid)) };
    pid == unsafe { windows::Win32::System::Threading::GetCurrentProcessId() }
}

/// Minimized windows: hidden (`ARW_HIDE`, on) or back as they were (off).
fn hide_minimized(on: bool) {
    unsafe {
        let mut mm = MINIMIZEDMETRICS { cbSize: std::mem::size_of::<MINIMIZEDMETRICS>() as u32, ..Default::default() };
        let size = mm.cbSize;
        if SystemParametersInfoW(SPI_GETMINIMIZEDMETRICS, size, Some(&mut mm as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_err() {
            return;
        }
        if on {
            if mm.iArrange.0 & ARW_HIDE != 0 {
                return;
            }
            OLD_ARRANGE.store(mm.iArrange.0, Ordering::Relaxed);
            mm.iArrange.0 |= ARW_HIDE;
        } else {
            let old = OLD_ARRANGE.swap(-1, Ordering::Relaxed);
            if old < 0 {
                return;
            }
            mm.iArrange.0 = old;
        }
        let _ = SystemParametersInfoW(SPI_SETMINIMIZEDMETRICS, size, Some(&mut mm as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
}

/// The sign-in screen waits for this before it shows the desktop (set once, after start).
pub fn signal_ready() {
    unsafe {
        match OpenEventW(EVENT_MODIFY_STATE, false, w!("ShellDesktopSwitchEvent")) {
            Ok(h) => {
                let _ = SetEvent(h);
                let _ = CloseHandle(h);
                log("shell mode: ShellDesktopSwitchEvent signalled");
            }
            Err(_) => log("shell mode: no ShellDesktopSwitchEvent (nothing waits for it)"),
        }
    }
}

// ---------------------------------------------------------------- work area

/// One monitor: its rect, its current work area, primary or not.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Monitor {
    pub rect: RECT,
    pub work: RECT,
    pub primary: bool,
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn cb(hmon: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<Monitor>);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            v.push(Monitor { rect: mi.rcMonitor, work: mi.rcWork, primary: mi.dwFlags & MONITORINFOF_PRIMARY != 0 });
        }
        TRUE
    }
    let mut v: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

/// The work area a monitor should have (pure: unit tested): the primary loses `top` pixels to
/// the menu bar and `bottom` to an always-shown Dock; the others keep their whole rect.
pub fn wanted_work_area(m: &Monitor, top: i32, bottom: i32) -> RECT {
    if m.primary {
        inset(m.rect, top, bottom)
    } else {
        m.rect
    }
}

/// `r` without `top` and `bottom` pixels (at most a third of its height each).
fn inset(mut r: RECT, top: i32, bottom: i32) -> RECT {
    let h = r.bottom - r.top;
    r.top += top.clamp(0, h / 3);
    r.bottom -= bottom.clamp(0, h / 3);
    r
}

/// Set the work area of every monitor (only those that differ: each change is a broadcast).
/// `others`: what the menu bar (ADR-028) and the Dock (ADR-036) take on other monitors: top, bottom.
/// Returns (monitor, new work area) of the monitors changed.
pub fn apply_work_area(top: i32, bottom: i32, others: &[(RECT, i32, i32)]) -> Vec<(RECT, RECT)> {
    let mut changed = Vec::new();
    for m in monitors() {
        let want = match others.iter().find(|o| !m.primary && o.0 == m.rect) {
            Some(o) => inset(m.rect, o.1, o.2),
            None => wanted_work_area(&m, top, bottom),
        };
        if want != m.work {
            let mut r = want;
            let ok = unsafe { SystemParametersInfoW(SPI_SETWORKAREA, 0, Some(&mut r as *mut _ as *mut _), SPIF_SENDCHANGE) }.is_ok();
            if ok {
                WORK_SET.store(true, Ordering::Relaxed);
                changed.push((m.rect, want));
            }
        }
    }
    if !changed.is_empty() {
        log(&format!("shell mode: work area {:?}", changed.iter().map(|(_, w)| (w.left, w.top, w.right, w.bottom)).collect::<Vec<_>>()));
    }
    changed
}

/// Quit: every monitor's whole rect again (whoever runs next sets its own).
fn reset_work_area() {
    if WORK_SET.swap(false, Ordering::Relaxed) {
        for m in monitors() {
            if m.work != m.rect {
                let mut r = m.rect;
                let _ = unsafe { SystemParametersInfoW(SPI_SETWORKAREA, 0, Some(&mut r as *mut _ as *mut _), SPIF_SENDCHANGE) };
            }
        }
    }
}

/// Aroot quits (UI thread): minimized windows and the work area as they were; our service window
/// goes (with it the shell window, so Explorer can take over).
pub fn stop() {
    if !super::is_shell() {
        return;
    }
    hide_minimized(false);
    reset_work_area();
    let svc = HWND(SERVICE.swap(0, Ordering::Relaxed) as *mut _);
    if !svc.is_invalid() {
        unsafe {
            let _ = DestroyWindow(svc);
        }
    }
}

/// The logon this process runs in (its token's authentication id): the startup runner runs
/// once per logon, not once per Aroot start.
pub fn logon_id() -> Option<u64> {
    use windows::Win32::Security::*;
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).ok()?;
        let mut st = TOKEN_STATISTICS::default();
        let mut len = 0u32;
        let r = GetTokenInformation(tok, TokenStatistics, Some(&mut st as *mut _ as *mut _), std::mem::size_of::<TOKEN_STATISTICS>() as u32, &mut len);
        let _ = CloseHandle(tok);
        r.ok()?;
        Some(((st.AuthenticationId.HighPart as u32 as u64) << 32) | st.AuthenticationId.LowPart as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(l: i32, t: i32, r: i32, b: i32, primary: bool) -> Monitor {
        let rect = RECT { left: l, top: t, right: r, bottom: b };
        Monitor { rect, work: rect, primary }
    }

    #[test]
    fn primary_loses_bar_and_dock() {
        let m = mon(0, 0, 2560, 1440, true);
        assert_eq!(wanted_work_area(&m, 36, 0), RECT { left: 0, top: 36, right: 2560, bottom: 1440 });
        assert_eq!(wanted_work_area(&m, 36, 100), RECT { left: 0, top: 36, right: 2560, bottom: 1340 });
    }

    #[test]
    fn other_monitors_keep_their_rect() {
        let m = mon(-1920, 0, 0, 1080, false);
        assert_eq!(wanted_work_area(&m, 36, 100), m.rect);
    }

    #[test]
    fn another_monitors_menu_bar_takes_its_top() {
        let m = mon(1920, -297, 4480, 1303, false);
        assert_eq!(inset(m.rect, 48, 0), RECT { top: -249, ..m.rect });
    }

    #[test]
    fn absurd_reserves_are_capped() {
        let m = mon(0, 0, 1920, 1080, true);
        let r = wanted_work_area(&m, 5000, -4);
        assert_eq!(r, RECT { left: 0, top: 360, right: 1920, bottom: 1080 });
    }
}
