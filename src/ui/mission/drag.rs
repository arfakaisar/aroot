//! Dragging a window in Mission Control onto another display: its thumbnail follows the pointer
//! over every display, and the drop moves the window there. Dropped anywhere else it goes back.
//!
//! Only the documented window calls, sent without waiting for the app (a hung one can't hold
//! Aroot up). Moving another app's window to another *desktop* is not possible that way: Windows
//! allows it for the caller's own windows only, so a drop on the strip says so.

use super::screen::{place_thumb, Screen};
use super::*;

/// The pointer moved this far with the button down: a drag (DIP).
const SLOP: f32 = 6.0;

/// To the first display's layer: the focus went away just after a window was sent off.
pub(super) const WM_FRONT: u32 = WM_APP + 561;
/// That long after the drop it is that window's doing.
const ARRIVES: Duration = Duration::from_millis(800);

pub(super) struct Drag {
    /// Whose window: the display and its entry.
    from: usize,
    i: usize,
    /// The window on screen while it is dragged.
    at: Rect,
    /// Pointer to its top left corner.
    grab: (f32, f32),
    /// A thumbnail for each other display.
    copies: Vec<(usize, isize)>,
}

/// A window's frame on another display: the same size (`k` = the new scale over the old one), at
/// most the room there is, at the same place within the work area.
pub(super) fn landed(f: &RECT, from: &RECT, to: &RECT, k: f32) -> RECT {
    let side = |a0: i32, a1: i32, f0: i32, f1: i32, t0: i32, t1: i32| {
        let len = (((a1 - a0) as f32 * k).round() as i32).clamp(1, (t1 - t0).max(1));
        let free = (f1 - f0) - (a1 - a0);
        // The share of the free room before it: a window at an edge stays at that edge.
        let share = if free > 0 { ((a0 - f0) as f32 / free as f32).clamp(0.0, 1.0) } else { 0.0 };
        let start = t0 + ((t1 - t0 - len) as f32 * share).round() as i32;
        (start, start + len)
    };
    let (l, r) = side(f.left, f.right, from.left, from.right, to.left, to.right);
    let (t, b) = side(f.top, f.bottom, from.top, from.bottom, to.top, to.bottom);
    RECT { left: l, top: t, right: r, bottom: b }
}

fn work_area(m: &RECT) -> Option<RECT> {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let ok = unsafe { GetMonitorInfoW(MonitorFromRect(m, MONITOR_DEFAULTTONULL), &mut mi).as_bool() };
    (ok && mi.rcMonitor == *m).then_some(mi.rcWork)
}

/// Move `h` from the display `from` to `to` (monitor, scale). The frame it will have there, or None:
/// it can't be moved (full screen, not answering, an administrator's app).
fn send(h: HWND, from: (RECT, f32), to: (RECT, f32)) -> Option<RECT> {
    if !crate::ui::dock::is_command_target(h) || crate::system::fullscreen::window_fills(h, &from.0) || unsafe { IsHungAppWindow(h).as_bool() } {
        return None;
    }
    let (fw, tw) = (work_area(&from.0)?, work_area(&to.0)?);
    let k = to.1 / from.1.max(0.1);
    unsafe {
        if IsZoomed(h).as_bool() {
            let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            GetWindowPlacement(h, &mut wp).ok()?;
            // (Placements count from the work area's corner, not from the monitor's.)
            let shift = |r: &RECT, m: &RECT, w: &RECT, d: i32| RECT { left: r.left + d * (w.left - m.left), top: r.top + d * (w.top - m.top), right: r.right + d * (w.left - m.left), bottom: r.bottom + d * (w.top - m.top) };
            let normal = landed(&shift(&wp.rcNormalPosition, &from.0, &fw, 1), &fw, &tw, k);
            wp.rcNormalPosition = shift(&normal, &to.0, &tw, -1);
            wp.showCmd = SW_SHOWNOACTIVATE.0 as u32;
            wp.flags = WPF_ASYNCWINDOWPLACEMENT;
            SetWindowPlacement(h, &wp).ok()?;
            let _ = ShowWindowAsync(h, SW_SHOWMAXIMIZED);
            return Some(tw);
        }
        let f = screen::frame_rect(h)?;
        let mut w = RECT::default();
        GetWindowRect(h, &mut w).ok()?;
        let n = landed(&f, &fw, &tw, k);
        // The invisible resize borders around the visible frame come along.
        let edge = |d: i32| (d.max(0) as f32 * k).round() as i32;
        let (x, y) = (n.left - edge(f.left - w.left), n.top - edge(f.top - w.top));
        let (cx, cy) = (n.right + edge(w.right - f.right) - x, n.bottom + edge(w.bottom - f.bottom) - y);
        let how = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
        if k != 1.0 {
            // Another scale: apps resize themselves when they arrive. First there, then the size.
            SetWindowPos(h, None, x, y, 0, 0, how | SWP_NOSIZE).ok()?;
        }
        SetWindowPos(h, None, x, y, cx, cy, how).ok()?;
        Some(n)
    }
}

