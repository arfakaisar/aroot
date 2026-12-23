//! Input is back, while the glass holds its picture (`pace::Rate::Held`). Windows has no event for
//! "somebody is there again" and asking for it over and over would be a poll, so for that time
//! alone the process asks to be told about the mouse (raw input, a documented message: no hook, no
//! other process touched). The first message ends it: one wake for the whole pause, none while
//! nobody moves the mouse.
//!
//! The keyboard is left out on purpose: a program that listens to every key in the background is
//! what a keylogger looks like. Somebody who only types is noticed with the next window event or
//! message that reaches us anyway (`liquid::input_back`), the clock's minute at the latest.
//!
//! Never in game mode or behind the lock screen: the captures are gone there, and this with them.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Input::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// HID "generic desktop" page, mouse (touchpads too).
const PAGE: u16 = 1;
const MOUSE: u16 = 2;

/// Some picture is held right now.
static WAITING: AtomicBool = AtomicBool::new(false);
/// Said so in the log.
static FAILED: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// The message-only window the messages come to (made once, no cost while it is not told anything).
    static WINDOW: Cell<isize> = const { Cell::new(0) };
}

pub(super) fn waiting() -> bool {
    WAITING.load(Ordering::Relaxed)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // (Windows cleans the message up in there.)
    let r = DefWindowProcW(hwnd, msg, wp, lp);
    if msg == WM_INPUT {
        super::input_seen();
    }
    r
}

fn window() -> Option<HWND> {
    let h = WINDOW.with(|w| w.get());
    if h != 0 {
        return Some(HWND(h as *mut _));
    }
    let class = w!("ArootInputBack");
    unsafe {
        let c = WNDCLASSW { lpfnWndProc: Some(wndproc), lpszClassName: class, ..Default::default() };
        RegisterClassW(&c);
        let h = CreateWindowExW(WINDOW_EX_STYLE(0), class, PCWSTR::null(), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None).ok()?;
        WINDOW.with(|w| w.set(h.0 as isize));
        Some(h)
    }
}

fn mouse(flags: RAWINPUTDEVICE_FLAGS, target: HWND) -> Result<()> {
    let d = RAWINPUTDEVICE { usUsagePage: PAGE, usUsage: MOUSE, dwFlags: flags, hwndTarget: target };
    unsafe { RegisterRawInputDevices(&[d], std::mem::size_of::<RAWINPUTDEVICE>() as u32) }
}

/// Wait for input (true) or no longer. false = can't be told about it: the picture must not be held.
pub(super) fn wait(on: bool) -> bool {
    if on == waiting() {
        return true;
    }
    let ok = if on {
        window().is_some_and(|h| mouse(RIDEV_INPUTSINK, h).is_ok())
    } else {
        // (No target when a device is given back.)
        mouse(RIDEV_REMOVE, HWND::default()).is_ok()
    };
    if !ok && !FAILED.swap(true, Ordering::Relaxed) {
        crate::util::log(&format!("liquid glass: raw input {} failed", if on { "on" } else { "off" }));
    }
    if ok || !on {
        WAITING.store(on, Ordering::Relaxed);
    }
    ok
}
