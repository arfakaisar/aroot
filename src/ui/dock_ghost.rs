//! The Dock's ghost (ADR-039): the picture the Dock had on the display it is leaving, on glass of
//! its own. It slides out there while the Dock itself already comes up on the other display, so a
//! hand-over takes one slide instead of two. Two click-through windows, made the first time the
//! Dock is called away and hidden between two hand-overs; nothing of it runs at rest.

use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::ui::backdrop::{Backdrop, GlassHost, Look};
use crate::ui::dock::Dock;
use crate::ui::gfx::{Gfx, Surface};

/// The old Dock is out when the new one is up (`SHOW_SECS`).
const SLIDE_SECS: f32 = 0.20;
/// Reduce Motion: it fades where it is.
const FADE_SECS: f32 = 0.16;
/// Further out than this when it is called away: hardly anything is left to slide (the pill is
/// already there), the Dock just finishes on its own.
const MAX_OUT: f32 = 0.4;

pub struct DockGhost {
    host: GlassHost,
    fg: HWND,
    surf: Surface,
    run: Option<Run>,
}

/// One slide out.
struct Run {
    t0: Instant,
    /// The picture and the plate where the Dock had them (screen px).
    pic: RECT,
    plate: RECT,
    radius: f32,
    /// How far it goes (px), and the edge of its display, where it ends.
    travel: f32,
    edge: i32,
    /// That display (the frames follow the fastest one something moves on).
    mon: RECT,
    fade: bool,
}

/// Where the ghost is after `t` s: how far down (px) and how visible (0..1). None = gone.
fn pose(t: f32, travel: f32, fade: bool) -> Option<(i32, f32)> {
    let secs = if fade { FADE_SECS } else { SLIDE_SECS };
    let k = t / secs;
    if k >= 1.0 {
        return None;
    }
    Some(if fade { (0, 1.0 - k.max(0.0)) } else { ((k.max(0.0).powi(2) * travel).round() as i32, 1.0) })
}

/// The rows of `r`, moved down by `dy`, that are above `edge`.
fn rows_above(r: &RECT, dy: i32, edge: i32) -> i32 {
    (edge - r.top - dy).clamp(0, r.bottom - r.top)
}

impl DockGhost {
    /// `bg` and `fg` (owned by `bg`) are click-through windows of the caller's.
    pub fn new(g: &Gfx, bd: Option<&Backdrop>, bg: HWND, fg: HWND, dark: bool) -> windows::core::Result<DockGhost> {
        let mut host = GlassHost::new(bd, bg, dark);
        host.set_look(Look::Dock);
        host.set_opacity(0.0);
        Ok(DockGhost { host, fg, surf: Surface::new(g, 1, 1)?, run: None })
    }

    pub fn owns(&self, h: HWND) -> bool {
        h == self.host.hwnd || h == self.fg
    }

