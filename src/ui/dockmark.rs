//! Badge and progress bar on a Dock icon (`dock_badges`, ADR-027), as macOS draws them: a red
//! count on the icon's top right corner, a capsule bar across its lower part.

use std::sync::Arc;

use windows::core::Interface;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;

use crate::ui::gfx::*;
use crate::ui::icons::Pixels;

#[derive(Clone)]
pub enum Badge {
    /// Unread items ("3", "99+").
    Count(String),
    /// The app's own status picture: not a count, so never on a red badge (HIG).
    Image(Arc<Pixels>),
}

impl PartialEq for Badge {
    fn eq(&self, o: &Badge) -> bool {
        match (self, o) {
            (Badge::Count(a), Badge::Count(b)) => a == b,
            (Badge::Image(a), Badge::Image(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Normal,
    /// Working, no amount known.
    Busy,
    Paused,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub part: f32,
    pub state: State,
}

/// What an icon carries.
#[derive(Clone, Default, PartialEq)]
pub struct Mark {
    pub badge: Option<Badge>,
    pub progress: Option<Progress>,
}

fn badge_height(size: f32) -> f32 {
    (size * 0.34).max(13.0)
}

/// Where the badge goes on the icon cell `cell` (`inset` = its free edge), its text `tw` wide:
/// on the tile's corner, a little outside it, growing to the left.
fn badge_rect(cell: &D2D_RECT_F, inset: f32, tw: f32) -> D2D_RECT_F {
    let size = cell.right - cell.left;
    let h = badge_height(size);
    let w = (tw + h * 0.58).max(h);
    let (right, top) = (cell.right - size * inset + h * 0.28, cell.top + size * inset - h * 0.28);
    rf(right - w, top, right, top + h)
}

/// The bar's track, across the lower part of the tile.
fn bar_rect(cell: &D2D_RECT_F, inset: f32) -> D2D_RECT_F {
    let size = cell.right - cell.left;
    let (h, side) = ((size * 0.11).max(5.0), size * (inset + 0.08));
    let bottom = cell.bottom - size * (inset + 0.09);
    rf(cell.left + side, bottom - h, cell.right - side, bottom)
}

/// The filled part of the track `r`: never shorter than round, 0 = nothing.
fn filled(r: &D2D_RECT_F, part: f32) -> Option<D2D_RECT_F> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    (part > 0.0).then(|| rf(r.left, r.top, r.left + (w * part.min(1.0)).max(h), r.bottom))
}

fn grow(r: &D2D_RECT_F, d: f32) -> D2D_RECT_F {
    rf(r.left - d, r.top - d, r.right + d, r.bottom + d)
}

/// Everything `draw` touches (None: nothing), for the Dock's damage list.
pub fn bounds(cell: &D2D_RECT_F, inset: f32, m: &Mark) -> Option<D2D_RECT_F> {
    let size = cell.right - cell.left;
    let edge = (size / 56.0).max(1.0) + 1.0;
    // (A count is at most four characters: less than two and a half times the badge's height.)
    let badge = m.badge.as_ref().map(|_| grow(&badge_rect(cell, inset, badge_height(size) * 2.5), edge));
    let bar = m.progress.map(|_| grow(&bar_rect(cell, inset), edge));
    match (badge, bar) {
        (Some(a), Some(b)) => Some(rf(a.left.min(b.left), a.top.min(b.top), a.right.max(b.right), a.bottom.max(b.bottom))),
        (a, b) => a.or(b),
    }
}

/// A mark baked for icon cells of `size` px. Text layout, picture upload and capsules are paid
/// once per mark, not on every frame of a bouncing or magnifying icon.
struct Baked {
    mark: Mark,
    size: u32,
    look: u64,
    bmp: ID2D1Bitmap,
    /// Where the bitmap goes, from the cell's top left corner.
    at: D2D_RECT_F,
}

/// The marks on the Dock's icons, baked: the last used first.
#[derive(Default)]
pub struct Cache(Vec<Baked>);

/// More than the marks of a full Dock at both of its sizes.
const CACHE_MAX: usize = 32;

impl Cache {
    /// Draw `m` on the icon at `cell`: from the bitmap for the resting icon size (as it is), or
    /// the one for the magnified size (`rest`, `big`), scaled with the icon.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn draw(&mut self, g: &Gfx, pal: &Palette, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, cell: &D2D_RECT_F, (rest, big): (f32, f32), inset: f32, m: &Mark, opacity: f32) {
        let w = cell.right - cell.left;
        let size = if w <= rest + 0.5 { rest } else { big.max(rest) };
        let Some((b, at)) = self.piece(g, pal, rt, size, inset, m) else { return draw(g, pal, rt, brush, cell, inset, m, opacity) };
        let k = w / size;
        let d = rf(cell.left + at.left * k, cell.top + at.top * k, cell.left + at.right * k, cell.top + at.bottom * k);
        rt.DrawBitmap(&b, Some(&d), opacity, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
    }

    /// `m` baked for an icon cell of `size` px, and where the bitmap goes from the cell's corner.
    pub unsafe fn piece(&mut self, g: &Gfx, pal: &Palette, rt: &ID2D1RenderTarget, size: f32, inset: f32, m: &Mark) -> Option<(ID2D1Bitmap, D2D_RECT_F)> {
        let look = pal.look_key();
        let i = match self.0.iter().position(|b| b.size == size.to_bits() && b.look == look && b.mark == *m) {
            Some(i) => i,
            None => match bake(g, pal, rt, size, inset, m) {
                Some((bmp, at)) => {
                    self.0.truncate(CACHE_MAX - 1);
                    self.0.push(Baked { mark: m.clone(), size: size.to_bits(), look, bmp, at });
                    self.0.len() - 1
                }
                None => return None,
            },
        };
        self.0[..=i].rotate_right(1);
        let b = &self.0[0];
        Some((b.bmp.clone(), b.at))
    }

    #[cfg(all(test, aroot_dev))]
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

/// `m` on a cell of `size` px as a bitmap (whole pixels from the cell's corner), and its place.
unsafe fn bake(g: &Gfx, pal: &Palette, rt: &ID2D1RenderTarget, size: f32, inset: f32, m: &Mark) -> Option<(ID2D1Bitmap, D2D_RECT_F)> {
    let b = bounds(&rf(0.0, 0.0, size, size), inset, m)?;
    let at = rf(b.left.floor(), b.top.floor(), b.right.ceil(), b.bottom.ceil());
    let (w, h) = (at.right - at.left, at.bottom - at.top);
    let brt = rt.CreateCompatibleRenderTarget(Some(&D2D_SIZE_F { width: w, height: h }), None, None, D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE).ok()?;
    brt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
    let brush = brt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, 0.0), None).ok()?;
    brt.BeginDraw();
    brt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
    draw(g, pal, &brt, &brush, &rf(-at.left, -at.top, size - at.left, size - at.top), inset, m, 1.0);
    brt.EndDraw(None, None).ok()?;
    Some((brt.GetBitmap().ok()?, at))
}

/// Draw `m` on the icon at `cell`.
#[allow(clippy::too_many_arguments)]
unsafe fn draw(g: &Gfx, pal: &Palette, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, cell: &D2D_RECT_F, inset: f32, m: &Mark, opacity: f32) {
    let px = ((cell.right - cell.left) / 56.0).max(1.0);
    let fill = |r: &D2D_RECT_F, c: D2D1_COLOR_F| {
        brush.SetColor(&with_a(c, c.a * opacity));
        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, (r.bottom - r.top) / 2.0), brush);
    };
    if let Some(p) = m.progress {
        let r = bar_rect(cell, inset);
        // A dark track in a light edge reads on any icon.
        fill(&grow(&r, px), if pal.hc { pal.text } else { col(1.0, 1.0, 1.0, 0.85) });
        fill(&r, if pal.hc { pal.opaque.unwrap_or(col(0.0, 0.0, 0.0, 1.0)) } else { col(0.16, 0.16, 0.18, 1.0) });
        let ink = match p.state {
            // (A white fill would vanish on a white icon.)
            State::Normal => pal.accent,
            _ if pal.hc => pal.accent,
            State::Paused => pal.orange,
            State::Error => pal.red,
            State::Busy => col(1.0, 1.0, 1.0, 0.96),
        };
        match p.state {
            // No amount known: dashes that stand still (an endless animation would keep the
            // Dock drawing).
            State::Busy => {
                let h = r.bottom - r.top;
                let d = (r.right - r.left - h) / 7.0;
                for i in 0..4 {
                    let x = r.left + h / 2.0 + d * 2.0 * i as f32;
                    fill(&rf(x, r.top + h * 0.25, x + d, r.bottom - h * 0.25), ink);
                }
            }
            // A failed bar is full, a paused one stops where it is (never colour alone).
            State::Error => fill(&r, ink),
            _ => {
                if let Some(f) = filled(&r, p.part) {
                    fill(&f, ink);
                }
            }
        }
    }
    match &m.badge {
        Some(Badge::Count(t)) => {
            let h = badge_height(cell.right - cell.left);
            let Ok(fmt) = g.text_format(h * 0.64, DWRITE_FONT_WEIGHT_MEDIUM) else { return };
            let r = badge_rect(cell, inset, g.measure(&fmt, t));
            // A soft edge lifts it off a red icon.
            fill(&grow(&r, px * 0.75), col(0.0, 0.0, 0.0, 0.18));
            fill(&r, if pal.hc { pal.accent } else { pal.red });
            let ink = if pal.hc { pal.on_accent } else { col(1.0, 1.0, 1.0, 1.0) };
            brush.SetColor(&with_a(ink, ink.a * opacity));
            let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let v: Vec<u16> = t.encode_utf16().collect();
            rt.DrawText(&v, &fmt, &grow(&r, h * 0.1), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
        Some(Badge::Image(p)) => {
            let Some(b) = crate::ui::icons::to_bitmap(rt, p) else { return };
            let d = badge_rect(cell, inset, 0.0);
            match rt.cast::<ID2D1DeviceContext>() {
                Ok(dc) => dc.DrawBitmap(&b, Some(&d), opacity, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None),
                Err(_) => rt.DrawBitmap(&b, Some(&d), opacity, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None),
            }
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSET: f32 = 0.075;

    #[test]
    fn badge_hugs_the_corner_and_grows_to_the_left() {
        let cell = rf(100.0, 100.0, 164.0, 164.0);
        let one = badge_rect(&cell, INSET, 6.0);
        assert!((one.right - one.left - (one.bottom - one.top)).abs() < 0.01, "a single digit is round");
        let many = badge_rect(&cell, INSET, 30.0);
        assert_eq!((many.right, many.top), (one.right, one.top));
        assert!(many.left < one.left && many.left > cell.left);
    }

    #[test]
    fn bar_fills_from_a_round_end_to_the_whole_track() {
        let r = bar_rect(&rf(0.0, 0.0, 64.0, 64.0), INSET);
        assert!(filled(&r, 0.0).is_none());
        let right = |part| filled(&r, part).unwrap().right;
        assert!((right(0.01) - r.left - (r.bottom - r.top)).abs() < 0.01);
        assert!((right(1.0) - r.right).abs() < 0.01 && (right(7.0) - r.right).abs() < 0.01);
    }

    #[test]
    fn bounds_hold_everything_drawn() {
        let cell = rf(0.0, 0.0, 48.0, 48.0);
        let progress = Some(Progress { part: 0.5, state: State::Normal });
        assert!(bounds(&cell, INSET, &Mark::default()).is_none());
        let both = bounds(&cell, INSET, &Mark { badge: Some(Badge::Count("999+".into())), progress }).unwrap();
        let bar = bar_rect(&cell, INSET);
        assert!(both.left < bar.left && both.right > bar.right && both.bottom > bar.bottom);
        assert!(both.top < badge_rect(&cell, INSET, 0.0).top);
    }
}
