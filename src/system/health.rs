//! What Aroot itself holds: threads, handles, GDI and USER objects. A leak shows here long before
//! something fails for lack of them. Looked at only when something happened anyway (the displays
//! changed, a game ended, the PC was unlocked), and written to the log only when it grew.

use std::sync::Mutex;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, GetGuiResources, GetProcessHandleCount, GR_GDIOBJECTS, GR_USEROBJECTS};

/// Threads, handles, GDI objects, USER objects.
type Counts = [u32; 4];
const NAMES: [&str; 4] = ["threads", "handles", "GDI", "USER"];
/// Growth worth a line, for each.
const STEP: Counts = [25, 400, 150, 150];

/// (at the first look, at the last line in the log).
static SEEN: Mutex<Option<(Counts, Counts)>> = Mutex::new(None);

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
        Some([threads?, handles, GetGuiResources(me, GR_GDIOBJECTS), GetGuiResources(me, GR_USEROBJECTS)])
    }
}

/// The log line, if something grew by its `STEP` since the last one.
fn line(why: &str, start: &Counts, last: &Counts, now: &Counts) -> Option<String> {
    if !(0..4).any(|i| now[i] >= last[i].saturating_add(STEP[i])) {
        return None;
    }
    let all: Vec<String> = (0..4).map(|i| format!("{} {} ({:+})", NAMES[i], now[i], now[i] as i64 - start[i] as i64)).collect();
    Some(format!("health ({why}): {}, since the start", all.join(", ")))
}

/// Look now; `why` = what happened. The first call only remembers.
pub fn check(why: &str) {
    let Some(now) = counts() else { return };
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    match &mut *seen {
        None => *seen = Some((now, now)),
        Some((start, last)) => {
            if let Some(l) = line(why, start, last, &now) {
                *last = now;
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
        let start = [40, 900, 200, 90];
        assert_eq!(line("unlock", &start, &start, &[45, 1200, 210, 60]), None);
        let now = [40, 1300, 190, 90];
        assert_eq!(line("game over", &start, &start, &now).as_deref(), Some("health (game over): threads 40 (+0), handles 1300 (+400), GDI 190 (-10), USER 90 (+0), since the start"));
        // Told once: the next line needs another step.
        assert_eq!(line("game over", &start, &now, &[40, 1400, 190, 90]), None);
    }

    #[test]
    fn own_counts() {
        let c = counts().expect("own process");
        assert!(c[0] >= 1 && c[1] >= 1, "{c:?}");
    }
}
