//! Settings > Widgets: the widget gallery (macOS "Edit Widgets…"). A card per widget with a live
//! preview of each size it comes in; a click puts one more on the desktop in that size, the − takes
//! the last one of that size off. The pictures come
//! from the widgets' own drawing code (`ui::desk::Preview`), kept as bitmaps until what they show
//! changes.

use super::*;
use crate::ui::desk::{kind_index, Preview};

/// A preview's size against the real widget: small, medium and large fit side by side in a card
/// (an extra large one goes under them).
const K_SIZE: f32 = 0.5;
const PAD: f32 = 12.0;
/// Between two previews (a − and the next one's + stay apart).
const GAP: f32 = 22.0;
/// The size's name under a preview.
const LABEL_H: f32 = 22.0;
const BADGE: f32 = 18.0;

/// A preview's bitmap and what it shows: widget, size, its data and style, the palette, pixels.
type Key = (DeskKind, DeskSize, u64, u64, u32, u32);
pub(super) type Cache = std::cell::RefCell<Vec<(Key, ID2D1Bitmap)>>;

/// What a search finds a widget's card by.
pub(super) fn haystack(kind: DeskKind, note: &str) -> String {
    format!("{} {note} widget add remove size", kind.title()).to_lowercase()
}

/// The picture inside a preview's rect (which takes in the name under it).
pub(super) fn picture(r: &D2D_RECT_F, s: f32) -> D2D_RECT_F {
    rf(r.left, r.top, r.right, r.bottom - LABEL_H * s)
}

pub(super) fn radius(s: f32) -> f32 {
    Preview::RADIUS * K_SIZE * s
}

