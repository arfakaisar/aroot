//! The taskbar's guard (ADR-030): `aroot --guard <pid>`, a process of our own exe that gives
//! Windows its taskbar back when Aroot goes down without doing it itself (Task Manager's
//! "End task", a crash its own cleanup did not survive). Aroot's own cleanup stays the normal
//! way; after a clean quit the guard ends without touching anything.
//!
//! - Started once per run, the first time Aroot hides the taskbar or turns displays off for a game
//!   (ADR-051). In shell mode only for the displays (there is no taskbar).
//! - It holds one right on one process: `SYNCHRONIZE` on Aroot itself. One wait on two handles
//!   (Aroot's "clean quit" event and Aroot), no timer, no window, no COM, no settings read.
//! - Two steps: `--guard <pid>` only starts `--guard <pid> --wait` and ends, so the guard is not
//!   a child of Aroot and "End process tree" leaves it alone.
//! - It restores through `shell::restore_taskbar`, and only while no other Aroot runs (one that
//!   started meanwhile wants the taskbar hidden, and the saved state is its to keep).

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;

use crate::util::{log, wide};

/// The single-instance mutex of `main` (there = an Aroot runs or is starting).
const INSTANCE: PCWSTR = w!("Local\\aroot.SingleInstance");
/// Who may save or put back the taskbar's state right now.
const TASKBAR: PCWSTR = w!("Local\\aroot.Taskbar");

// ---------------------------------------------------------------- Aroot's side

/// "Aroot quit cleanly" (a manual-reset event); 0 = no guard started.
static CLEAN: AtomicIsize = AtomicIsize::new(0);

fn event_name(pid: u32) -> Vec<u16> {
    wide(&format!("Local\\aroot.Guard.{pid}"))
}

/// Shell mode's guard: it leaves the taskbar alone.
const NO_TASKBAR: &str = "--no-taskbar";

/// Start the guard, once per run. Returns at once: the process starts on a short-lived thread.
pub fn start() {
    if !crate::shell::is_shell() {
        start_for_displays();
    }
}

/// The same for displays that go off (ADR-051), also in shell mode.
pub fn start_for_displays() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    let shell = crate::shell::is_shell();
    let pid = std::process::id();
    let name = event_name(pid);
    match unsafe { CreateEventW(None, true, false, PCWSTR(name.as_ptr())) } {
        Ok(h) => CLEAN.store(h.0 as isize, Ordering::Release),
        Err(e) => {
            log(&format!("guard: no event, not started: {e}"));
            return;
        }
    }
    let spawned = std::thread::Builder::new().name("aroot-guard-start".into()).spawn(move || {
        if let Err(e) = spawn(&command(pid, false, shell)) {
            log(&format!("guard: not started: {e}"));
        }
    });
    if let Err(e) = spawned {
        log(&format!("guard: not started: {e}"));
    }
}

/// Aroot gave the taskbar back itself (quit, restart, sign-out): the guard ends.
pub fn clean_quit() {
    let h = CLEAN.load(Ordering::Acquire);
    if h != 0 {
        unsafe {
            let _ = SetEvent(HANDLE(h as *mut _));
        }
    }
}

/// The guard's command line. `wait`: the one that stays.
fn command(pid: u32, wait: bool, no_taskbar: bool) -> Vec<String> {
    let mut v = vec!["--guard".to_string(), pid.to_string()];
    v.extend([(wait, "--wait"), (no_taskbar, NO_TASKBAR)].into_iter().filter(|a| a.0).map(|a| a.1.to_string()));
    v
}

/// Our own exe with `args`: outside the job Aroot may run in when that job allows it (a job's
/// end would take the guard along), no console, none of our standard handles.
fn spawn(args: &[String]) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let exe = std::env::current_exe()?;
    let run = |flags: u32| Command::new(&exe).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(flags).spawn();
    run(CREATE_NO_WINDOW.0 | CREATE_BREAKAWAY_FROM_JOB.0).or_else(|_| run(CREATE_NO_WINDOW.0))
}

// ---------------------------------------------------------------- one at a time

/// Holding the right to save or put back the taskbar's state; given back on drop.
pub struct TaskbarTurn(HANDLE);

/// The turn, waiting at most `wait_ms` for whoever has it. None = busy. A holder that died gave
/// it back.
pub fn taskbar_turn(wait_ms: u32) -> Option<TaskbarTurn> {
    turn(TASKBAR, wait_ms)
}

