//! `AROOT_MSGSTATS=1`: count the messages the UI thread wakes for at rest and the WinEvent
//! callbacks, and log the busiest every 10 s. A tool for idle-CPU hunts; off = one cached check.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, MSG};

/// (window class, message, timer id) → count, since the last report.
type Counts = (Option<Instant>, HashMap<(String, u32, usize), u32>);

thread_local! {
    static ON: Cell<Option<bool>> = const { Cell::new(None) };
    static COUNTS: RefCell<Counts> = RefCell::new((None, HashMap::new()));
}

/// WinEvent callbacks by event id bucket (0 = show/hide, 1 = location, 2 = foreground, 3 = other).
pub static EVENTS: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];

pub fn on() -> bool {
    ON.with(|o| {
        if let Some(v) = o.get() {
            return v;
        }
        let v = std::env::var("AROOT_MSGSTATS").is_ok_and(|v| v == "1");
        o.set(Some(v));
        v
    })
}

pub fn event(bucket: usize) {
    if on() {
        EVENTS[bucket.min(3)].fetch_add(1, Ordering::Relaxed);
    }
}

pub fn note(m: &MSG) {
    if !on() {
        return;
    }
    let mut buf = [0u16; 64];
    let n = if m.hwnd.is_invalid() { 0 } else { unsafe { GetClassNameW(m.hwnd, &mut buf) } } as usize;
    let class = if n == 0 { "(thread)".to_string() } else { String::from_utf16_lossy(&buf[..n]) };
    // WM_TIMER: the timer id tells which one.
    let extra = if m.message == 0x0113 { m.wParam.0 } else { 0 };
    COUNTS.with(|c| {
        let mut c = c.borrow_mut();
        let since = *c.0.get_or_insert_with(Instant::now);
        *c.1.entry((class, m.message, extra)).or_default() += 1;
        if since.elapsed().as_secs() >= 10 {
            let mut v: Vec<_> = c.1.drain().collect();
            v.sort_by_key(|e| std::cmp::Reverse(e.1));
            let top: Vec<String> = v.iter().take(12).map(|((cl, msg, x), n)| format!("{cl} 0x{msg:04X}{} ×{n}", if *x != 0 { format!(" id {x}") } else { String::new() })).collect();
            let ev: Vec<u32> = EVENTS.iter().map(|e| e.swap(0, Ordering::Relaxed)).collect();
            crate::util::log(&format!("msgstats 10 s: events show/hide {} loc {} fg {} other {} | {}", ev[0], ev[1], ev[2], ev[3], top.join(", ")));
            c.0 = Some(Instant::now());
        }
    });
}
