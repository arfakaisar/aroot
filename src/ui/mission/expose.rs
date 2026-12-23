//! App Exposé: every window of one app, side by side, with its minimized windows in a row of
//! their own below a hairline. The same overlay, thumbnails and animation as Mission Control; here
//! is what differs: where the windows go, and the app's icon and name at the top in place of the
//! desktop strip.

use std::sync::Mutex;

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

use super::*;
use crate::ui::{apptile, icons};

/// The app's icon at the top is ready.
pub(super) const WM_ICON: u32 = WM_APP + 560;

/// The room at the top for the app's icon and name (DIP), and its icon.
pub(super) const HEAD_H: f32 = 76.0;
pub(super) const ICON: f32 = 34.0;
/// The minimized windows: how high (DIP), at most this share of the room.
const MINI_H: f32 = 150.0;
const MINI_SHARE: f32 = 0.24;
const MINI_GAP: f32 = 28.0;
/// From the hairline to the minimized windows, and from the windows above (their titles) to it.
const LINE_BELOW: f32 = 22.0;
const LINE_ABOVE: f32 = 46.0;

/// The app whose windows are shown.
pub struct AppSet {
    pub name: String,
    /// What its icon is loaded from (the Dock item's).
    pub icon: String,
}

/// Where everything goes.
pub(super) struct Plan {
    pub wins: Vec<Rect>,
    pub minis: Vec<Rect>,
    /// The hairline between the two (left, right, y).
    pub line: Option<(f32, f32, f32)>,
}

/// The slots of an app's windows (`real`, screen frames) and of its minimized ones (`minis`, sizes)
/// in `area`; `s` = DPI scale x text size, `gaps` as in Mission Control.
pub(super) fn plan(real: &[Rect], minis: &[(f32, f32)], p: layout::Params, s: f32) -> Plan {
    let none = Plan { wins: layout::layout(real, &p), minis: Vec::new(), line: None };
    if minis.is_empty() {
        return none;
    }
    let a = p.area;
    if real.is_empty() {
        // Nothing else to show: they get the whole room.
        let as_wins: Vec<Rect> = minis.iter().map(|&(w, h)| Rect::new(0.0, 0.0, w, h)).collect();
        return Plan { minis: layout::layout(&as_wins, &p), ..none };
    }
    let h = (MINI_H * s).min(a.h() * MINI_SHARE).max(1.0);
    let strip = Rect::new(a.l, a.b - h, a.r, a.b);
    let y = (strip.t - LINE_BELOW * s).round();
    let up = layout::Params { area: Rect::new(a.l, a.t, a.r, (y - LINE_ABOVE * s).max(a.t + 1.0)), ..p };
    Plan { wins: layout::layout(real, &up), minis: layout::row(minis, &strip, MINI_GAP * s), line: Some((a.l, a.r, y)) }
}

/// The app's icon on one display's render target.
pub(super) struct Icon {
    pub bmp: ID2D1Bitmap,
    /// The part of it to draw (None = a baked tile with its shadow, for a cell of `cell` px).
    pub src: Option<D2D_RECT_F>,
    pub cell: f32,
}

/// (source, pixels) from the worker, for the app shown now.
static LOADED: Mutex<Option<(String, icons::Pixels)>> = Mutex::new(None);

impl Icon {
    pub fn new(g: &Gfx, rt: &ID2D1RenderTarget, pal: &Palette, source: &str, px: &icons::Pixels, cell: f32) -> Option<Icon> {
        if apptile::uniform() && apptile::is_app(source) {
            if let Some(bmp) = apptile::bake(g, rt, &apptile::Look::new(pal), px, cell) {
                return Some(Icon { bmp, src: None, cell });
            }
        }
        let (l, t, r, b) = px.bbox;
        Some(Icon { bmp: icons::to_bitmap(rt, px)?, src: Some(rf(l as f32, t as f32, r as f32, b as f32)), cell })
    }
}

