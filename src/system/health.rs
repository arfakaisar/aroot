//! What Aroot itself holds: threads, handles, GDI and USER objects, private memory. A leak shows here long before
//! something fails for lack of them. Looked at only when something happened anyway (the displays
//! changed, a game ended, the PC was unlocked), and written to the log only when it grew, and once a
//! day (`daily`, with the clock's minute): a slow leak shows between those lines.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, GetGuiResources, GetProcessHandleCount, GR_GDIOBJECTS, GR_USEROBJECTS};

/// Threads, handles, GDI objects, USER objects, private memory (MB).
type Counts = [u32; 5];
const NAMES: [&str; 5] = ["threads", "handles", "GDI", "USER", "private MB"];
/// Growth worth a line, for each.
const STEP: Counts = [25, 400, 150, 150, 80];
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// (at the first look, at the last line in the log, when that was).
static SEEN: Mutex<Option<(Counts, Counts, Instant)>> = Mutex::new(None);

/// Memory only this process uses, committed (what Task Manager's "commit size" says).
fn private_mb() -> Option<u32> {
    let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: the longer structure, with its own size.
    unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut m as *mut _ as *mut PROCESS_MEMORY_COUNTERS, size) }.ok()?;
    Some((m.PrivateUsage >> 20) as u32)
}

fn counts() -> Option<Counts> {
    unsafe {
        let me = GetCurrentProcess();
        let mut handles = 0u32;
        GetProcessHandleCount(me, &mut handles).ok()?;
        // The snapshot has each process's thread count: nothing is opened.
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut threads = None;
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            if e.th32ProcessID == GetCurrentProcessId() {
                threads = Some(e.cntThreads);
                break;
            }
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
        Some([threads?, handles, GetGuiResources(me, GR_GDIOBJECTS), GetGuiResources(me, GR_USEROBJECTS), private_mb()?])
    }
}

/// The log line, if something grew by its `STEP` since the last one (or `anyway`).
fn line(why: &str, start: &Counts, last: &Counts, now: &Counts, anyway: bool) -> Option<String> {
    if !anyway && !(0..now.len()).any(|i| now[i] >= last[i].saturating_add(STEP[i])) {
        return None;
    }
    let all: Vec<String> = (0..now.len()).map(|i| format!("{} {} ({:+})", NAMES[i], now[i], now[i] as i64 - start[i] as i64)).collect();
    Some(format!("health ({why}): {}, since the start", all.join(", ")))
}

/// Look now; `why` = what happened. The first call only remembers.
pub fn check(why: &str) {
    look(why, false);
}

/// A line a day after the last one. Called with the clock's minute: until then one comparison.
pub fn daily() {
    let due = SEEN.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|s| s.2.elapsed() >= DAY);
    if due {
        look("a day", true);
    }
}

fn look(why: &str, anyway: bool) {
    let Some(now) = counts() else { return };
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    match &mut *seen {
        None => *seen = Some((now, now, Instant::now())),
        Some((start, last, at)) => {
            if let Some(l) = line(why, start, last, &now, anyway) {
                (*last, *at) = (now, Instant::now());
                drop(seen);
                crate::util::log(&l);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_growth_is_told() {
        let start = [40, 900, 200, 90, 60];
        assert_eq!(line("unlock", &start, &start, &[45, 1200, 210, 60, 130], false), None);
        let now = [40, 1300, 190, 90, 62];
        assert_eq!(
            line("game over", &start, &start, &now, false).as_deref(),
            Some("health (game over): threads 40 (+0), handles 1300 (+400), GDI 190 (-10), USER 90 (+0), private MB 62 (+2), since the start")
        );
        // Told once: the next line needs another step, or a day.
        assert_eq!(line("game over", &start, &now, &[40, 1400, 190, 90, 62], false), None);
        assert!(line("a day", &start, &now, &now, true).is_some());
        // Memory alone is worth one too.
        assert!(line("unlock", &start, &now, &[40, 1300, 190, 90, 142], false).is_some());
    }

    #[test]
    fn own_counts() {
        let c = counts().expect("own process");
        assert!(c[0] >= 1 && c[1] >= 1 && c[4] >= 1, "{c:?}");
    }
}
