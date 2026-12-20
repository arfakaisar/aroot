//! The desktop strip at the top of Mission Control (macOS: the Spaces bar): where its tiles, the
//! close buttons and the + go, what is under the pointer, and what `draw.rs` shows of it. With
//! one desktop it is only its name, and the + while the pointer is up there.

use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;

use super::layout::Rect;
use crate::system::spaces::Snapshot;

// Geometry (DIP, grows with Windows' text size).
/// The strip with one desktop.
const SOLO_H: f32 = 56.0;
const TOP: f32 = 14.0;
const TILE_H: f32 = 80.0;
const TILE_GAP: f32 = 20.0;
/// Between tiles when there are many.
const TILE_GAP_MIN: f32 = 8.0;
/// A tile's name, right under it.
pub(super) const LABEL_H: f32 = 24.0;
const BOTTOM: f32 = 8.0;
/// Room for a message between the strip and the windows.
pub(super) const NOTE_H: f32 = 30.0;
const ADD: f32 = 36.0;
const ADD_MARGIN: f32 = 24.0;
const CLOSE_R: f32 = 9.0;

/// Something to point at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Hit {
    Win(usize),
    Space(usize),
    /// The × of a desktop.
    Close(usize),
    Add,
}

/// Pixels, relative to the overlay.
pub(super) struct Strip {
    pub h: f32,
    /// One per desktop; none when there is only one.
    pub tiles: Vec<Rect>,
    pub add: Rect,
    us: f32,
}

impl Strip {
    /// For `n` desktops on an overlay `w` wide whose display is `aspect` (width / height); `us` =
    /// DPI scale x text size.
    pub fn new(n: usize, w: f32, aspect: f32, us: f32) -> Strip {
        let add_at = |cy: f32| {
            let (r, a) = (w - ADD_MARGIN * us, ADD * us);
            Rect::new((r - a).round(), (cy - a / 2.0).round(), r.round(), (cy + a / 2.0).round())
        };
        if n < 2 {
            return Strip { h: SOLO_H * us, tiles: Vec::new(), add: add_at(SOLO_H * us / 2.0), us };
        }
        // Centred, with the +'s room kept free on both sides; many desktops make smaller tiles.
        let room = (w - 2.0 * (2.0 * ADD_MARGIN + ADD) * us).max(1.0);
        let gaps = (n - 1) as f32;
        let mut tw = TILE_H * us * aspect;
        let mut gap = TILE_GAP * us;
        if n as f32 * tw + gaps * gap > room {
            gap = (TILE_GAP_MIN * us).min(room / (4 * n) as f32);
            tw = tw.min((room - gaps * gap) / n as f32);
        }
        let th = tw / aspect;
        let mut x = (w - n as f32 * tw - gaps * gap) / 2.0;
        // Smaller tiles keep their names on the line of the large ones.
        let b = (TOP + TILE_H) * us;
        let mut tiles = Vec::with_capacity(n);
        for _ in 0..n {
            tiles.push(Rect::new(x.round(), (b - th).round(), (x + tw).round(), b.round()));
            x += tw + gap;
        }
        Strip { h: (TOP + TILE_H + LABEL_H + BOTTOM) * us, tiles, add: add_at((TOP + TILE_H / 2.0) * us), us }
    }

    /// Where the windows may begin.
    pub fn bottom(&self) -> f32 {
        self.h + if self.tiles.is_empty() { 16.0 } else { NOTE_H } * self.us
    }

    /// The × on the top left corner of tile `i`.
    pub fn close(&self, i: usize) -> Rect {
        let t = &self.tiles[i];
        let r = (CLOSE_R * self.us).min(t.w() * 0.16);
        let (cx, cy) = (t.l + r * 0.35, t.t + r * 0.35);
        Rect::new(cx - r, cy - r, cx + r, cy + r)
    }

    /// What is under a point. The × only counts where it already shows (`hover` on its tile).
    pub fn hit(&self, x: f32, y: f32, hover: Option<Hit>) -> Option<Hit> {
        if let Some(Hit::Space(i) | Hit::Close(i)) = hover {
            if i < self.tiles.len() && self.close(i).inflate(3.0 * self.us).contains(x, y) {
                return Some(Hit::Close(i));
            }
        }
        if let Some(i) = self.tiles.iter().position(|t| Rect { b: t.b + LABEL_H * self.us, ..*t }.contains(x, y)) {
            return Some(Hit::Space(i));
        }
        self.add.inflate(6.0 * self.us).contains(x, y).then_some(Hit::Add)
    }

    /// The tile (or the +) nearest to `x`: the way up from the windows.
    pub fn nearest(&self, x: f32) -> Hit {
        let d = |r: &Rect| (r.cx() - x).abs();
        (0..self.tiles.len()).min_by(|&a, &b| d(&self.tiles[a]).total_cmp(&d(&self.tiles[b]))).map_or(Hit::Add, Hit::Space)
    }

    /// The next one to the left (-1) or right (1) of `h`, the + after the last tile.
    pub fn beside(&self, h: Hit, d: isize) -> Hit {
        let n = self.tiles.len();
        let at = match h {
            Hit::Space(i) | Hit::Close(i) => i,
            _ => n,
        };
        match at.saturating_add_signed(d) {
            i if i < n => Hit::Space(i),
            _ => Hit::Add,
        }
    }
}

// ---------------------------------------------------------------- what is shown

pub(super) struct Tile<'a> {
    pub rect: Rect,
    pub label: String,
    pub pic: Option<&'a ID2D1Bitmap>,
    /// Its windows, back to front (on the tile).
    pub wins: Vec<Rect>,
    pub current: bool,
    /// Pointed at, or chosen with the keys.
    pub chosen: bool,
    /// Its ×, and whether the pointer is on it.
    pub close: Option<(Rect, bool)>,
}

