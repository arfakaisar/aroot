//! One display alone, for as long as a game needs it (ADR-051): every other display goes off, and
//! comes back just as it was.
//!
//! The layout is applied, never saved: Windows keeps the user's own one in its database. Whatever
//! happens to Aroot, a restart of Windows, Win+P or `SDC_USE_DATABASE_CURRENT` brings that back. On
//! top of it: Aroot gives the displays back when the game ends and when it quits, the crash path
//! does (`emergency`), and a mark on disk tells the guard and the next start that somebody still
//! has to (`left_dark`).
//!
//! Windows moves the windows of a display that goes off to one that is still on, a borderless game
//! included, and puts them back when the display returns. No window is touched here.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::POINTL;

use super::controls::Worker;
use crate::util::log;

static SOLO: Worker = Worker::new("aroot-solo");

type Layout = (Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>);

struct Saved(Layout);
// (Plain numbers from Windows; the unions in them keep the compiler from seeing that.)
unsafe impl Send for Saved {}

/// The layout from before. Held during a switch: one at a time.
static SAVED: Mutex<Option<Saved>> = Mutex::new(None);
/// Displays are off because of us, or about to be (read by the crash path too).
static ON: AtomicBool = AtomicBool::new(false);

fn mark() -> PathBuf {
    crate::config::dir().join("displays_off.txt")
}

pub fn active() -> bool {
    ON.load(Ordering::Acquire)
}

/// Every display but the one whose top left is `at` goes off. Returns at once; `active` turns false
/// again if Windows refuses.
pub fn keep_only(at: (i32, i32)) {
    if ON.swap(true, Ordering::AcqRel) {
        return;
    }
    // (With the taskbar left alone nobody else has started it.)
    super::guard::start_for_displays();
    SOLO.run(move || {
        let mut saved = SAVED.lock().unwrap_or_else(|e| e.into_inner());
        // (Taken back before it began.)
        if !active() || saved.is_some() {
            return;
        }
        let r = switch(at);
        match r {
            Ok(l) => *saved = Some(Saved(l)),
            Err(e) => {
                ON.store(false, Ordering::Release);
                let _ = std::fs::remove_file(mark());
                log(&format!("one display alone: {e}"));
            }
        }
    });
}

fn switch(at: (i32, i32)) -> Result<Layout, String> {
    let (paths, modes) = super::display::active_layout().ok_or("the display layout can't be read")?;
    let (p, m) = alone(&paths, &modes, at).ok_or("nothing to turn off")?;
    // Before the switch: from then on somebody has to undo it.
    crate::config::write_atomic(&mark(), b"1").map_err(|e| format!("no mark, displays left on: {e}"))?;
    match apply(&p, &m) {
        0 => Ok((paths, modes)),
        e => Err(format!("SetDisplayConfig failed: {e}")),
    }
}

/// The other displays back. Returns at once.
pub fn give_back() {
    SOLO.run(give_back_now);
}

/// The same, done when it returns (quitting). If Windows refuses, the mark stays and the next call
/// tries again, with Windows' own layout: the saved one may be old by then.
pub fn give_back_now() {
    if !ON.swap(false, Ordering::AcqRel) && !left_dark() {
        return;
    }
    let mut saved = SAVED.lock().unwrap_or_else(|e| e.into_inner());
    let r = match saved.take() {
        Some(Saved((p, m))) => match apply(&p, &m) {
            0 => 0,
            // A display of that layout is gone: Windows' own one for those that are left.
            _ => restore_own(),
        },
        None if left_dark() => restore_own(),
        // Asked for, not begun.
        None => return,
    };
    if r == 0 {
        let _ = std::fs::remove_file(mark());
    } else {
        log(&format!("one display alone: the others could not be turned on again: {r}"));
    }
}

/// The displays are on again without us (Win+P, a cable): that layout stays.
pub fn forget() {
    SOLO.run(|| {
        let mut saved = SAVED.lock().unwrap_or_else(|e| e.into_inner());
        ON.store(false, Ordering::Release);
        *saved = None;
        let _ = std::fs::remove_file(mark());
    });
}

/// A crash: Windows' own layout, with nothing from the heap and no lock. (The mark stays: at the
/// next start the same call changes nothing.)
pub fn emergency() {
    if ON.swap(false, Ordering::AcqRel) {
        restore_own();
    }
}

/// An Aroot that is gone left displays off.
pub fn left_dark() -> bool {
    mark().exists()
}

/// Turns on what an Aroot that is gone left off (its guard, the next start).
pub fn light_up() {
    let r = restore_own();
    if r == 0 {
        let _ = std::fs::remove_file(mark());
        log("one display alone: an earlier Aroot left displays off, turned on again");
    } else {
        // (The mark stays: the next start tries again.)
        log(&format!("one display alone: an earlier Aroot left displays off, they could not be turned on again: {r}"));
    }
}