    /// Take over the Dock's picture where it is now, above it. false = there is none worth it:
    /// the Dock is (nearly) out, or Windows refused.
    pub fn start(&mut self, dock: &Dock, fade: bool) -> bool {
        let out = dock.hide_value();
        if out > MAX_OUT || dock.wants_hidden() && dock.fully_hidden() {
            return false;
        }
        let (src, pic) = dock.picture();
        if self.surf.copy_from(src).is_err() {
            return false;
        }
        let (plate, radius) = dock.plate();
        self.host.set_dark(dock.host.is_dark());
        self.run = Some(Run { t0: crate::ui::motion::now(), pic, plate, radius, travel: dock.travel() * (1.0 - out), edge: dock.geo.mon.bottom, mon: dock.geo.mon, fade });
        // The first frame is exactly the Dock: nothing is seen of the change.
        if !self.draw(0, 1.0) {
            self.hide();
            return false;
        }
        unsafe {
            let _ = ShowWindow(self.host.hwnd, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(self.fg, SW_SHOWNOACTIVATE);
        }
        self.host.shown();
        true
    }

    /// One frame. The display it is on while there are more.
    pub fn step(&mut self) -> Option<RECT> {
        let r = self.run.as_ref()?;
        let mon = r.mon;
        match pose(crate::ui::motion::since(r.t0), r.travel, r.fade) {
            Some((dy, a)) if self.draw(dy, a) => Some(mon),
            _ => {
                self.hide();
                None
            }
        }
    }

    fn draw(&mut self, dy: i32, alpha: f32) -> bool {
        let Some(r) = &self.run else { return false };
        let rows = rows_above(&r.pic, dy, r.edge);
        let (p, glass) = (r.plate, rows_above(&r.plate, dy, r.edge));
        if rows == 0 {
            return false;
        }
        if glass >= 2 {
            self.host.place_cut(p.left, p.top + dy, p.right - p.left, glass, r.radius, dy == 0, p.bottom - p.top);
            self.host.set_opacity(alpha);
        } else {
            self.host.set_opacity(0.0);
        }
        self.surf.present_top(self.fg, r.pic.left, r.pic.top + dy, rows, (alpha * 255.0).round() as u8)
    }

    /// Gone at once (it is out, a game, other displays).
    pub fn hide(&mut self) {
        if self.run.take().is_none() {
            return;
        }
        self.host.set_opacity(0.0);
        unsafe {
            let _ = ShowWindow(self.fg, SW_HIDE);
            let _ = ShowWindow(self.host.hwnd, SW_HIDE);
        }
        self.surf.release();
    }

    /// Fresh composition objects (`GlassHost::recover`).
    pub fn recover(&mut self, bd: Option<&Backdrop>) {
        self.host.recover(bd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_starts_where_the_dock_was_and_ends_out_of_sight() {
        assert_eq!(pose(0.0, 100.0, false), Some((0, 1.0)));
        let mut last = 0;
        for k in 1..20 {
            let (dy, a) = pose(k as f32 * SLIDE_SECS / 20.0, 100.0, false).unwrap();
            assert!(dy >= last && dy <= 100 && a == 1.0, "{k}: {dy} after {last}");
            last = dy;
        }
        assert!(last > 80);
        assert_eq!(pose(SLIDE_SECS, 100.0, false), None);
        // Reduce Motion: it stays where it is and fades.
        let (dy, a) = pose(FADE_SECS / 2.0, 100.0, true).unwrap();
        assert!(dy == 0 && (a - 0.5).abs() < 0.01);
        assert_eq!(pose(FADE_SECS, 100.0, true), None);
    }

    /// The picture is the Dock's, see-through parts included, and stays when the Dock draws on.
    #[test]
    fn the_picture_is_a_copy() {
        use crate::ui::gfx::col;
        let g = Gfx::new().unwrap();
        let fill = |s: &Surface, a: f32| unsafe {
            s.rt.BeginDraw();
            s.rt.Clear(Some(&col(0.2, 0.4, 0.6, a)));
            s.rt.EndDraw(None, None).unwrap();
        };
        let dock = Surface::new(&g, 40, 20).unwrap();
        fill(&dock, 0.5);
        let mut ghost = Surface::new(&g, 1, 1).unwrap();
        ghost.copy_from(&dock).unwrap();
        let was = dock.pixels();
        assert_eq!((ghost.w, ghost.h), (40, 20));
        assert!(was[0] >> 24 > 100 && ghost.pixels() == was);
        fill(&dock, 0.0);
        assert!(dock.pixels()[0] == 0 && ghost.pixels() == was);
    }

    /// Nothing of it is seen on a display below.
    #[test]
    fn it_ends_at_the_edge_of_its_display() {
        let r = RECT { left: 0, top: 900, right: 500, bottom: 1000 };
        assert_eq!(rows_above(&r, 0, 1000), 100);
        assert_eq!(rows_above(&r, 30, 1000), 70);
        assert_eq!(rows_above(&r, 100, 1000), 0);
        assert_eq!(rows_above(&r, 400, 1000), 0);
        // Shorter than the room below it.
        assert_eq!(rows_above(&RECT { bottom: 950, ..r }, 20, 1000), 50);
    }
}