fn turn(name: PCWSTR, wait_ms: u32) -> Option<TaskbarTurn> {
    unsafe {
        let h = CreateMutexW(None, false, name).ok()?;
        let r = WaitForSingleObject(h, wait_ms);
        if r == WAIT_OBJECT_0 || r == WAIT_ABANDONED {
            return Some(TaskbarTurn(h));
        }
        let _ = CloseHandle(h);
    }
    None
}

impl Drop for TaskbarTurn {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

// ---------------------------------------------------------------- the guard's side

/// How the guard's one wait ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum End {
    /// Aroot said it quit cleanly.
    Clean,
    /// Aroot is gone without saying so.
    Died,
    /// Nothing to guard (a wrong pid, a wait that failed).
    Nothing,
}

/// What the taskbar's way back needs from Windows (the tests use their own: no taskbar moves).
trait Desk {
    fn other_aroot(&self) -> bool;
    /// Aroot's saved state waits, or a taskbar is hidden.
    fn pending(&self) -> bool;
    fn restore(&self);
    fn pause(&self);
}

/// Tries to put the taskbar back: Explorer may be restarting at that very moment.
const TRIES: u32 = 10;

/// What the guard does once its wait is over. true = the taskbar is back (or was never gone).
fn finish(end: End, d: &dyn Desk) -> bool {
    if end != End::Died {
        return false;
    }
    for i in 0..TRIES {
        if i > 0 {
            d.pause();
        }
        if d.other_aroot() {
            return false;
        }
        if !d.pending() {
            return true;
        }
        d.restore();
    }
    !d.pending()
}

struct Live;

impl Desk for Live {
    fn other_aroot(&self) -> bool {
        unsafe {
            match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, INSTANCE) {
                Ok(h) => {
                    let _ = CloseHandle(h);
                    true
                }
                Err(_) => false,
            }
        }
    }

    fn pending(&self) -> bool {
        crate::system::shell::taskbar_state_saved() || !crate::system::shell::taskbar_visible()
    }

    fn restore(&self) {
        // An Aroot that starts right now takes the turn to save the state: one or the other,
        // and the one that comes second sees what the first did.
        let Some(_turn) = taskbar_turn(3000) else { return };
        if !self.other_aroot() {
            crate::system::shell::restore_taskbar();
        }
    }

    fn pause(&self) {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// Blocked until Aroot says it quit (`clean`) or is gone (`process`); both = a clean quit.
fn wait(clean: HANDLE, process: HANDLE) -> End {
    let r = unsafe { WaitForMultipleObjects(&[clean, process], false, INFINITE) };
    match r.0.wrapping_sub(WAIT_OBJECT_0.0) {
        0 => End::Clean,
        1 => End::Died,
        _ => End::Nothing,
    }
}

fn watch(pid: u32) -> End {
    let name = event_name(pid);
    unsafe {
        // The event lives as long as that Aroot does (and no longer: nobody else keeps it
        // before this). Gone already = it ended while the guard was starting.
        let Ok(clean) = OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(name.as_ptr())) else {
            return if crate::system::sysinfo::is_aroot_pid(pid) { End::Nothing } else { End::Died };
        };
        // By name, before any handle: never one to a process that is not Aroot.
        let process = if crate::system::sysinfo::is_aroot_pid(pid) { OpenProcess(PROCESS_SYNCHRONIZE, false, pid).ok() } else { None };
        let Some(process) = process else {
            let clean_already = WaitForSingleObject(clean, 0) == WAIT_OBJECT_0;
            return if clean_already { End::Clean } else if crate::system::sysinfo::is_aroot_pid(pid) { End::Nothing } else { End::Died };
        };
        // Nothing below needs more than a few pages until the wait ends.
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        wait(clean, process)
    }
}

