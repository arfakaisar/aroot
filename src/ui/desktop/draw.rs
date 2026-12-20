//! Drawing one monitor of the desktop: the wallpaper, and on the primary the icons in their
//! cells with their labels (white, a soft shadow, two lines at most), the selection (a dark
//! rounded backdrop behind the icon, the label on an accent-coloured rounded plate, grey while
//! the desktop is not in front, as in the Finder), the rubber band and the dragged icons.

use std::collections::HashMap;

use windows::core::*;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;

use super::grid::{self, Cell, Grid};
use super::items::Item;
use crate::ui::gfx::*;

/// The label's text size and its two lines (DIP).
const LABEL_PT: f32 = 12.0;
const LINE_H: f32 = 15.0;
/// The label's room: the cell minus a little on each side.
const LABEL_W: f32 = grid::CELL_W - 8.0;
/// The selection's backdrop around the icon and the label's plate (DIP).
const ICON_PAD: f32 = 4.0;
const ICON_RADIUS: f32 = crate::ui::radii::SELECTION_ICON;
const PLATE_PAD_X: f32 = 4.0;
const PLATE_RADIUS: f32 = crate::ui::radii::SELECTION_LABEL;
/// The white label's soft shadow: (dx, dy, alpha) of each pass, DIP (as the widgets' content).
const SHADOW: [(f32, f32, f32); 5] = [(0.0, 1.0, 0.30), (0.0, 1.6, 0.16), (0.7, 1.0, 0.12), (-0.7, 1.0, 0.12), (0.0, 0.0, 0.18)];
/// Dragged icons are drawn see-through at the pointer.
const DRAG_ALPHA: f32 = 0.6;

/// The label's text format at scale `s`: centred, wrapping (long words too), trimmed with an
/// ellipsis after two lines.
pub(super) fn label_format(g: &Gfx, s: f32) -> Result<(IDWriteTextFormat, IDWriteInlineObject)> {
    unsafe {
        let f = g.text_format_scaled(LABEL_PT * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
        f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK)?;
        f.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, LINE_H * s, LABEL_PT * s * 0.8)?;
        let sign = g.dw.CreateEllipsisTrimmingSign(&f)?;
        let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
        f.SetTrimming(&trim, &sign)?;
        Ok((f, sign))
    }
}

/// A laid-out label: the layout and the box its lines take (relative to the label's origin).
pub(super) struct Label {
    pub layout: IDWriteTextLayout,
    pub ink: D2D_RECT_F,
}

pub(super) fn label(g: &Gfx, fmt: &IDWriteTextFormat, text: &str, s: f32) -> Option<Label> {
    unsafe {
        let t: Vec<u16> = text.encode_utf16().collect();
        let w = LABEL_W * s;
        let layout = g.dw.CreateTextLayout(&t, fmt, w, LINE_H * s * 2.0 + 1.0).ok()?;
        let mut m = DWRITE_TEXT_METRICS::default();
        layout.GetMetrics(&mut m).ok()?;
        let lines = m.lineCount.clamp(1, 2) as f32;
        let ink = rf(m.left, 0.0, m.left + m.widthIncludingTrailingWhitespace.min(w), lines * LINE_H * s);
        Some(Label { layout, ink })
    }
}

/// Where an item's parts are in a cell (pixels): the icon box and the label's origin.
pub(super) fn parts(cell: RECT, s: f32) -> (D2D_RECT_F, (f32, f32)) {
    let cx = (cell.left + cell.right) as f32 / 2.0;
    let size = (grid::ICON * s).round();
    let top = cell.top as f32 + (grid::ICON_TOP * s).round();
    let icon = rf((cx - size / 2.0).round(), top, (cx - size / 2.0).round() + size, top + size);
    (icon, (cx - LABEL_W * s / 2.0, icon.bottom + grid::LABEL_GAP * s))
}

/// The label's plate (the selection) and its hit area, pixels.
pub(super) fn plate(l: &Label, origin: (f32, f32), s: f32) -> D2D_RECT_F {
    rf(origin.0 + l.ink.left - PLATE_PAD_X * s, origin.1 + l.ink.top, origin.0 + l.ink.right + PLATE_PAD_X * s, origin.1 + l.ink.bottom + 1.0 * s)
}

/// The icon's selection backdrop (and its hit area), pixels.
pub(super) fn icon_box(icon: D2D_RECT_F, s: f32) -> D2D_RECT_F {
    let p = ICON_PAD * s;
    rf(icon.left - p, icon.top - p, icon.right + p, icon.bottom + p)
}

