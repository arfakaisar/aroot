//! Aroot's reserved screen space (AppBars), asked for on a thread of its own (ADR-038).
//!
//! Every `SHAppBarMessage` waits for Explorer, up to 4 s each when it is slow, and Explorer is
//! busiest exactly when Aroot asks: a display was just plugged in. On the UI thread that froze the
//! Dock, the menus and every animation. Here the UI thread only says what it wants. The calls run
//! in the order they were asked for (register, place, remove); a place that was not carried out
//! yet is replaced by a newer one for the same window, and one that already holds is skipped until
//! something happened that may have moved it (`forget`).
//!
//! The thread runs while there is work and ends with the last call: nothing stays up in between.
//! A crash does not come through here (`shell::emergency_restore` calls Explorer itself).

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, RECT, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::system::shell;
use crate::util::log;

/// Where an AppBar is: at the top or bottom edge of a display, this thick.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    top: bool,
    mon: RECT,
    thick: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    /// With the message Explorer reports to.
    Register(u32),
    Set(Place),
    Remove,
}

/// A window's call, and how often Explorer already failed to answer it.
type Job = (isize, Op, u8);

struct Queue {
    jobs: VecDeque<Job>,
    /// The places Explorer confirmed and nothing has questioned since.
    held: Vec<(isize, Place)>,
    /// Counts `forget`: a call that was under way meanwhile confirms nothing.
    turn: u32,
    /// The thread is running.
    busy: bool,
    /// The event `flush` waits for (0 = nobody waits).
    waiter: isize,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue { jobs: VecDeque::new(), held: Vec::new(), turn: 0, busy: false, waiter: 0 });
/// New work.
static NEWS: Condvar = Condvar::new();

/// Explorer that did not answer is asked this often, this far apart.
const TRIES: u8 = 3;
const AGAIN: Duration = Duration::from_millis(1500);
/// A call that took this long goes into the log.
const SLOW: Duration = Duration::from_millis(500);

impl Queue {
    fn holds(&self, h: isize, p: &Place) -> bool {
        self.held.iter().any(|x| x.0 == h && x.1 == *p)
    }

    /// Put `op` in line. false = there is nothing to do for it.
    fn push(&mut self, h: isize, op: Op) -> bool {
        match op {
            Op::Register(_) => {}
            // Only the newest place counts. (It goes to the back: what was asked for in between,
            // a bar leaving that edge, still comes first.)
            Op::Set(p) => {
                self.jobs.retain(|j| j.0 != h || !matches!(j.1, Op::Set(_)));
                if !self.busy && !self.jobs.iter().any(|j| j.0 == h) && self.holds(h, &p) {
                    return false;
                }
            }
            // Whatever it was still waiting for: it goes.
            Op::Remove => self.jobs.retain(|j| j.0 != h || j.1 == Op::Remove),
        }
        self.jobs.push_back((h, op, 0));
        true
    }

    /// The next call to make: a place that holds already is not asked for again.
    fn take(&mut self) -> Option<Job> {
        while let Some(j) = self.jobs.pop_front() {
            match j.1 {
                Op::Set(p) if self.holds(j.0, &p) => continue,
                _ => {}
            }
            self.held.retain(|x| x.0 != j.0);
            return Some(j);
        }
        None
    }

    /// `j` ran, starting at `turn`. `answered` = Explorer took it. true = to be asked again.
    fn done(&mut self, j: Job, turn: u32, answered: bool) -> bool {
        let (h, op, tries) = j;
        match op {
            Op::Set(p) if answered => {
                if turn == self.turn {
                    self.held.push((h, p));
                }
                false
            }
            Op::Set(_) | Op::Register(_) if !answered && tries + 1 < TRIES => {
                // Not when something newer took its place.
                let newer = self.jobs.iter().any(|n| n.0 == h && (n.1 == Op::Remove || matches!(op, Op::Set(_))));
                if !newer {
                    self.jobs.push_front((h, op, tries + 1));
                }
                !newer
            }
            _ => false,
        }
    }
}

fn queue() -> MutexGuard<'static, Queue> {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner())
}