impl Mission {
    /// There is somewhere to drag a window to. (Not on the way to another desktop: its windows go.)
    pub(super) fn can_drag(&self) -> bool {
        !self.sp.busy() && (self.screens.len() > 1 || (self.app.is_none() && self.sp.snap.list.len() > 1))
    }

    /// The pointer moved with the button down on a window. `x`, `y` on screen. true = a drag.
    pub(super) fn drag_to(&mut self, x: i32, y: i32) -> bool {
        if self.drag.is_none() {
            let Some((k, Some(Hit::Win(i)))) = self.pressed else { return false };
            let (px, py) = self.press_at;
            let far = SLOP * self.screens[k].s;
            if !self.can_drag() || self.phase != Phase::Shown || !self.open || ((x - px).abs().max((y - py).abs()) as f32) < far {
                return false;
            }
            self.lift(k, i);
        }
        let Some(d) = &mut self.drag else { return false };
        let (w, h) = (d.at.w(), d.at.h());
        let (l, t) = (x as f32 - d.grab.0, y as f32 - d.grab.1);
        d.at = Rect::new(l, t, l + w, t + h);
        self.show_drag();
        true
    }

    /// The window comes off its place, above all others, on every display.
    fn lift(&mut self, k: usize, i: usize) {
        let (px, py) = self.press_at;
        let Some(e) = self.screens[k].entries.get(i) else { return };
        let (h, at) = (e.hwnd, self.screens[k].global(&e.slot));
        self.raise_thumb(k, h);
        let copies = (0..self.screens.len()).filter(|&o| o != k).filter_map(|o| Some((o, unsafe { DwmRegisterThumbnail(self.screens[o].fg, h) }.ok()?))).collect();
        self.drag = Some(Drag { from: k, i, at, grab: (px as f32 - at.l, py as f32 - at.t), copies });
        // (A message was about the drop before.)
        if self.sp.note.take().is_some() {
            self.render_strips();
        }
        // Without the rim and the title.
        let area = self.screens[k].around(Hit::Win(i));
        self.render(k, Some(area));
    }

    fn show_drag(&self) {
        let Some(d) = &self.drag else { return };
        let Some(e) = self.screens[d.from].entries.get(d.i) else { return };
        for (o, t) in std::iter::once((d.from, e.thumb)).chain(d.copies.iter().copied()) {
            let sc = &self.screens[o];
            place_thumb(t, &e.src, &d.at.moved(-sc.ox as f32, -sc.oy as f32), 1.0);
        }
    }

