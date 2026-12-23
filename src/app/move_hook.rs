//! The LOCATIONCHANGE hook of the front app, on a thread of its own. Windows sends that event for the
//! pointer too, once per mouse report (up to a thousand a second) for as long as it moves over the
//! app's windows, and a WinEvent hook can't leave it out: on the UI thread every one of them was a
//! wake for nothing (measured: 314 of 314 events in 30 s were the pointer's).
//!
//! Here the thread naps after such an event and takes what came meanwhile together. Never while a
//! window is dragged; else a window that moves is told of a nap late at most, before the 8 ms
//! timer that gathers those moves anyway (`App::on_location`).
//!
//! Out of context, one process, never a game's (`retarget_location_hook`). In game mode the hook is
//! gone and the thread sleeps for good.

use std::cell::Cell;
use std::sync::mpsc::sync_channel;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::System::Threading::GetCurrentThreadId;

use super::*;

/// The process to follow (wParam; 0 = none).
const FOLLOW: u32 = WM_APP + 1;
/// One nap, and the time after it in which events are taken as they come: what piled up.
const NAP: Duration = Duration::from_millis(16);
const CATCH_UP: Duration = Duration::from_millis(2);

/// Nap after this event? `since` = the last nap's end.
fn nap(pointer: bool, dragging: bool, since: Option<Duration>) -> bool {
    pointer && !dragging && since.is_none_or(|t| t >= CATCH_UP)
}

thread_local! {
    static WOKE: Cell<Option<Instant>> = const { Cell::new(None) };
}

unsafe extern "system" fn event(h: HWINEVENTHOOK, event: u32, hwnd: HWND, object: i32, child: i32, thread: u32, time: u32) {
    if nap(object == OBJID_CURSOR.0, MOVING.load(Ordering::Relaxed) != 0, WOKE.get().map(|t| t.elapsed())) {
        std::thread::sleep(NAP);
        WOKE.set(Some(Instant::now()));
    }
    loc_event(h, event, hwnd, object, child, thread, time);
}

fn run() {
    let mut hook: Option<HWINEVENTHOOK> = None;
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.message != FOLLOW || !msg.hwnd.is_invalid() {
                continue;
            }
            if let Some(h) = hook.take() {
                let _ = UnhookWinEvent(h);
            }
            if msg.wParam.0 != 0 {
                let h = SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, None, Some(event), msg.wParam.0 as u32, 0, WINEVENT_OUTOFCONTEXT);
                hook = Some(h).filter(|h| !h.is_invalid());
            }
        }
    }
}

/// The thread, started with the first process to follow.
fn thread() -> Option<u32> {
    static THREAD: OnceLock<Option<u32>> = OnceLock::new();
    *THREAD.get_or_init(|| {
        let (tx, rx) = sync_channel(1);
        let started = std::thread::Builder::new().name("aroot-moves".into()).stack_size(256 * 1024).spawn(move || {
            unsafe {
                // (Makes the queue the messages below are posted to.)
                let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE);
            }
            let _ = tx.send(unsafe { GetCurrentThreadId() });
            run();
        });
        started.ok().and_then(|_| rx.recv().ok())
    })
}

/// Follow the windows of process `pid` from now on (0 = none). true = told.
pub(super) fn follow(pid: u32) -> bool {
    thread().is_some_and(|t| unsafe { PostThreadMessageW(t, FOLLOW, WPARAM(pid as usize), LPARAM(0)) }.is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_wakes_it_seldom() {
        assert!(nap(true, false, None));
        assert!(!nap(false, false, None), "a window moved");
        assert!(!nap(true, true, None), "while one is dragged nothing waits");
        // A mouse that reports a thousand times a second, for a second.
        let (mut t, mut woke, mut wakes) = (0u64, None::<u64>, 0);
        while t < 1000 {
            // Waiting for the next report: one wake. After a nap all that piled up is there already.
            wakes += 1;
            if nap(true, false, woke.map(|w| Duration::from_millis(t - w))) {
                t += NAP.as_millis() as u64;
                woke = Some(t);
            }
            t += 1;
        }
        assert!(wakes <= 120, "{wakes} wakes");
    }
}
