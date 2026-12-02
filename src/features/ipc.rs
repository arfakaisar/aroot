//! IPC between `aroot.exe <flags>` (scripts, tool hooks) and the running instance.
//!
//! Client: finds the hidden message-only window "arootWorkflow", sends one `WM_COPYDATA`
//! (UTF-8 fields separated by 0x1F) with a short timeout, and exits. If aroot isn't running it
//! exits quietly with code 0: a hook must never fail or block because of aroot.
//! Server: the window copies the event into a queue and posts `WM_APP_WORKFLOW` to the app.

use std::cell::{Cell, RefCell};
use std::io::Read;
use std::time::Duration;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::WM_APP_WORKFLOW;

const CLASS: PCWSTR = w!("arootWorkflow");
/// COPYDATASTRUCT.dwData tag ("AROT").
const TAG: usize = 0x4152_4F54;
const SEP: char = '\u{1f}';

/// COPYDATASTRUCT (declared here: the `Win32_System_DataExchange` feature isn't enabled).
#[repr(C)]
struct COPYDATASTRUCT {
    dw_data: usize,
    cb_data: u32,
    lp_data: *mut core::ffi::c_void,
}

#[derive(Debug)]
pub enum Event {
    /// An event of a kind only a local extension knows (`features::ext`): all its fields.
    Ext(Vec<String>),
    Status { id: String, text: String, ttl: u64 },
    Focus(HWND),
    HideUi(u32),
    Capture,
}

thread_local! {
    static QUEUE: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    static CTRL: Cell<isize> = const { Cell::new(0) };
}

pub fn take_events() -> Vec<Event> {
    QUEUE.with(|q| std::mem::take(&mut *q.borrow_mut()))
}

// ---------------------------------------------------------------- server

pub fn create_window(ctrl: HWND) -> HWND {
    CTRL.with(|c| c.set(ctrl.0 as isize));
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, w!("aroot.workflow"), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(hinst.into()), None)
            .unwrap_or_default()
    }
}