    /// The button is up at `x`, `y` (on screen): onto that display, or back. true = it was a drag.
    pub(super) fn drop_at(&mut self, x: i32, y: i32) -> bool {
        let Some(d) = self.drag.take() else { return false };
        let to = self.screens.iter().position(|s| s.contains(x, y)).unwrap_or(d.from);
        let app = self.app.is_some();
        // On the picture of another desktop.
        let sc = &self.screens[to];
        let tile = sc.strip.hit((x - sc.ox) as f32, (y - sc.oy) as f32, None).filter(|_| !app && self.sp.can());
        let other_desktop = matches!(tile, Some(Hit::Space(i)) if self.sp.snap.current != Some(i));
        let h = self.screens[d.from].entries.get(d.i).map(|e| (e.hwnd, e.mini));
        let place = |s: &Screen| (s.mon(), s.s);
        let mut moved = None;
        if let Some((h, false)) = h.filter(|_| to != d.from && !other_desktop) {
            moved = send(h, place(&self.screens[d.from]), place(&self.screens[to]));
            if moved.is_none() {
                self.sp.note = Some((to, "This window can’t be moved to another display."));
            }
        } else if other_desktop {
            self.sp.note = Some((to, "Windows lets an app move only its own windows to another desktop."));
        }
        self.begin_shift(false);
        for (o, t) in &d.copies {
            if moved.is_none() || *o != to {
                unsafe {
                    let _ = DwmUnregisterThumbnail(*t);
                }
            }
        }
        self.sent = moved.and(h).map(|(h, _)| (h, Instant::now()));
        let new = d.copies.iter().find(|c| c.0 == to).map(|c| c.1);
        match (moved, new) {
            (Some(frame), Some(thumb)) => {
                let mut e = self.screens[d.from].entries.remove(d.i);
                e.unregister();
                let sc = &mut self.screens[to];
                e.thumb = thumb;
                e.real = sc.local(&frame);
                e.was = Some(d.at.moved(-sc.ox as f32, -sc.oy as f32));
                sc.entries.push(e);
                sc.arrange(app, true);
                self.screens[d.from].arrange(app, true);
                self.moved = true;
                log("mission control: a window went to another display");
            }
            (Some(_), None) => {
                // (No thumbnail there: it is on its way all the same.)
                let e = self.screens[d.from].entries.remove(d.i);
                e.unregister();
                self.screens[d.from].arrange(app, true);
            }
            _ => {
                let sc = &mut self.screens[d.from];
                let at = d.at.moved(-sc.ox as f32, -sc.oy as f32);
                if let Some(e) = sc.entries.get_mut(d.i) {
                    e.was = Some(at);
                }
            }
        }
        self.render_all();
        self.apply(1.0);
        self.frames();
        true
    }

    /// Given up (Esc, the mouse went elsewhere): it goes back to its place. true = it was a drag.
    pub(super) fn cancel_drag(&mut self) -> bool {
        if self.drag.is_none() {
            return false;
        }
        self.pressed = None;
        // (A point on no display: let go at home.)
        self.drop_at(i32::MIN / 2, i32::MIN / 2)
    }

    /// A window went to another display a moment ago.
    pub(super) fn just_sent(&self) -> bool {
        self.open && self.sent.is_some_and(|s| s.1.elapsed() < ARRIVES)
    }

    /// `front` is that window (or nobody, on the way): the overlay takes the focus back, once.
    pub(super) fn takes_back(&mut self, front: HWND) -> bool {
        let sent = self.sent.take();
        self.open && sent.is_some_and(|s| front == s.0 || front.is_invalid())
    }

    /// Closing: no drag goes on, nothing moves. The window goes back from under the pointer.
    pub(super) fn forget_drag(&mut self) {
        if let Some(d) = self.drag.take() {
            let sc = &mut self.screens[d.from];
            let at = d.at.moved(-sc.ox as f32, -sc.oy as f32);
            if let Some(e) = sc.entries.get_mut(d.i) {
                e.slot = at;
            }
            for (_, t) in d.copies {
                unsafe {
                    let _ = DwmUnregisterThumbnail(t);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: RECT = RECT { left: 0, top: 48, right: 2560, bottom: 1600 };
    const B: RECT = RECT { left: 2560, top: 0, right: 4480, bottom: 1040 };

    fn r(l: i32, t: i32, rt: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: rt, bottom: b }
    }

    #[test]
    fn a_window_keeps_its_place_and_size() {
        // From 150 % to 100 %: two thirds of the pixels.
        let k = 1.0 / 1.5;
        let n = landed(&r(0, 48, 1200, 948), &A, &B, k);
        assert_eq!(n, r(2560, 0, 3360, 600), "top left stays top left");
        let n = landed(&r(1360, 700, 2560, 1600), &A, &B, k);
        assert_eq!((n.right, n.bottom), (B.right, B.bottom), "bottom right stays bottom right");
        let n = landed(&r(680, 374, 1880, 1274), &A, &B, k);
        assert!(((n.left + n.right) / 2 - 3520).abs() <= 1 && ((n.top + n.bottom) / 2 - 520).abs() <= 1, "the middle stays the middle");
    }

    #[test]
    fn it_never_hangs_over_the_edge() {
        for k in [0.5, 1.0, 1.5, 2.25] {
            for w in [r(-700, 20, 1200, 1500), r(2000, 1200, 3600, 2400), r(0, 48, 2560, 1600), r(-50, 0, 2700, 1700)] {
                let n = landed(&w, &A, &B, k);
                assert!(n.left >= B.left && n.right <= B.right && n.top >= B.top && n.bottom <= B.bottom, "{w:?} x{k}: {n:?}");
                assert!(n.right > n.left && n.bottom > n.top);
            }
        }
    }
}