pub(super) struct View<'a> {
    pub h: f32,
    pub tiles: Vec<Tile<'a>>,
    /// The only desktop's name.
    pub title: Option<String>,
    pub add: Option<(Rect, bool)>,
    pub note: Option<&'a str>,
}

/// What the strip shows now.
pub(super) struct State<'a> {
    pub strip: &'a Strip,
    pub snap: &'a Snapshot,
    /// Desktops can be switched and added here.
    pub can: bool,
    pub hover: Option<Hit>,
    /// Where Ctrl+← / → will go once Ctrl is let go.
    pub aim: Option<usize>,
    /// The pointer is on the strip.
    pub zone: bool,
    pub note: Option<&'a str>,
}

impl<'a> State<'a> {
    /// `pic` = a desktop's wallpaper at tile size, `wins` = its windows, back to front, as shares
    /// of the display.
    pub fn view(&self, pic: impl Fn(usize) -> Option<&'a ID2D1Bitmap>, wins: impl Fn(usize) -> Vec<Rect>) -> View<'a> {
        let st = self.strip;
        let tiles = st
            .tiles
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let chosen = match self.aim {
                    Some(a) => a == i,
                    None => matches!(self.hover, Some(Hit::Space(k) | Hit::Close(k)) if k == i),
                };
                let on = |r: &Rect| Rect::new(t.l + r.l * t.w(), t.t + r.t * t.h(), t.l + r.r * t.w(), t.t + r.b * t.h());
                Tile {
                    rect: *t,
                    label: self.snap.label(i),
                    pic: pic(i),
                    wins: wins(i).iter().map(on).collect(),
                    current: self.snap.current == Some(i),
                    chosen,
                    close: (chosen && self.aim.is_none()).then(|| (st.close(i), self.hover == Some(Hit::Close(i)))),
                }
            })
            .collect();
        let solo = st.tiles.is_empty();
        let named = self.snap.list.first().is_some_and(|d| !d.name.trim().is_empty());
        let add = self.can && (!solo || self.zone || self.hover == Some(Hit::Add));
        View {
            h: st.h,
            tiles,
            title: solo.then(|| if named { self.snap.label(0) } else { "Desktop".into() }),
            add: add.then_some((st.add, self.hover == Some(Hit::Add))),
            note: self.note,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_desktop_is_only_a_name() {
        let s = Strip::new(1, 2560.0, 1.6, 1.5);
        assert!(s.tiles.is_empty() && s.h == 84.0 && s.bottom() == 108.0);
        assert!(s.add.r < 2560.0 && s.add.t > 0.0 && s.add.b < s.h);
        assert_eq!(s.hit(s.add.cx(), s.add.cy(), None), Some(Hit::Add));
        assert_eq!((s.nearest(0.0), s.beside(Hit::Add, -1), s.beside(Hit::Add, 1)), (Hit::Add, Hit::Add, Hit::Add));
    }

    #[test]
    fn tiles_fit_and_never_touch() {
        for n in 2..=40usize {
            for (w, h, us) in [(2560.0, 1440.0, 1.5), (1920.0, 1080.0, 1.0), (1366.0, 768.0, 2.25), (3440.0, 1440.0, 1.0), (1200.0, 1920.0, 1.25)] {
                let a: f32 = w / h;
                let s = Strip::new(n, w, a, us);
                assert_eq!(s.tiles.len(), n);
                for (i, t) in s.tiles.iter().enumerate() {
                    assert!(t.l > 0.0 && t.r <= s.add.l && t.t > 0.0 && t.b < s.h && t.w() >= 1.0, "{n} on {w}: {t:?}");
                    assert!(i == 0 || s.tiles[i - 1].r < t.l, "{n} on {w}");
                    assert!(t.w() < 20.0 || (t.w() / t.h() / a - 1.0).abs() < 0.12, "{n} on {w}: {t:?}");
                    assert_eq!(s.hit(t.cx(), t.cy(), None), Some(Hit::Space(i)));
                }
                // Centred.
                assert!((s.tiles[0].l + s.tiles[n - 1].r - w).abs() <= 2.0);
            }
        }
    }

    #[test]
    fn the_close_button_counts_once_it_shows() {
        let s = Strip::new(3, 2560.0, 16.0 / 9.0, 1.5);
        let c = s.close(1);
        let (x, y) = (c.cx() + 2.0, c.cy() + 2.0);
        assert_eq!(s.hit(x, y, None), Some(Hit::Space(1)));
        assert_eq!(s.hit(x, y, Some(Hit::Space(1))), Some(Hit::Close(1)));
        assert_eq!(s.hit(x, y, Some(Hit::Space(0))), Some(Hit::Space(1)));
        // Its part outside the tile.
        assert_eq!(s.hit(c.l, c.t, Some(Hit::Close(1))), Some(Hit::Close(1)));
        assert_eq!(s.hit(c.l, c.t, None), None);
    }

    #[test]
    fn keys_walk_along_it() {
        let s = Strip::new(3, 2560.0, 1.6, 1.5);
        assert_eq!(s.nearest(0.0), Hit::Space(0));
        assert_eq!(s.nearest(2500.0), Hit::Space(2));
        assert_eq!(s.beside(Hit::Space(0), -1), Hit::Space(0));
        assert_eq!(s.beside(Hit::Space(1), 1), Hit::Space(2));
        assert_eq!(s.beside(Hit::Space(2), 1), Hit::Add);
        assert_eq!(s.beside(Hit::Add, -1), Hit::Space(2));
    }
}
