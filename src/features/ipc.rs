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
pub(crate) use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::WM_APP_WORKFLOW;

const CLASS: PCWSTR = w!("arootWorkflow");
/// COPYDATASTRUCT.dwData tag ("AROT").
const TAG: usize = 0x4152_4F54;
const SEP: char = '\u{1f}';
/// Status items live at least this long and at most a week (any process can send one).
pub const STATUS_TTL_MIN: u64 = 5;
pub const STATUS_TTL_MAX: u64 = 7 * 24 * 3600;
/// Longest status text and id kept (in characters).
pub const STATUS_TEXT_MAX: usize = 200;
const STATUS_ID_MAX: usize = 64;
/// Longest notification title, body and app name kept (in characters).
const NOTE_TITLE_MAX: usize = 120;
const NOTE_BODY_MAX: usize = 400;
const NOTE_APP_MAX: usize = 40;

#[derive(Debug)]
pub enum Event {
    /// An event of a kind only a local extension knows (`features::ext`): all its fields.
    Ext(Vec<String>),
    Status { id: String, text: String, ttl: u64 },
    Focus(HWND),
    HideUi(u32),
    Capture,
    /// `--notify`: a notification banner (and a row in the Notification Center).
    Notify { title: String, body: String, app: String },
    /// `--timer`: start one (milliseconds), or cancel it (None).
    Timer(Option<u64>),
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

/// The first `max` characters of `s` (cut on a character boundary).
fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

fn parse(text: &str) -> Option<Event> {
    let f: Vec<&str> = text.split(SEP).collect();
    let hwnd = |s: &str| HWND(s.parse::<isize>().unwrap_or(0) as *mut _);
    match *f.first()? {
        "status" if f.len() >= 4 => Some(Event::Status {
            id: clip(f[1], STATUS_ID_MAX),
            ttl: f[2].trim().parse::<u64>().unwrap_or(1800).clamp(STATUS_TTL_MIN, STATUS_TTL_MAX),
            text: clip(f[3], STATUS_TEXT_MAX),
        }),
        "focus" if f.len() >= 2 => {
            let h = hwnd(f[1]);
            (!h.is_invalid()).then_some(Event::Focus(h))
        }
        "uihide" if f.len() >= 2 => Some(Event::HideUi(f[1].parse().unwrap_or(20))),
        "capture" => Some(Event::Capture),
        "notify" if f.len() >= 4 && !f[1].trim().is_empty() => Some(Event::Notify { title: clip(f[1].trim(), NOTE_TITLE_MAX), body: clip(f[2].trim(), NOTE_BODY_MAX), app: clip(f[3].trim(), NOTE_APP_MAX) }),
        "timer" if f.len() >= 2 => match f[1].trim() {
            "cancel" => Some(Event::Timer(None)),
            t => super::timer::parse(t).map(|ms| Event::Timer(Some(ms))),
        },
        "" => None,
        _ => Some(Event::Ext(f.iter().map(|s| s.to_string()).collect())),
    }
}

/// Queue an event for the app and tell it (`WM_APP_WORKFLOW`).
fn queue(ev: Event) {
    QUEUE.with(|q| q.borrow_mut().push(ev));
    let ctrl = HWND(CTRL.with(|c| c.get()) as *mut _);
    unsafe {
        let _ = PostMessageW(Some(ctrl), WM_APP_WORKFLOW, WPARAM(0), LPARAM(0));
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COPYDATA => {
            // Any process can send this: no block means nothing to read.
            let Some(cds) = (lp.0 as *const COPYDATASTRUCT).as_ref() else { return LRESULT(0) };
            if cds.dwData != TAG || cds.lpData.is_null() || cds.cbData > 1 << 20 {
                return LRESULT(0);
            }
            let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
            let text = String::from_utf8_lossy(bytes);
            if let Some(ev) = parse(&text) {
                queue(ev);
            }
            LRESULT(1)
        }
        WM_HOTKEY => {
            // Through the app like `--capture`, so it can hold it back (game mode).
            queue(Event::Capture);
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
    let mut text = fields.join("\u{1f}").into_bytes();
    let cds = COPYDATASTRUCT { dwData: TAG, cbData: text.len() as u32, lpData: text.as_mut_ptr() as *mut _ };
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
  --capture [text]                open Quick Capture, or append text directly (\"k idea\" picks a target)
  --notify <title> [body] [--app name]  show a notification banner (kept in the Notification Center)
  --timer <time>|cancel           start a timer: 10m, 1h 30m, 90s, 1:30 (a bare number is minutes)";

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
        matches!(a.as_str(), "--event" | "--status" | "--focus" | "--ui-hide" | "--capture" | "--notify" | "--timer" | "--workflow-help")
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
        "--notify" => {
            // `--notify <title> [body…] [--app name]`
            let mut app = String::new();
            let mut words = Vec::new();
            let mut it = rest.iter().skip(1);
            while let Some(w) = it.next() {
                if *w == "--app" {
                    app = it.next().map(|s| s.to_string()).unwrap_or_default();
                } else {
                    words.push(*w);
                }
            }
            match rest.first() {
                Some(title) if !title.trim().is_empty() => {
                    send(&["notify", title, &words.join(" "), &app]);
                    0
                }
                _ => 2,
            }
        }
        "--timer" => {
            // Checked here too: a script hears of a time that is none.
            let t = rest.join(" ");
            if t.trim() == "cancel" || super::timer::parse(&t).is_some() {
                send(&["timer", &t]);
                0
            } else {
                2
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

#[cfg(test)]
mod tests {
    use super::*;

    fn status(fields: &[&str]) -> Option<(String, String, u64)> {
        match parse(&fields.join("\u{1f}"))? {
            Event::Status { id, text, ttl } => Some((id, text, ttl)),
            _ => None,
        }
    }

    #[test]
    fn status_ttl_is_clamped() {
        assert_eq!(status(&["status", "a", "18446744073709551615", "x"]).map(|s| s.2), Some(STATUS_TTL_MAX));
        assert_eq!(status(&["status", "a", "99999999999999999999999", "x"]).map(|s| s.2), Some(1800));
        assert_eq!(status(&["status", "a", "0", "x"]).map(|s| s.2), Some(STATUS_TTL_MIN));
        assert_eq!(status(&["status", "a", "-5", "x"]).map(|s| s.2), Some(1800));
        assert_eq!(status(&["status", "a", " 60 ", "x"]).map(|s| s.2), Some(60));
    }

    #[test]
    fn status_text_is_capped_on_a_char_boundary() {
        let long = "é".repeat(500);
        let (_, text, _) = status(&["status", "a", "60", &long]).unwrap();
        assert_eq!(text.chars().count(), STATUS_TEXT_MAX);
        let emoji = "\u{1F600}".repeat(300);
        let (id, text, _) = status(&["status", &emoji, "60", &emoji]).unwrap();
        assert_eq!(text.chars().count(), STATUS_TEXT_MAX);
        assert_eq!(id.chars().count(), STATUS_ID_MAX);
        assert_eq!(status(&["status", "a", "60", "ünïcødé ✓"]).unwrap().1, "ünïcødé ✓");
    }

    #[test]
    fn parse_edge_cases() {
        assert!(parse("").is_none());
        // Too few fields: not a status (an extension's event).
        assert!(matches!(parse("status"), Some(Event::Ext(_))));
        assert_eq!(status(&["status", "a", "60", ""]).map(|s| s.1), Some(String::new()));
        assert!(matches!(parse("capture"), Some(Event::Capture)));
        assert!(parse("focus\u{1f}0").is_none());
        assert!(matches!(parse("uihide\u{1f}abc"), Some(Event::HideUi(20))));
    }

    #[test]
    fn a_timer_needs_a_time() {
        let ev = |t: &str| parse(&["timer", t].join("\u{1f}"));
        assert!(matches!(ev("10m"), Some(Event::Timer(Some(600_000)))));
        assert!(matches!(ev("cancel"), Some(Event::Timer(None))));
        assert!(ev("soon").is_none() && ev("").is_none() && ev("-5").is_none());
    }

    #[test]
    fn notify_needs_a_title_and_is_capped() {
        let long = "x".repeat(2000);
        match parse(&["notify", " Build done ", &long, "make"].join("\u{1f}")) {
            Some(Event::Notify { title, body, app }) => {
                assert_eq!(title, "Build done");
                assert_eq!(body.chars().count(), NOTE_BODY_MAX);
                assert_eq!(app, "make");
            }
            _ => panic!("not a notification"),
        }
        // No title: not a notification (an extension's event).
        assert!(matches!(parse(&["notify", " ", "b", ""].join("\u{1f}")), Some(Event::Ext(_))));
    }
}