/// The layout Windows has saved for the displays that are connected.
fn restore_own() -> i32 {
    unsafe { SetDisplayConfig(None, None, SDC_APPLY | SDC_USE_DATABASE_CURRENT) }
}

fn apply(p: &[DISPLAYCONFIG_PATH_INFO], m: &[DISPLAYCONFIG_MODE_INFO]) -> i32 {
    unsafe { SetDisplayConfig(Some(p), Some(m), SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES) }
}

/// Where a path's picture sits on the desktop.
fn place(p: &DISPLAYCONFIG_PATH_INFO, modes: &[DISPLAYCONFIG_MODE_INFO]) -> Option<(i32, i32)> {
    let m = modes.get(unsafe { p.sourceInfo.Anonymous.modeInfoIdx } as usize)?;
    (m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE).then(|| {
        let o = unsafe { m.Anonymous.sourceMode.position };
        (o.x, o.y)
    })
}

/// The layout with only the display at `at` (and what mirrors it), which becomes the main one.
/// None: no such display, or no other.
fn alone(paths: &[DISPLAYCONFIG_PATH_INFO], modes: &[DISPLAYCONFIG_MODE_INFO], at: (i32, i32)) -> Option<Layout> {
    let keep: Vec<_> = paths.iter().filter(|p| place(p, modes) == Some(at)).copied().collect();
    if keep.is_empty() || keep.len() == paths.len() {
        return None;
    }
    let mut modes = modes.to_vec();
    for m in modes.iter_mut().filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE) {
        // The main display is the one at 0,0.
        let o = unsafe { m.Anonymous.sourceMode.position };
        m.Anonymous.sourceMode.position = POINTL { x: o.x - at.0, y: o.y - at.1 };
    }
    Some((keep, modes))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Displays at these places, each with a source mode; a place given twice is mirrored.
    fn layout(at: &[(i32, i32)]) -> Layout {
        let (mut paths, mut modes) = (Vec::new(), Vec::new());
        for (i, &(x, y)) in at.iter().enumerate() {
            let mut m = DISPLAYCONFIG_MODE_INFO { infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, ..Default::default() };
            m.Anonymous.sourceMode.position = POINTL { x, y };
            modes.push(m);
            let mut p = DISPLAYCONFIG_PATH_INFO::default();
            p.sourceInfo.Anonymous.modeInfoIdx = i as u32;
            p.targetInfo.id = i as u32;
            paths.push(p);
        }
        (paths, modes)
    }

    fn kept(l: &Layout) -> Vec<(u32, (i32, i32))> {
        l.0.iter().map(|p| (p.targetInfo.id, place(p, &l.1).unwrap())).collect()
    }

    #[test]
    fn the_chosen_display_stays_and_becomes_the_main_one() {
        let (p, m) = layout(&[(1920, -297), (0, 0)]);
        assert_eq!(kept(&alone(&p, &m, (0, 0)).unwrap()), [(1, (0, 0))]);
        assert_eq!(kept(&alone(&p, &m, (1920, -297)).unwrap()), [(0, (0, 0))]);
        // The layout to go back to is untouched.
        assert_eq!(place(&p[0], &m), Some((1920, -297)));
    }

    #[test]
    fn never_every_display_and_never_for_nothing() {
        let (p, m) = layout(&[(0, 0)]);
        assert!(alone(&p, &m, (0, 0)).is_none(), "it is the only one");
        let (p, m) = layout(&[(0, 0), (1920, 0)]);
        assert!(alone(&p, &m, (500, 0)).is_none(), "no display there");
        assert!(alone(&[], &[], (0, 0)).is_none());
        // Mirrored: both panels show the chosen display.
        let (p, m) = layout(&[(0, 0), (0, 0)]);
        assert!(alone(&p, &m, (0, 0)).is_none());
        let (p, m) = layout(&[(0, 0), (0, 0), (1920, 0)]);
        assert_eq!(alone(&p, &m, (0, 0)).unwrap().0.len(), 2);
    }

    #[test]
    fn a_path_without_a_source_mode_is_no_display() {
        let (mut p, m) = layout(&[(0, 0), (1920, 0)]);
        p[0].sourceInfo.Anonymous.modeInfoIdx = u32::MAX;
        assert!(alone(&p, &m, (0, 0)).is_none());
    }

    /// This PC's layout, asked of Windows without applying anything.
    #[test]
    fn windows_would_take_it() {
        let Some((p, m)) = super::super::display::active_layout() else { return };
        for at in p.iter().filter_map(|x| place(x, &m)).collect::<Vec<_>>() {
            let Some((p, m)) = alone(&p, &m, at) else { continue };
            let r = unsafe { SetDisplayConfig(Some(&p), Some(&m), SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES) };
            // (5: a session without the right to change displays, such as a remote one.)
            assert!(r == 0 || r == 5, "{at:?}: {r}");
        }
    }
}
