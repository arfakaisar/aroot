//! System Settings › VPN: the RAS phonebook's VPN entries, which are connected, and Connect /
//! Disconnect with the credentials Windows saved for them. Everything blocking runs on a worker;
//! the status follows `RasConnectionNotificationW` (an event waited on by one thread) only while
//! the pane is open.

use std::sync::Mutex;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::NetworkManagement::Rras::*;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::util::{from_wide, log};

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub connected: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
    List(Vec<Entry>),
    /// A Connect / Disconnect ended: the entry and the RAS error (0 = fine).
    Done { name: String, err: u32 },
}

static OUT: Mutex<Vec<Msg>> = Mutex::new(Vec::new());
/// The watcher's stop event (set = stop), while one runs.
static STOP: Mutex<isize> = Mutex::new(0);

pub fn take() -> Vec<Msg> {
    std::mem::take(&mut *OUT.lock().unwrap_or_else(|e| e.into_inner()))
}

fn post(to: isize, msg: u32, m: Msg) {
    OUT.lock().unwrap_or_else(|e| e.into_inner()).push(m);
    unsafe {
        let _ = PostMessageW(Some(HWND(to as *mut _)), msg, WPARAM(0), LPARAM(0));
    }
}

/// The phonebook entries (all users' and this user's), with their status.
pub fn list() -> Vec<Entry> {
    let live = connections();
    let mut out: Vec<Entry> = Vec::new();
    unsafe {
        let mut size = std::mem::size_of::<RASENTRYNAMEW>() as u32;
        let mut count = 0u32;
        let mut buf = vec![RASENTRYNAMEW { dwSize: std::mem::size_of::<RASENTRYNAMEW>() as u32, ..Default::default() }];
        let mut r = RasEnumEntriesW(PCWSTR::null(), PCWSTR::null(), Some(buf.as_mut_ptr()), &mut size, &mut count);
        if r == 603 {
            // ERROR_BUFFER_TOO_SMALL: `size` says how much.
            let n = (size as usize).div_ceil(std::mem::size_of::<RASENTRYNAMEW>()).max(1);
            buf = vec![RASENTRYNAMEW { dwSize: std::mem::size_of::<RASENTRYNAMEW>() as u32, ..Default::default() }; n];
            r = RasEnumEntriesW(PCWSTR::null(), PCWSTR::null(), Some(buf.as_mut_ptr()), &mut size, &mut count);
        }
        if r != 0 {
            return out;
        }
        for e in buf.iter().take(count as usize) {
            let name = from_wide(&e.szEntryName);
            if !name.is_empty() && !out.iter().any(|o| o.name == name) {
                out.push(Entry { connected: live.iter().any(|(n, _)| *n == name), name });
            }
        }
    }
    out.sort_by_key(|e| e.name.to_lowercase());
    out
}

/// Active RAS connections: (entry name, handle).
fn connections() -> Vec<(String, HRASCONN)> {
    let mut out = Vec::new();
    unsafe {
        let one = std::mem::size_of::<RASCONNW>() as u32;
        let mut buf = vec![RASCONNW { dwSize: one, ..Default::default() }; 8];
        let mut size = one * buf.len() as u32;
        let mut count = 0u32;
        if RasEnumConnectionsW(Some(buf.as_mut_ptr()), &mut size, &mut count) != 0 {
            return out;
        }
        for c in buf.iter().take(count as usize) {
            out.push((from_wide(&c.szEntryName), c.hrasconn));
        }
    }
    out
}

/// Read the list on a worker; `msg` goes to `to` when it is in.
pub fn read(to: HWND, msg: u32) {
    let to = to.0 as isize;
    let _ = std::thread::Builder::new().name("aroot-vpn".into()).spawn(move || post(to, msg, Msg::List(list())));
}

/// Connect (`RasDialW` with the saved credentials) or disconnect (`RasHangUpW`) on a worker.
pub fn set(name: String, connect: bool, to: HWND, msg: u32) {
    let to = to.0 as isize;
    let _ = std::thread::Builder::new().name("aroot-vpn".into()).spawn(move || {
        let err = if connect { dial(&name) } else { hang_up(&name) };
        if err != 0 {
            log(&format!("vpn: {} {name:?}: RAS error {err}", if connect { "connect" } else { "disconnect" }));
        }
        post(to, msg, Msg::Done { name, err });
        post(to, msg, Msg::List(list()));
    });
}

fn dial(name: &str) -> u32 {
    unsafe {
        let mut p = RASDIALPARAMSW { dwSize: std::mem::size_of::<RASDIALPARAMSW>() as u32, ..Default::default() };
        let w: Vec<u16> = name.encode_utf16().take(256).collect();
        p.szEntryName[..w.len()].copy_from_slice(&w);
        let mut has_pw = windows::core::BOOL(0);
        let r = RasGetEntryDialParamsW(PCWSTR::null(), &mut p, &mut has_pw);
        if r != 0 {
            return r;
        }
        let mut h = HRASCONN::default();
        // No notifier: the call returns when the connection is up or has failed.
        let r = RasDialW(None, PCWSTR::null(), &p, 0, None, &mut h);
        p.szPassword.fill(0);
        if r != 0 && !h.0.is_null() {
            RasHangUpW(h);
        }
        r
    }
}

fn hang_up(name: &str) -> u32 {
    match connections().into_iter().find(|(n, _)| n == name) {
        Some((_, h)) => unsafe { RasHangUpW(h) },
        None => 0,
    }
}

/// Follow connects and disconnects while the pane is open: one thread blocked on two events.
pub fn watch(to: HWND, msg: u32) {
    let mut stop = STOP.lock().unwrap_or_else(|e| e.into_inner());
    if *stop != 0 {
        return;
    }
    let (Ok(ev), Ok(quit)) = (unsafe { CreateEventW(None, false, false, PCWSTR::null()) }, unsafe { CreateEventW(None, true, false, PCWSTR::null()) }) else { return };
    // INVALID_HANDLE_VALUE as the connection = every connection.
    let r = unsafe { RasConnectionNotificationW(HRASCONN(-1isize as *mut _), ev, RASCN_Connection | RASCN_Disconnection) };
    if r != 0 {
        log(&format!("vpn: no connection notifications ({r})"));
        unsafe {
            let _ = CloseHandle(ev);
            let _ = CloseHandle(quit);
        }
        return;
    }
    *stop = quit.0 as isize;
    let (to, evp, qp) = (to.0 as isize, ev.0 as isize, quit.0 as isize);
    let _ = std::thread::Builder::new().name("aroot-vpn-watch".into()).spawn(move || {
        let (ev, quit) = (HANDLE(evp as *mut _), HANDLE(qp as *mut _));
        loop {
            let w = unsafe { WaitForMultipleObjects(&[quit, ev], false, INFINITE) };
            if w.0 != 1 {
                break;
            }
            post(to, msg, Msg::List(list()));
        }
        unsafe {
            let _ = CloseHandle(ev);
            let _ = CloseHandle(quit);
        }
    });
}

/// Stop following (the pane was left or the window closed).
pub fn unwatch() {
    let mut stop = STOP.lock().unwrap_or_else(|e| e.into_inner());
    if *stop != 0 {
        unsafe {
            let _ = SetEvent(HANDLE(*stop as *mut _));
        }
        *stop = 0;
    }
}
