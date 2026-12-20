//! Outside-click watcher for a popup that never got the focus (a menu opened without it): no
//! WA_INACTIVE will ever close it. There is no hook-free event for "a click in
//! another window that is already in front", so a one-window timer polls while the popup is
//! open: every `FAST` ms while the user is active, every `SLOW` ms once nothing was typed or
//! moved for `IDLE` ms (a click needs the pointer to get there first, which brings it back to
//! `FAST`). Stopped with the popup: no idle work.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetLastInputInfo, LASTINPUTINFO, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible, KillTimer, PostMessageW, SetTimer, WindowFromPoint, TIMERPROC};

/// The pace of an outside-click watcher (see the module notes).
pub(crate) struct WatchPace {
    last_input: AtomicU32,
    slow: AtomicBool,
}

impl WatchPace {
    pub(crate) const FAST: u32 = 50;
    const SLOW: u32 = 500;
    const IDLE: u32 = 3000;

    pub(crate) const fn new() -> WatchPace {
        WatchPace { last_input: AtomicU32::new(0), slow: AtomicBool::new(false) }
    }

    /// The watcher (re)starts at the fast pace.
    pub(crate) fn reset(&self) {
        self.slow.store(false, Ordering::Relaxed);
        self.last_input.store(0, Ordering::Relaxed);
    }

    /// One tick of timer `id` on `hwnd`: switch pace when needed. Returns whether a mouse button
    /// is down, or (at the slow pace) went down since the last tick.
    ///
    /// # Safety
    /// `f` must be the timer's own procedure.
    pub(crate) unsafe fn tick(&self, hwnd: HWND, id: usize, f: TIMERPROC) -> bool {
        let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        let input = if GetLastInputInfo(&mut li).as_bool() { li.dwTime } else { GetTickCount() };
        let changed = self.last_input.swap(input, Ordering::Relaxed) != input;
        let slow = self.slow.load(Ordering::Relaxed);
        if slow && changed {
            self.slow.store(false, Ordering::Relaxed);
            SetTimer(Some(hwnd), id, Self::FAST, f);
        } else if !slow && GetTickCount().wrapping_sub(input) > Self::IDLE {
            self.slow.store(true, Ordering::Relaxed);
            SetTimer(Some(hwnd), id, Self::SLOW, f);
        }
        let keys = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON];
        // (Bit 0 = pressed since the last call: a whole click between two slow ticks.)
        keys.iter().any(|k| {
            let st = GetAsyncKeyState(k.0 as i32) as u16;
            st & 0x8000 != 0 || (slow && changed && st & 1 != 0)
        })
    }
}

/// One popup's watcher: its pace, and the window that was in front when it started (a focus
/// change away from it, to another app, closes too).
pub(crate) struct OutsideWatch {
    pace: WatchPace,
    /// Focus changes are watched (a menu); the window in front when it started.
    focus: AtomicBool,
    start_fg: AtomicIsize,
    /// The popup being watched (0 = none).
    owner: AtomicIsize,
    /// Posted to the popup when it must close.
    msg: u32,
    timer: usize,
}

/// A window of this process (the bar, the dock, the popup itself handle their own clicks).
pub(crate) fn own_window(h: HWND) -> bool {
    if h.is_invalid() {
        return false;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
        pid == GetCurrentProcessId()
    }
}

impl OutsideWatch {
    pub(crate) const fn new(msg: u32, timer: usize) -> OutsideWatch {
        OutsideWatch { pace: WatchPace::new(), focus: AtomicBool::new(false), start_fg: AtomicIsize::new(0), owner: AtomicIsize::new(0), msg, timer }
    }

    /// Start watching for `hwnd` (`proc_` is the timer procedure that calls [`Self::tick`]);
    /// `fg` = the window in front now (None: focus changes are not watched).
    pub(crate) fn start(&self, hwnd: HWND, fg: Option<HWND>, proc_: TIMERPROC) {
        self.focus.store(fg.is_some(), Ordering::Relaxed);
        self.start_fg.store(fg.map(|h| h.0 as isize).unwrap_or(0), Ordering::Relaxed);
        self.owner.store(hwnd.0 as isize, Ordering::Relaxed);
        self.pace.reset();
        unsafe {
            SetTimer(Some(hwnd), self.timer, WatchPace::FAST, proc_);
        }
    }

    /// Stop watching (the popup closed or got the focus after all). Another popup's stop
    /// leaves the running watch alone.
    pub(crate) fn stop(&self, hwnd: HWND) {
        if self.owner.compare_exchange(hwnd.0 as isize, 0, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
            self.focus.store(false, Ordering::Relaxed);
            self.start_fg.store(0, Ordering::Relaxed);
        }
        unsafe {
            let _ = KillTimer(Some(hwnd), self.timer);
        }
    }

    /// Watching with a focus check (started with a front window and not stopped since).
    pub(crate) fn watching_focus(&self) -> bool {
        self.focus.load(Ordering::Relaxed)
    }

    /// One timer tick: posts the close message to `hwnd` (and stops) after a click outside our
    /// windows or, when watched, a focus change to another app.
    ///
    /// # Safety
    /// `proc_` must be the timer's own procedure.
    pub(crate) unsafe fn tick(&self, hwnd: HWND, id: usize, proc_: TIMERPROC) {
        if !IsWindowVisible(hwnd).as_bool() {
            self.stop(hwnd);
            return;
        }
        let mut close = false;
        if self.focus.load(Ordering::Relaxed) {
            let start = self.start_fg.load(Ordering::Relaxed);
            let fg = GetForegroundWindow();
            if fg == hwnd {
                // Got the focus after all (WM_ACTIVATE takes over).
                self.stop(hwnd);
                return;
            }
            // Focus moved to another app (Alt+Tab, a click that activated something, ...).
            if !fg.is_invalid() && fg.0 as isize != start && !own_window(fg) {
                close = true;
            }
        }
        if self.pace.tick(hwnd, id, proc_) {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            if !own_window(WindowFromPoint(p)) {
                close = true;
            }
        }
        if close {
            self.stop(hwnd);
            let _ = PostMessageW(Some(hwnd), self.msg, WPARAM(0), LPARAM(0));
        }
    }
}