pub fn destroy_window(h: HWND) {
    if !h.is_invalid() {
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
}

fn parse(text: &str) -> Option<Event> {
    let f: Vec<&str> = text.split(SEP).collect();
    let hwnd = |s: &str| HWND(s.parse::<isize>().unwrap_or(0) as *mut _);
    match *f.first()? {
        "status" if f.len() >= 4 => Some(Event::Status { id: f[1].into(), ttl: f[2].parse().unwrap_or(1800), text: f[3].into() }),
        "focus" if f.len() >= 2 => {
            let h = hwnd(f[1]);
            (!h.is_invalid()).then_some(Event::Focus(h))
        }
        "uihide" if f.len() >= 2 => Some(Event::HideUi(f[1].parse().unwrap_or(20))),
        "capture" => Some(Event::Capture),
        "" => None,
        _ => Some(Event::Ext(f.iter().map(|s| s.to_string()).collect())),
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COPYDATA => {
            let cds = &*(lp.0 as *const COPYDATASTRUCT);
            if cds.dw_data != TAG || cds.lp_data.is_null() || cds.cb_data > 1 << 20 {
                return LRESULT(0);
            }
            let bytes = std::slice::from_raw_parts(cds.lp_data as *const u8, cds.cb_data as usize);
            let text = String::from_utf8_lossy(bytes);
            if let Some(ev) = parse(&text) {
                QUEUE.with(|q| q.borrow_mut().push(ev));
                let ctrl = HWND(CTRL.with(|c| c.get()) as *mut _);
                let _ = PostMessageW(Some(ctrl), WM_APP_WORKFLOW, WPARAM(0), LPARAM(0));
            }
            LRESULT(1)
        }
        WM_HOTKEY => {
            super::capture::show();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ---------------------------------------------------------------- client

/// Is aroot running (its IPC window exists)?
#[cfg_attr(not(aroot_local), allow(dead_code))] // used by local extensions
pub fn running() -> bool {
    target().is_some()
}

fn target() -> Option<HWND> {
    unsafe { FindWindowExW(Some(HWND_MESSAGE), None, CLASS, None).ok().filter(|h| !h.is_invalid()) }
}

/// Send one event; false if aroot isn't running (or didn't answer within a second).
pub fn send(fields: &[&str]) -> bool {
    let Some(h) = target() else { return false };
    let text = fields.join("\u{1f}");
    let cds = COPYDATASTRUCT { dw_data: TAG, cb_data: text.len() as u32, lp_data: text.as_ptr() as *mut _ };
    unsafe {
        // The receiver may need foreground rights (focus, capture window).
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid);
        let mut res = 0usize;
        SendMessageTimeoutW(h, WM_COPYDATA, WPARAM(0), LPARAM(&cds as *const _ as isize), SMTO_ABORTIFHUNG | SMTO_BLOCK, 1000, Some(&mut res)).0 != 0
    }
}

/// Read stdin (the hook's JSON) without ever hanging: give up after `limit`.
#[cfg_attr(not(aroot_local), allow(dead_code))] // used by local extensions
pub fn read_stdin(limit: Duration) -> String {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::stdin().take(1 << 20).read_to_string(&mut s);
        let _ = tx.send(s);
    });
    rx.recv_timeout(limit).unwrap_or_default()
}

const USAGE: &str = "aroot workflow commands:
  --status <id> [text] [--ttl s]  show text in the menu bar (no text = remove)
  --focus <exe, title or hwnd>    bring a window to the front (via aroot)
  --record on|off                 screen recorders see the dock and menus (glass frozen; demo videos)
  --ui-hide [seconds]             hide dock + menu bar for a while (screenshots, remote clicks)
  --capture [text]                open Quick Capture, or append text directly (\"k idea\" picks a target)";

/// Handle workflow CLI flags. true = handled (the process should exit).
pub fn run_cli(args: &[String]) -> bool {
    // Flags of a local extension first (`features::ext`).
    for i in 1..args.len() {
        let rest: Vec<&str> = args[i..].iter().map(|s| s.as_str()).collect();
        if let Some(code) = super::ext::cli(&rest) {
            std::process::exit(code);
        }
    }
    let Some(i) = args.iter().position(|a| {
        matches!(a.as_str(), "--event" | "--status" | "--focus" | "--ui-hide" | "--capture" | "--workflow-help")
    }) else {
        return false;
    };
    let flag = args[i].as_str();
    let rest: Vec<&str> = args[i + 1..].iter().map(|s| s.as_str()).collect();
    let code = match flag {
        "--event" => match rest.first().copied() {
            Some(other) => {
                // Generic: `--event <kind> <fields…>` maps onto the flags below.
                let mut a: Vec<String> = vec![String::new(), format!("--{other}")];
                a.extend(rest[1..].iter().map(|s| s.to_string()));
                return run_cli(&a);
            }
            None => 2,
        },
        "--status" => {
            let mut ttl = "1800".to_string();
            let mut words = Vec::new();
            let mut it = rest.iter().skip(1);
            while let Some(w) = it.next() {
                if *w == "--ttl" {
                    ttl = it.next().map(|s| s.to_string()).unwrap_or(ttl);
                } else {
                    words.push(*w);
                }
            }
            match rest.first() {
                Some(id) => {
                    send(&["status", id, &ttl, &words.join(" ")]);
                    0
                }
                None => 2,
            }
        }
        "--focus" => {
            let q = rest.join(" ");
            match super::winfind::find_window(&q) {
                Some(h) => {
                    if !send(&["focus", &(h.0 as isize).to_string()]) {
                        unsafe {
                            let _ = SetForegroundWindow(h);
                        }
                    }
                    0
                }
                None => 1,
            }
        }
        "--ui-hide" => {
            send(&["uihide", rest.first().copied().unwrap_or("20")]);
            0
        }
        "--capture" => {
            if rest.is_empty() {
                send(&["capture"]);
                0
            } else {
                let s = super::settings::Settings::load();
                if super::capture::append(&s, &rest.join(" ")).is_some() {
                    0
                } else {
                    1
                }
            }
        }
        _ => {
            crate::util::log(USAGE);
            0
        }
    };
    std::process::exit(code);
}
