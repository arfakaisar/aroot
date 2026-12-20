//! Which part of desktop glass (widgets) other apps' windows leave visible. The capture shows those
//! windows in the place of the glass under them, so what changes there is not the backdrop: a
//! terminal over half a widget must not make it render.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::system::sysinfo;

/// More pieces than this: taken as wholly visible (renders too often, never too little).
const MAX_PARTS: usize = 24;

pub(super) fn overlap(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

/// Does `a` lie entirely inside `b`?
pub(super) fn within(a: &RECT, b: &RECT) -> bool {
    a.left >= b.left && a.top >= b.top && a.right <= b.right && a.bottom <= b.bottom
}

/// `r` moved by `x`, `y`.
pub(super) fn shift(r: RECT, x: i32, y: i32) -> RECT {
    RECT { left: r.left + x, top: r.top + y, right: r.right + x, bottom: r.bottom + y }
}

/// What `covers` leave of `r`, as separate rectangles. Empty = all of it is covered.
pub(super) fn uncovered(r: RECT, covers: &[RECT]) -> Vec<RECT> {
    let mut parts = vec![r];
    for c in covers {
        if !parts.iter().any(|p| overlap(p, c)) {
            continue;
        }
        let mut next = Vec::with_capacity(parts.len() + 3);
        for p in parts {
            if !overlap(&p, c) {
                next.push(p);
                continue;
            }
            let (top, bottom) = (p.top.max(c.top), p.bottom.min(c.bottom));
            let pieces = [
                RECT { bottom: top, ..p },
                RECT { top: bottom, ..p },
                RECT { top, bottom, right: c.left, ..p },
                RECT { top, bottom, left: c.right, ..p },
            ];
            next.extend(pieces.into_iter().filter(|q| q.right > q.left && q.bottom > q.top));
        }
        parts = next;
        if parts.len() > MAX_PARTS {
            return vec![r];
        }
    }
    parts
}

/// The windows of other apps above each of `glass` (window, the screen area it samples), as far as
/// they overlap that area. Our own windows don't count (they are excluded from capture), nor
/// hidden, cloaked, minimised or click-through layered ones (overlays that draw nothing). One walk
/// down the window order for all of them.
pub(super) fn above(glass: &[(HWND, RECT)]) -> Vec<Vec<RECT>> {
    let me = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
    let mut out = vec![Vec::new(); glass.len()];
    let mut list: Vec<RECT> = Vec::new();
    let mut left = glass.len();
    let mut cur = unsafe { GetTopWindow(None) };
    for _ in 0..4000 {
        let Ok(c) = cur else { break };
        if c.is_invalid() || left == 0 {
            break;
        }
        cur = unsafe { GetWindow(c, GW_HWNDNEXT) };
        if let Some(k) = glass.iter().position(|g| g.0 == c) {
            out[k] = list.iter().filter(|r| overlap(r, &glass[k].1)).copied().collect();
            left -= 1;
            continue;
        }
        unsafe {
            if !IsWindowVisible(c).as_bool() || IsIconic(c).as_bool() {
                continue;
            }
            let mut wr = RECT::default();
            if GetWindowRect(c, &mut wr).is_err() || !glass.iter().any(|g| overlap(&wr, &g.1)) {
                continue;
            }
            let ex = GetWindowLongW(c, GWL_EXSTYLE) as u32;
            if ex & WS_EX_LAYERED.0 != 0 && ex & WS_EX_TRANSPARENT.0 != 0 {
                continue;
            }
            if sysinfo::window_pid(c) == me || sysinfo::is_cloaked(c) {
                continue;
            }
            // Without the invisible resize borders, which show what is behind them.
            let mut fr = RECT::default();
            let ok = DwmGetWindowAttribute(c, DWMWA_EXTENDED_FRAME_BOUNDS, &mut fr as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_ok();
            list.push(if ok && fr.right > fr.left && fr.bottom > fr.top { fr } else { wr });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    fn area(v: &[RECT]) -> i32 {
        v.iter().map(|p| (p.right - p.left) * (p.bottom - p.top)).sum()
    }

    #[test]
    fn what_windows_leave_visible() {
        let w = r(100, 100, 200, 200);
        assert_eq!(uncovered(w, &[]), vec![w]);
        assert_eq!(uncovered(w, &[r(0, 0, 100, 300)]), vec![w], "edge to edge covers nothing");
        assert!(uncovered(w, &[r(0, 0, 300, 300)]).is_empty());
        // A terminal over the left part: the strip to the right of it is left.
        assert_eq!(uncovered(w, &[r(0, 0, 150, 300)]), vec![r(150, 100, 200, 200)]);
        // Two windows side by side cover it together.
        assert!(uncovered(w, &[r(0, 0, 150, 300), r(150, 0, 300, 300)]).is_empty());
        // A corner and a hole in the middle: nothing counted twice, nothing lost.
        let parts = uncovered(w, &[r(0, 0, 130, 130), r(140, 140, 160, 160)]);
        assert_eq!(area(&parts), 10_000 - 900 - 400);
        for (i, a) in parts.iter().enumerate() {
            assert!(parts[i + 1..].iter().all(|b| !overlap(a, b)));
        }
    }

    #[test]
    fn too_many_pieces_count_as_visible() {
        let w = r(0, 0, 1000, 10);
        let covers: Vec<RECT> = (0..40).map(|k| r(k * 20, 0, k * 20 + 10, 10)).collect();
        assert_eq!(uncovered(w, &covers), vec![w]);
    }
}