impl Mission {
    /// Have the app's icon loaded for the display that needs it largest (off this thread).
    pub(super) fn ask_icon(&self) {
        let Some(src) = self.app.as_ref().map(|a| a.icon.clone()).filter(|s| !s.is_empty()) else { return };
        let size = self.screens.iter().map(|k| ICON * k.s * k.z).fold(1.0, f32::max).ceil() as i32;
        let to = self.keys_to().0 as isize;
        let started = crate::system::spawn_com("aroot-expose", false, move || {
            let Some(px) = icons::load(&src, size) else { return };
            if let Ok(mut l) = LOADED.lock() {
                *l = Some((src, px));
            }
            unsafe {
                let _ = PostMessageW(Some(HWND(to as *mut _)), WM_ICON, WPARAM(0), LPARAM(0));
            }
        });
        if let Err(e) = started {
            log(&format!("app exposé: no thread for the icon ({e})"));
        }
    }

    pub(super) fn take_icon(&mut self) {
        let Some((src, px)) = LOADED.lock().ok().and_then(|mut l| l.take()) else { return };
        if self.phase == Phase::Idle || self.app.as_ref().is_none_or(|a| a.icon != src) {
            return;
        }
        for k in &mut self.screens {
            k.icon = Icon::new(&self.gfx, &k.surf.rt, &self.pal, &src, &px, (ICON * k.s * k.z).round());
        }
        if self.open {
            for k in 0..self.screens.len() {
                let head = self.screens[k].head();
                self.render(k, Some(head));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> layout::Params {
        layout::Params { area: Rect::new(132.0, 114.0, 2428.0, 1260.0), gap_x: 72.0, gap_y: 90.0 }
    }

    #[test]
    fn minimized_windows_get_their_own_row() {
        let real = [Rect::new(0.0, 0.0, 2560.0, 1392.0), Rect::new(200.0, 100.0, 1400.0, 900.0), Rect::new(900.0, 300.0, 2300.0, 1200.0)];
        let minis = [(1600.0, 900.0), (900.0, 1200.0)];
        let p = params();
        let out = plan(&real, &minis, p, 1.5);
        assert_eq!((out.wins.len(), out.minis.len()), (3, 2));
        let (l, r, y) = out.line.expect("a hairline between them");
        assert!(l == p.area.l && r == p.area.r);
        for w in &out.wins {
            assert!(w.t >= p.area.t - 1.0 && w.b < y, "{w:?}");
        }
        for m in &out.minis {
            assert!(m.t > y && m.b <= p.area.b + 1.0, "{m:?}");
            assert!(m.h() < out.wins.iter().map(|w| w.h()).fold(0.0, f32::max), "smaller than the windows above");
        }
    }

    #[test]
    fn one_kind_only_takes_all_the_room() {
        let p = params();
        let real = [Rect::new(0.0, 0.0, 1600.0, 900.0)];
        let out = plan(&real, &[], p, 1.5);
        assert!(out.minis.is_empty() && out.line.is_none());
        assert!((out.wins[0].cy() - p.area.cy()).abs() <= 1.0);
        let out = plan(&[], &[(1600.0, 900.0)], p, 1.5);
        assert!(out.wins.is_empty() && out.line.is_none());
        assert!((out.minis[0].cy() - p.area.cy()).abs() <= 1.0 && out.minis[0].w() > 800.0);
        let out = plan(&[], &[], p, 1.5);
        assert!(out.wins.is_empty() && out.minis.is_empty());
    }

    #[test]
    fn a_small_display_still_shows_both() {
        // 1366 x 768 at 100 % with 225 % text: little room, nothing overlaps.
        let p = layout::Params { area: Rect::new(88.0, 170.0, 1278.0, 640.0), gap_x: 48.0, gap_y: 60.0 };
        let real: Vec<Rect> = (0..6).map(|_| Rect::new(0.0, 0.0, 1366.0, 728.0)).collect();
        let minis = vec![(1366.0, 728.0); 9];
        let out = plan(&real, &minis, p, 2.25);
        let y = out.line.expect("line").2;
        assert!(out.wins.iter().all(|w| w.b <= y && w.w() >= 1.0));
        assert!(out.minis.iter().all(|m| m.t >= y && m.w() >= 1.0));
    }
}