fn ask(hwnd: HWND, op: Op) {
    let mut q = queue();
    if !q.push(hwnd.0 as isize, op) {
        return;
    }
    if q.busy {
        NEWS.notify_all();
        return;
    }
    q.busy = true;
    drop(q);
    if let Err(e) = std::thread::Builder::new().name("aroot-appbar".into()).spawn(work) {
        log(&format!("cannot start the AppBar thread ({e}): asking Explorer from here"));
        work();
    }
}

fn work() {
    let mut q = queue();
    while let Some(job) = q.take() {
        let turn = q.turn;
        drop(q);
        let answered = call(job);
        q = queue();
        if q.done(job, turn, answered) {
            // Given a moment, or until something else is asked for.
            q = NEWS.wait_timeout(q, AGAIN).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
    q.busy = false;
    if q.waiter != 0 {
        let _ = unsafe { SetEvent(HANDLE(q.waiter as *mut _)) };
    }
}

/// One call. false = Explorer did not answer it.
fn call((h, op, _): Job) -> bool {
    let hwnd = HWND(h as *mut _);
    let t = Instant::now();
    match op {
        Op::Register(msg) => shell::appbar_register(hwnd, msg),
        // (Its window went meanwhile.)
        Op::Set(_) if unsafe { !IsWindow(Some(hwnd)).as_bool() } => return true,
        Op::Set(p) => shell::appbar_set(hwnd, p.top, p.mon, p.thick),
        Op::Remove => shell::appbar_remove(hwnd),
    }
    let took = t.elapsed();
    if took >= SLOW {
        log(&format!("Explorer took {} ms for an AppBar call", took.as_millis()));
    }
    let tray = crate::system::tray::explorer_tray();
    // No Explorer: its restart asks for everything again (TaskbarCreated).
    tray.is_invalid() || (took < crate::system::tray::ANSWER && unsafe { !IsHungAppWindow(tray).as_bool() })
}

/// Tell Explorer about an AppBar window; it reports back with message `callback`.
pub fn register(hwnd: HWND, callback: u32) {
    ask(hwnd, Op::Register(callback));
}

/// Reserve `thick` pixels at the top or bottom edge of display `mon`.
pub fn set(hwnd: HWND, top: bool, mon: RECT, thick: i32) {
    ask(hwnd, Op::Set(Place { top, mon, thick }));
}

/// Give the space back.
pub fn remove(hwnd: HWND) {
    ask(hwnd, Op::Remove);
}

/// The displays changed, another AppBar moved or Explorer restarted: every place is asked for
/// again at the next `set`, also one that looks the same.
pub fn forget() {
    let mut q = queue();
    q.held.clear();
    q.turn = q.turn.wrapping_add(1);
}

/// Wait until everything asked for is done, at most `most`. false = Explorer is still busy.
/// For the UI thread: messages sent to it are answered meanwhile, since Explorer tells every
/// window about a new work area in the middle of such a call and waits for the answers.
pub fn flush(most: Duration) -> bool {
    let end = Instant::now() + most;
    unsafe {
        let Ok(done) = CreateEventW(None, true, false, PCWSTR::null()) else { return false };
        let busy = {
            let mut q = queue();
            q.waiter = done.0 as isize;
            q.busy
        };
        let mut ok = !busy;
        while !ok {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let r = MsgWaitForMultipleObjectsEx(Some(&[done]), left.as_millis() as u32 + 1, QS_SENDMESSAGE, MWMO_INPUTAVAILABLE);
            if r == WAIT_OBJECT_0 {
                ok = true;
            } else if r.0 == WAIT_OBJECT_0.0 + 1 {
                // Answers what was sent; takes nothing else out of the queue.
                let mut m = MSG::default();
                let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
            } else {
                break;
            }
        }
        // (Under the lock: the thread never signals a closed handle.)
        queue().waiter = 0;
        let _ = CloseHandle(done);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q() -> Queue {
        Queue { jobs: VecDeque::new(), held: Vec::new(), turn: 0, busy: false, waiter: 0 }
    }

    fn place(left: i32, thick: i32) -> Place {
        Place { top: true, mon: RECT { left, top: 0, right: left + 1920, bottom: 1080 }, thick }
    }

    fn all(q: &mut Queue) -> Vec<(isize, Op)> {
        std::iter::from_fn(|| q.take().map(|j| (j.0, j.1))).collect()
    }

    #[test]
    fn a_burst_ends_in_one_call_per_window() {
        let mut q = q();
        q.push(1, Op::Register(9));
        for t in 20..30 {
            q.push(1, Op::Set(place(0, t)));
            q.push(2, Op::Set(place(0, t)));
        }
        assert_eq!(all(&mut q), [(1, Op::Register(9)), (1, Op::Set(place(0, 29))), (2, Op::Set(place(0, 29)))]);
    }

    #[test]
    fn the_order_holds_when_a_bar_moves_to_another_display() {
        // Off the old edge, registered again, placed: nothing of it may change places.
        let mut q = q();
        q.push(1, Op::Set(place(0, 24)));
        q.push(1, Op::Remove);
        q.push(1, Op::Register(9));
        q.push(1, Op::Set(place(1920, 24)));
        q.push(1, Op::Set(place(1920, 30)));
        assert_eq!(all(&mut q), [(1, Op::Remove), (1, Op::Register(9)), (1, Op::Set(place(1920, 30)))]);
        // The newest place comes after another bar left that edge.
        q.push(1, Op::Set(place(0, 24)));
        q.push(2, Op::Remove);
        q.push(1, Op::Set(place(0, 24)));
        assert_eq!(all(&mut q), [(2, Op::Remove), (1, Op::Set(place(0, 24)))]);
    }

    #[test]
    fn what_holds_is_not_asked_for_again_until_something_moved() {
        let mut q = q();
        let set = Op::Set(place(0, 24));
        assert!(q.push(1, set));
        let j = q.take().unwrap();
        assert!(!q.done(j, q.turn, true));
        assert!(!q.push(1, set), "it is there");
        // Asked for while the thread is busy: found out when its turn comes.
        q.busy = true;
        assert!(q.push(1, set));
        assert_eq!(q.take(), None);
        q.busy = false;
        assert!(q.push(1, Op::Set(place(0, 25))));
        let j = q.take().unwrap();
        // The displays changed during the call: it proves nothing.
        q.turn += 1;
        assert!(!q.done(j, 0, true));
        assert!(q.push(1, Op::Set(place(0, 25))));
        // Registered again: a new AppBar has no place yet.
        q.jobs.clear();
        q.held = vec![(1, place(0, 24)), (2, place(0, 24))];
        q.push(1, Op::Register(9));
        q.push(1, set);
        assert_eq!(all(&mut q), [(1, Op::Register(9)), (1, set)]);
        assert!(q.holds(2, &place(0, 24)), "the others keep theirs");
    }

    /// The thread itself, with windows that are gone (nothing reaches Explorer).
    #[test]
    fn waiting_for_the_thread() {
        let gone = |n: isize| HWND((0x7fff_0000 + n) as *mut _);
        assert!(flush(Duration::ZERO), "nothing to wait for");
        for n in 0..50 {
            set(gone(n), true, place(0, 24).mon, 24);
        }
        assert!(flush(Duration::from_secs(10)));
        assert!(queue().jobs.is_empty() && !queue().busy);
        forget();
        assert!(queue().held.is_empty());
        set(gone(1), true, place(0, 24).mon, 24);
        assert!(flush(Duration::from_secs(10)), "a new thread for new work");
    }

    #[test]
    fn an_explorer_that_does_not_answer_is_asked_a_few_times() {
        let mut q = q();
        q.push(1, Op::Set(place(0, 24)));
        for n in 1..TRIES {
            let j = q.take().unwrap();
            assert!(q.done(j, 0, false), "try {n}");
        }
        let j = q.take().unwrap();
        assert!(!q.done(j, 0, false), "then it waits for the next change");
        assert!(q.held.is_empty());
        // A newer wish replaces the failed one.
        q.push(1, Op::Set(place(0, 24)));
        let j = q.take().unwrap();
        q.push(1, Op::Remove);
        assert!(!q.done(j, 0, false));
        assert_eq!(all(&mut q), [(1, Op::Remove)]);
        // A registration is asked for again before the place that needs it.
        q.push(1, Op::Register(9));
        let j = q.take().unwrap();
        q.push(1, Op::Set(place(0, 24)));
        assert!(q.done(j, 0, false));
        assert_eq!(all(&mut q), [(1, Op::Register(9)), (1, Op::Set(place(0, 24)))]);
    }
}