impl Settings {
    /// One widget's card: its name, what it shows, the previews.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn lay_widget(&mut self, g: &Gfx, left: f32, right: f32, y: f32, kind: DeskKind, note: &str, on: &[DeskSize], q: &str) -> f32 {
        let s = self.s;
        let pad = PAD * s;
        let k = kind_index(kind) as u8;
        self.texts.push((rf(left + pad, y + 10.0 * s, right - pad, y + 29.0 * s), kind.title().into(), Ts::Body));
        let note = fit_text(g, &self.f.fmt_note, note, right - left - 2.0 * pad);
        self.texts.push((rf(left + pad, y + 28.0 * s, right - pad, y + 44.0 * s), note, Ts::Note));
        let mut top = (y + 56.0 * s).round();
        let mut x = left + pad;
        let mut bottom = top;
        for (i, &size) in kind.sizes().iter().enumerate() {
            let (w, h) = Preview::extent(size);
            if i > 0 && x + w * K_SIZE * s > right - pad {
                (x, top) = (left + pad, (bottom + 12.0 * s).round());
            }
            let r = rf(x.round(), top, (x + w * K_SIZE * s).round(), (top + (h * K_SIZE + LABEL_H) * s).round());
            let here = on.iter().filter(|z| **z == size).count();
            self.widgets.push(Widget { r, k: K::Widget(kind, size, here), act: Act::WidgetAdd(k, size as u8) });
            if here > 0 {
                // After the picture: drawn over its corner (`hit` looks for it first).
                self.widgets.push(Widget { r: badge(&r, s, true), k: K::Minus, act: Act::WidgetRemove(k, size as u8) });
            }
            // Names for the press check and a search (the size tells two previews apart).
            self.wtitle.resize(self.widgets.len(), format!("{} {i}", kind.title()));
            x = r.right + GAP * s;
            bottom = bottom.max(r.bottom);
        }
        bottom += 6.0 * s;
        let card = rf(left, y, right, bottom);
        self.cards.push(card);
        if !q.is_empty() && model::matches(&haystack(kind, ""), q) {
            self.marks.push(card);
        }
        bottom + GROUP_GAP * s
    }

    /// A preview with its + (the − is a control of its own) and its size under it, with how many
    /// there are.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn draw_widget(&self, g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, r: &D2D_RECT_F, kind: DeskKind, size: DeskSize, count: usize, hot: bool, down: bool) {
        let (s, on) = (self.s, count > 0);
        let p = picture(r, s);
        let rad = radius(s);
        let (w, h) = (p.right - p.left, p.bottom - p.top);
        if !pal.hc {
            glass_shadow(rt, brush, p, rad, if pal.dark { 0.35 } else { 0.14 }, 4.0 * s, 2.0 * s, 10.0 * s);
        }
        let key: Key = (kind, size, self.live.desk.key(kind), pal.look_key(), w as u32, h as u32);
        let mut cache = self.widget_bmps.borrow_mut();
        if !cache.iter().any(|(k, _)| *k == key) {
            // Its older picture goes.
            cache.retain(|(k, _)| (k.0, k.1) != (kind, size));
            if let Some(b) = self.live.desk.bitmap(g, rt, pal, kind, size, s, w, h) {
                cache.push((key, b));
            }
        }
        if let Some((_, b)) = cache.iter().find(|(k, _)| *k == key) {
            rt.DrawBitmap(b, Some(&p), if down { 0.8 } else { 1.0 }, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
        }
        if let Some(shape) = g.glass_shape(p, rad) {
            // A hairline, as a plate in the card's own colour would have no edge; in the accent
            // colour for the size that is on the desktop.
            brush.SetColor(&if on { pal.accent } else { with_a(pal.text, if hot { 0.30 } else { 0.12 }) });
            rt.DrawGeometry(&shape, brush, if on { 2.0 * s } else { 1.0 }, None);
        }
        self.draw_badge(rt, brush, pal, &badge(r, s, false), true, hot, down, g);
        let lr = rf(p.left - 10.0 * s, p.bottom + 3.0 * s, p.right + 10.0 * s, p.bottom + LABEL_H * s);
        let (f, c) = if on { (&self.f.fmt_center_sel, pal.text) } else { (&self.f.fmt_center, pal.text2) };
        let name = if count > 1 { format!("{} ({count})", size.title()) } else { size.title().to_string() };
        self.text(rt, brush, &lr, &name, f, c);
    }

    /// The round + (green) or − (grey) at a preview's corner.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn draw_badge(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, r: &D2D_RECT_F, add: bool, hot: bool, down: bool, g: &Gfx) {
        let s = self.s;
        let (cx, cy, rad) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0, (r.right - r.left) / 2.0);
        let disc = |rad: f32| D2D1_ELLIPSE { point: pt(cx, cy), radiusX: rad, radiusY: rad };
        let (fill, sign) = if pal.hc {
            (pal.text, pal.opaque.unwrap_or(pal.on_accent))
        } else if add {
            (pal.green, col(1.0, 1.0, 1.0, 1.0))
        } else if pal.dark {
            (col(0.40, 0.40, 0.42, 1.0), col(1.0, 1.0, 1.0, 1.0))
        } else {
            (col(0.93, 0.93, 0.94, 1.0), col(0.20, 0.20, 0.22, 1.0))
        };
        brush.SetColor(&col(0.0, 0.0, 0.0, if pal.dark { 0.35 } else { 0.18 }));
        rt.FillEllipse(&disc(rad + 0.75 * s), brush);
        brush.SetColor(&fill);
        rt.FillEllipse(&disc(rad), brush);
        if hot || down {
            brush.SetColor(&col(0.0, 0.0, 0.0, if down { 0.20 } else { 0.08 }));
            rt.FillEllipse(&disc(rad), brush);
        }
        brush.SetColor(&sign);
        let k = 4.0 * s;
        rt.DrawLine(pt(cx - k, cy), pt(cx + k, cy), brush, 1.8 * s, &g.round);
        if add {
            rt.DrawLine(pt(cx, cy - k), pt(cx, cy + k), brush, 1.8 * s, &g.round);
        }
    }
}

/// The badge's rect: on the picture's top left (+) or top right (−) corner, a little outside it.
fn badge(r: &D2D_RECT_F, s: f32, minus: bool) -> D2D_RECT_F {
    let d = BADGE * s;
    let x = if minus { r.right + 8.0 * s - d } else { r.left - 8.0 * s };
    let y = r.top - 8.0 * s;
    rf(x, y, x + d, y + d)
}
