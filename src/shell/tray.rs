//! What the tray host answers in shell mode, where no Explorer takes the forwarded calls
//! (runs on the tray thread, `system/tray.rs`):
//!  - `Shell_NotifyIconGetRect` (WM_COPYDATA 3): the icon's rect in the menu bar (an icon behind
//!    the overflow chevron: the chevron's), so apps put their pop-ups under it.
//!  - AppBar messages (WM_COPYDATA 0): minimal answers. QUERYPOS / SETPOS accept the asked rect
//!    as it is, GETSTATE says "always on top", GETTASKBARPOS returns FALSE: writing the answer
//!    into the caller's block needs a handle to its process (`SHLockShared` duplicates one), which
//!    the safety rules don't allow. Other apps can still
//!    read the menu bar's rect from our `Shell_TrayWnd` (`GetWindowRect`).

use std::sync::Mutex;

use windows::core::GUID;
use windows::Win32::Foundation::*;

/// The tray host's rect (the menu bar), the tray area, and each shown icon's rect.
struct Rects {
    host: RECT,
    area: RECT,
    icons: Vec<(u64, RECT)>,
}

static RECTS: Mutex<Rects> = Mutex::new(Rects { host: RECT { left: 0, top: 0, right: 0, bottom: 0 }, area: RECT { left: 0, top: 0, right: 0, bottom: 0 }, icons: Vec::new() });

/// The menu bar laid out its tray (UI thread). true = the host rect changed (place the host).
pub fn set_rects(host: RECT, area: RECT, icons: Vec<(u64, RECT)>) -> bool {
    let Ok(mut r) = RECTS.lock() else { return false };
    let moved = r.host != host;
    r.host = host;
    r.area = area;
    r.icons = icons;
    moved
}

/// The rect our `Shell_TrayWnd` takes in shell mode (the menu bar), once known.
pub fn host_rect() -> Option<RECT> {
    let r = RECTS.lock().ok()?.host;
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

fn rd_u32(d: &[u8], off: usize) -> Option<u32> {
    d.get(off..off + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn make_lparam(x: i32, y: i32) -> isize {
    ((x as u16 as u32) | ((y as u16 as u32) << 16)) as i32 as isize
}

/// `Shell_NotifyIconGetRect` (pure parsing; the lookup is passed in). WINNOTIFYICONIDENTIFIER:
/// magic, message (1 = top-left, 2 = bottom-right), size, padding, hWnd (32-bit), uID, guid.
pub fn icon_rect_answer(d: &[u8], find: &dyn Fn(HWND, u32, Option<GUID>) -> Option<u64>) -> isize {
    let (Some(msg), Some(h), Some(uid)) = (rd_u32(d, 4), rd_u32(d, 16), rd_u32(d, 20)) else { return 0 };
    let guid = d.get(24..40).map(|b| GUID::from_values(u32::from_le_bytes([b[0], b[1], b[2], b[3]]), u16::from_le_bytes([b[4], b[5]]), u16::from_le_bytes([b[6], b[7]]), [b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]])).filter(|g| *g != GUID::zeroed());
    let owner = HWND(h as i32 as isize as *mut _);
    let id = find(owner, uid, guid);
    let Ok(r) = RECTS.lock() else { return 0 };
    let rect = id.and_then(|id| r.icons.iter().find(|(i, _)| *i == id).map(|(_, rc)| *rc)).unwrap_or(r.area);
    if rect.right <= rect.left {
        return 0;
    }
    match msg {
        1 => make_lparam(rect.left, rect.top),
        2 => make_lparam(rect.right, rect.bottom),
        _ => 0,
    }
}

const ABM_NEW: u32 = 0;
const ABM_REMOVE: u32 = 1;
const ABM_QUERYPOS: u32 = 2;
const ABM_SETPOS: u32 = 3;
const ABM_GETSTATE: u32 = 4;
const ABM_GETTASKBARPOS: u32 = 5;
const ABM_ACTIVATE: u32 = 6;
const ABM_GETAUTOHIDEBAR: u32 = 7;
const ABM_SETAUTOHIDEBAR: u32 = 8;
const ABM_WINDOWPOSCHANGED: u32 = 9;
const ABM_SETSTATE: u32 = 10;
const ABM_GETAUTOHIDEBAREX: u32 = 11;
const ABM_SETAUTOHIDEBAREX: u32 = 12;
const ABS_ALWAYSONTOP: isize = 2;

/// An AppBar message's answer (pure: unit tested). The 64-byte block: APPBARDATA with 32-bit
/// handles (40 bytes), then the message at 40.
pub fn appbar_answer(d: &[u8]) -> isize {
    let Some(msg) = rd_u32(d, 40) else { return 0 };
    match msg {
        ABM_NEW | ABM_REMOVE | ABM_QUERYPOS | ABM_SETPOS | ABM_ACTIVATE | ABM_WINDOWPOSCHANGED | ABM_SETSTATE | ABM_SETAUTOHIDEBAR | ABM_SETAUTOHIDEBAREX => 1,
        ABM_GETSTATE => ABS_ALWAYSONTOP,
        // No auto-hide bar anywhere.
        ABM_GETAUTOHIDEBAR | ABM_GETAUTOHIDEBAREX => 0,
        // FALSE: the answer goes into a block in the caller's process (see the module note).
        ABM_GETTASKBARPOS => 0,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn appbar(msg: u32) -> Vec<u8> {
        let mut d = vec![0u8; 64];
        d[0..4].copy_from_slice(&40u32.to_le_bytes());
        d[40..44].copy_from_slice(&msg.to_le_bytes());
        d
    }

    #[test]
    fn appbar_answers() {
        assert_eq!(appbar_answer(&appbar(ABM_NEW)), 1);
        assert_eq!(appbar_answer(&appbar(ABM_QUERYPOS)), 1);
        assert_eq!(appbar_answer(&appbar(ABM_SETPOS)), 1);
        assert_eq!(appbar_answer(&appbar(ABM_GETSTATE)), ABS_ALWAYSONTOP);
        assert_eq!(appbar_answer(&appbar(ABM_GETAUTOHIDEBAR)), 0);
        assert_eq!(appbar_answer(&appbar(ABM_GETTASKBARPOS)), 0);
        assert_eq!(appbar_answer(&[0u8; 10]), 0, "a short block is not read past its end");
    }

    #[test]
    fn icon_rects() {
        set_rects(RECT { left: 0, top: 0, right: 1920, bottom: 36 }, RECT { left: 1500, top: 0, right: 1600, bottom: 36 }, vec![(7, RECT { left: 1510, top: 4, right: 1538, bottom: 32 })]);
        let mut d = vec![0u8; 40];
        d[4..8].copy_from_slice(&1u32.to_le_bytes());
        d[16..20].copy_from_slice(&0x1234u32.to_le_bytes());
        d[20..24].copy_from_slice(&5u32.to_le_bytes());
        let find = |h: HWND, uid: u32, _g: Option<GUID>| (h.0 as isize == 0x1234 && uid == 5).then_some(7u64);
        assert_eq!(icon_rect_answer(&d, &find), make_lparam(1510, 4));
        d[4..8].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(icon_rect_answer(&d, &find), make_lparam(1538, 32));
        // An icon not in the bar: the tray area.
        let none = |_: HWND, _: u32, _: Option<GUID>| None;
        assert_eq!(icon_rect_answer(&d, &none), make_lparam(1600, 36));
        assert_eq!(host_rect(), Some(RECT { left: 0, top: 0, right: 1920, bottom: 36 }));
    }
}