/// `aroot --guard <pid> [--wait] [--no-taskbar]`. The exit code says nothing (nobody waits for it).
pub fn cli(args: &[String]) {
    let Some(pid) = args.first().and_then(|a| a.parse::<u32>().ok()).filter(|p| *p != 0) else { return };
    let no_taskbar = args.iter().any(|a| a == NO_TASKBAR);
    if !args.iter().any(|a| a == "--wait") {
        if let Err(e) = spawn(&command(pid, true, no_taskbar)) {
            log(&format!("guard: not started: {e}"));
        }
        return;
    }
    // One guard per Aroot, whoever asks.
    let one = wide(&format!("Local\\aroot.GuardOne.{pid}"));
    let Some(_one) = turn(PCWSTR(one.as_ptr()), 0) else { return };
    let end = watch(pid);
    if end == End::Died && !Live.other_aroot() && crate::system::solo::left_dark() {
        // Displays it had turned off for a game (ADR-051).
        crate::system::solo::light_up();
    }
    if no_taskbar || end != End::Died || Live.other_aroot() || !Live.pending() {
        return;
    }
    log("guard: Aroot ended without cleaning up; the Windows taskbar goes back");
    if !finish(end, &Live) && !Live.other_aroot() {
        log("guard: the taskbar could not be put back (is Explorer running?); the next start or --restore-taskbar does it");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;

    /// A desk that only notes what would happen.
    struct Dry {
        other: Cell<bool>,
        pending: Cell<bool>,
        /// The restore that works (Explorer is back); u32::MAX = never.
        works_at: u32,
        did: RefCell<Vec<&'static str>>,
    }

    impl Dry {
        fn new(other: bool, pending: bool, works_at: u32) -> Dry {
            Dry { other: Cell::new(other), pending: Cell::new(pending), works_at, did: RefCell::new(Vec::new()) }
        }
        fn count(&self, what: &str) -> u32 {
            self.did.borrow().iter().filter(|d| **d == what).count() as u32
        }
    }

    impl Desk for Dry {
        fn other_aroot(&self) -> bool {
            self.other.get()
        }
        fn pending(&self) -> bool {
            self.pending.get()
        }
        fn restore(&self) {
            self.did.borrow_mut().push("restore");
            if self.count("restore") >= self.works_at {
                self.pending.set(false);
            }
        }
        fn pause(&self) {
            self.did.borrow_mut().push("pause");
        }
    }

    #[test]
    fn only_a_death_without_a_goodbye_restores() {
        for end in [End::Clean, End::Nothing] {
            let d = Dry::new(false, true, 1);
            assert!(!finish(end, &d));
            assert!(d.did.borrow().is_empty(), "{end:?}");
        }
        let d = Dry::new(false, true, 1);
        assert!(finish(End::Died, &d));
        assert_eq!(*d.did.borrow(), ["restore", "pause"]);
    }

    #[test]
    fn nothing_hidden_or_another_aroot_is_left_alone() {
        let d = Dry::new(false, false, 1);
        assert!(finish(End::Died, &d));
        assert!(d.did.borrow().is_empty());
        let d = Dry::new(true, true, 1);
        assert!(!finish(End::Died, &d));
        assert!(d.did.borrow().is_empty());
    }

    #[test]
    fn explorer_restarting_is_waited_for_but_not_forever() {
        let d = Dry::new(false, true, 3);
        assert!(finish(End::Died, &d));
        assert_eq!(d.count("restore"), 3);
        let d = Dry::new(false, true, u32::MAX);
        assert!(!finish(End::Died, &d));
        assert_eq!((d.count("restore"), d.count("pause")), (TRIES, TRIES - 1));
    }

    #[test]
    fn the_command_line_says_what_to_guard() {
        assert_eq!(command(7, false, false), ["--guard", "7"]);
        assert_eq!(command(7, true, true), ["--guard", "7", "--wait", "--no-taskbar"]);
    }

    /// A process of ours that lives until its standard input closes.
    fn child() -> std::process::Child {
        std::process::Command::new("cmd.exe")
            .args(["/d", "/q", "/k", "rem"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()
            .expect("cmd.exe")
    }

    #[test]
    fn the_wait_tells_a_clean_quit_from_a_death() {
        unsafe {
            let ev = CreateEventW(None, true, false, None).unwrap();
            let mut c = child();
            let h = HANDLE(c.as_raw_handle());
            // It said goodbye and still runs (the last steps of its exit).
            SetEvent(ev).unwrap();
            assert_eq!(wait(ev, h), End::Clean);
            ResetEvent(ev).unwrap();
            // It ends without a word.
            drop(c.stdin.take());
            assert_eq!(wait(ev, h), End::Died);
            // Goodbye and gone: clean.
            SetEvent(ev).unwrap();
            assert_eq!(wait(ev, h), End::Clean);
            let _ = c.wait();
            let _ = CloseHandle(ev);
        }
    }

    #[test]
    fn one_turn_at_a_time_and_a_dead_holder_gives_it_back() {
        let name = wide(&format!("Local\\aroot.TurnTest.{}", std::process::id()));
        let p = name.as_ptr() as usize;
        let first = turn(PCWSTR(name.as_ptr()), 0).expect("free");
        // Another thread (a mutex is its thread's) does not get it while it is held.
        assert!(std::thread::spawn(move || turn(PCWSTR(p as *const u16), 0).is_none()).join().unwrap());
        drop(first);
        // A holder that ends without giving it back.
        std::thread::spawn(move || std::mem::forget(turn(PCWSTR(p as *const u16), 0))).join().unwrap();
        assert!(turn(PCWSTR(name.as_ptr()), 0).is_some());
    }
}