/// Everything on one monitor's surface.
pub(super) struct Scene<'a> {
    /// The surface's top-left corner on the screen (pixels).
    pub origin: (i32, i32),
    pub wall: Option<&'a ID2D1Bitmap>,
    /// No wallpaper yet: this colour.
    pub bg: D2D1_COLOR_F,
    pub icons: Option<Icons<'a>>,
    /// Only this part is drawn (surface pixels; the caller has set it as the clip): items
    /// outside it are skipped.
    pub clip: Option<RECT>,
}

/// The primary monitor's icons.
pub(super) struct Icons<'a> {
    pub grid: Grid,
    pub items: &'a [Item],
    pub cells: &'a [Cell],
    pub sel: &'a [bool],
    pub labels: &'a [Option<Label>],
    pub bitmaps: &'a HashMap<String, ID2D1Bitmap>,
    /// The rubber band (screen pixels).
    pub band: Option<RECT>,
    /// The selection being dragged, moved by (dx, dy) pixels.
    pub drag: Option<(i32, i32)>,
    /// The desktop is in front: the selection in the accent colour (else grey).
    pub front: bool,
    /// An item being renamed (its label is the edit field).
    pub editing: Option<usize>,
    pub pal: &'a Palette,
}

/// Draw the scene (the caller has begun the draw and set any clip).
pub(super) unsafe fn scene(rt: &ID2D1RenderTarget, sc: &Scene) {
    rt.SetTransform(&windows_numerics::Matrix3x2::identity());
    rt.Clear(Some(&sc.bg));
    if let Some(b) = sc.wall {
        let sz = b.GetSize();
        rt.DrawBitmap(b, Some(&rf(0.0, 0.0, sz.width, sz.height)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
    }
    let Some(ic) = &sc.icons else { return };
    let Ok(brush) = rt.CreateSolidColorBrush(&col(1.0, 1.0, 1.0, 1.0), None) else { return };
    let (ox, oy) = sc.origin;
    let s = ic.grid.s;
    let at = |i: usize, dx: i32, dy: i32| {
        let mut r = ic.grid.rect(ic.cells[i]);
        r.left += dx - ox;
        r.right += dx - ox;
        r.top += dy - oy;
        r.bottom += dy - oy;
        r
    };
    // An item meets the clip (its icon, label and shadow, moved by dx, dy).
    let shown = |i: usize, dx: i32, dy: i32| {
        sc.clip.is_none_or(|c| {
            let b = bounds(&ic.grid, ic.cells[i], ic.labels.get(i).and_then(|l| l.as_ref()));
            let (l, t, r, bt) = (b.left + dx - ox, b.top + dy - oy, b.right + dx - ox, b.bottom + dy - oy);
            l < c.right && c.left < r && t < c.bottom && c.top < bt
        })
    };
    for i in (0..ic.items.len().min(ic.cells.len())).filter(|&i| shown(i, 0, 0)) {
        item(rt, &brush, ic, i, at(i, 0, 0), 1.0, s);
    }
    if let Some((dx, dy)) = ic.drag {
        for i in (0..ic.items.len().min(ic.cells.len())).filter(|&i| ic.sel.get(i) == Some(&true) && shown(i, dx, dy)) {
            item(rt, &brush, ic, i, at(i, dx, dy), DRAG_ALPHA, s);
        }
    }
    if let Some(b) = ic.band {
        let r = rf((b.left - ox) as f32, (b.top - oy) as f32, (b.right - ox) as f32, (b.bottom - oy) as f32);
        // The Finder's band: a light grey veil with a light edge, and a faint dark one outside
        // it so it shows on light wallpapers too.
        brush.SetColor(&col(0.82, 0.82, 0.84, 0.22));
        rt.FillRectangle(&r, &brush);
        brush.SetColor(&col(0.0, 0.0, 0.0, 0.16));
        rt.DrawRectangle(&rf(r.left - 1.0, r.top - 1.0, r.right + 1.0, r.bottom + 1.0), &brush, 1.0, None);
        brush.SetColor(&col(1.0, 1.0, 1.0, 0.70));
        rt.DrawRectangle(&rf(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5), &brush, 1.0, None);
    }
}

/// One item in the cell `cell` (surface pixels) at opacity `a`.
#[allow(clippy::too_many_arguments)]
unsafe fn item(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, ic: &Icons, i: usize, cell: RECT, a: f32, s: f32) {
    let it = &ic.items[i];
    let selected = ic.sel.get(i) == Some(&true);
    let (icon, origin) = parts(cell, s);
    if selected && a >= 1.0 {
        let b = icon_box(icon, s);
        let r = ICON_RADIUS * s;
        brush.SetColor(&col(0.0, 0.0, 0.0, 0.32));
        rt.FillRoundedRectangle(&rr(b.left, b.top, b.right, b.bottom, r), brush);
        brush.SetColor(&col(1.0, 1.0, 1.0, 0.22));
        rt.DrawRoundedRectangle(&rr(b.left + 0.5, b.top + 0.5, b.right - 0.5, b.bottom - 0.5, r), brush, 1.0, None);
    }
    match ic.bitmaps.get(&it.key) {
        Some(bmp) => {
            let sz = bmp.GetSize();
            // The shell's picture keeps its proportions inside the icon box.
            let k = (icon.right - icon.left) / sz.width.max(sz.height).max(1.0);
            let (w, h) = (sz.width * k, sz.height * k);
            let (l, t) = ((icon.left + icon.right - w) / 2.0, icon.bottom - h - ((icon.bottom - icon.top - h) / 2.0));
            rt.DrawBitmap(bmp, Some(&rf(l, t, l + w, t + h)), a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
        }
        None => {
            // Not loaded yet: a faint placeholder of the icon's size.
            brush.SetColor(&col(1.0, 1.0, 1.0, 0.18 * a));
            let p = 8.0 * s;
            rt.FillRoundedRectangle(&rr(icon.left + p, icon.top + p, icon.right - p, icon.bottom - p, 8.0 * s), brush);
        }
    }
    if ic.editing == Some(i) && a >= 1.0 {
        return;
    }
    let Some(Some(l)) = ic.labels.get(i) else { return };
    let o = pt(origin.0, origin.1);
    if selected {
        let p = plate(l, origin, s);
        // A contrast theme keeps the accent (no faint grey).
        let c = if ic.front || ic.pal.hc {
            ic.pal.accent
        } else {
            col(0.42, 0.42, 0.45, 0.90)
        };
        brush.SetColor(&with_a(c, c.a * a));
        rt.FillRoundedRectangle(&rr(p.left, p.top, p.right, p.bottom, PLATE_RADIUS * s), brush);
        brush.SetColor(&col(1.0, 1.0, 1.0, a));
        rt.DrawTextLayout(o, &l.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        return;
    }
    if !ic.pal.hc {
        for (dx, dy, sa) in SHADOW {
            brush.SetColor(&col(0.0, 0.0, 0.0, sa * a));
            rt.DrawTextLayout(pt(o.X + dx * s, o.Y + dy * s), &l.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
    }
    brush.SetColor(&col(1.0, 1.0, 1.0, a));
    rt.DrawTextLayout(o, &l.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
}

/// What an item takes on the screen (icon backdrop and label plate together), pixels: for hit
/// tests and for redrawing only what changed.
pub(super) fn bounds(grid: &Grid, cell: Cell, label: Option<&Label>) -> RECT {
    let s = grid.s;
    let r = grid.rect(cell);
    let (icon, origin) = parts(r, s);
    let b = icon_box(icon, s);
    let mut u = (b.left, b.top, b.right, b.bottom);
    if let Some(l) = label {
        let p = plate(l, origin, s);
        u = (u.0.min(p.left), u.1.min(p.top), u.2.max(p.right), u.3.max(p.bottom + 2.0 * s));
    }
    // The shadow reaches a little further.
    let m = (2.0 * s).ceil() as i32;
    RECT { left: u.0.floor() as i32 - m, top: u.1.floor() as i32 - m, right: u.2.ceil() as i32 + m, bottom: u.3.ceil() as i32 + m }
}

/// Does (x, y) (screen pixels) hit the item: its icon or its label's text?
pub(super) fn hits(grid: &Grid, cell: Cell, label: Option<&Label>, x: f32, y: f32) -> bool {
    let s = grid.s;
    let (icon, origin) = parts(grid.rect(cell), s);
    let inside = |r: D2D_RECT_F| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    inside(icon_box(icon, s)) || label.is_some_and(|l| inside(plate(l, origin, s)))
}

/// Does the band (screen pixels) touch the item's icon or label?
pub(super) fn touches(grid: &Grid, cell: Cell, label: Option<&Label>, band: RECT) -> bool {
    let s = grid.s;
    let (icon, origin) = parts(grid.rect(cell), s);
    let meets = |r: D2D_RECT_F| (band.left as f32) < r.right && (band.right as f32) > r.left && (band.top as f32) < r.bottom && (band.bottom as f32) > r.top;
    meets(icon) || label.is_some_and(|l| meets(plate(l, origin, s)))
}
