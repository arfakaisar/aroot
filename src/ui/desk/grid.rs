//! The widgets' cell grid (vault: HIG Widgets): where a widget of one, two or four cells goes on
//! a monitor, and who gives way to whom when one is dropped. Pure geometry, no windows.

use windows::Win32::Foundation::RECT;

use crate::config::{DeskItem, DeskKind, DeskSize};

/// A small macOS widget: 164 pt square, 16 pt between widgets and to the screen edges
/// (measured, vault: HIG Widgets).
pub(super) const SIZE: f32 = 164.0;
const GAP: f32 = 16.0;

/// A monitor the widgets can be on: the area their grid fills (on the primary: under the menu
/// bar, above the Dock) and its scale.
#[derive(Clone, Copy, PartialEq)]
pub struct Mon {
    pub area: RECT,
    pub s: f32,
}

/// (monitor, column from the right edge, row from the top).
pub(super) type Cell = (usize, i32, i32);

/// Cells a widget covers: across (to the left of its cell), down.
pub(super) type Span = (i32, i32);

/// Where a widget is: its top right cell and how many cells it covers.
pub(super) type Spot = (Cell, Span);

/// Widget size and gap in pixels at scale `s`.
pub(super) fn unit(s: f32) -> (i32, i32) {
    ((SIZE * s).round() as i32, (GAP * s).round() as i32)
}

/// Length of `n` cells and the gaps between them, pixels.
pub(super) fn width(s: f32, n: i32) -> i32 {
    let (sz, gap) = unit(s);
    n * sz + (n - 1) * gap
}

/// Width and height of a widget, pixels.
pub(super) fn extent(s: f32, span: Span) -> (i32, i32) {
    (width(s, span.0), width(s, span.1))
}

/// Columns and rows that fit on `m` (at least one cell).
pub(super) fn grid(m: &Mon) -> (i32, i32) {
    let (sz, gap) = unit(m.s);
    let fit = |len: i32| ((len - gap) / (sz + gap)).max(1);
    (fit(m.area.right - m.area.left), fit(m.area.bottom - m.area.top))
}

/// Top-left of a cell: columns from the right edge, rows from the top (macOS fills the
/// desktop from the top right).
pub(super) fn origin(m: &Mon, col: i32, row: i32) -> (i32, i32) {
    let (sz, gap) = unit(m.s);
    (m.area.right - gap - sz - col * (sz + gap), m.area.top + gap + row * (sz + gap))
}

/// Top-left of a widget whose top right cell is (col, row).
pub(super) fn place(m: &Mon, col: i32, row: i32, span: Span) -> (i32, i32) {
    origin(m, col + span.0 - 1, row)
}

/// The cell whose middle is nearest to (cx, cy).
pub(super) fn nearest(m: &Mon, cx: i32, cy: i32) -> (i32, i32) {
    let (sz, gap) = unit(m.s);
    let (cols, rows) = grid(m);
    let step = (sz + gap) as f32;
    let col = ((m.area.right - gap - sz / 2 - cx) as f32 / step).round() as i32;
    let row = ((cy - (m.area.top + gap + sz / 2)) as f32 / step).round() as i32;
    (col.clamp(0, cols - 1), row.clamp(0, rows - 1))
}

/// Two widgets would share a cell.
pub(super) fn overlaps(a: Spot, b: Spot) -> bool {
    let ((am, ac, ar), (aw, ah)) = a;
    let ((bm, bc, br), (bw, bh)) = b;
    am == bm && ac < bc + bw && bc < ac + aw && ar < br + bh && br < ar + ah
}

/// (col, row) moved into the grid of `m` for a widget covering `span`.
pub(super) fn clamp_to(m: &Mon, col: i32, row: i32, span: Span) -> (i32, i32) {
    let (cols, rows) = grid(m);
    (col.min(cols - span.0).max(0), row.min(rows - span.1).max(0))
}

/// The size a widget that should be `want` gets on `m`: that one, or the largest smaller one
/// its kind comes in that the monitor has room for.
pub fn largest_fit(kind: DeskKind, want: DeskSize, m: &Mon) -> DeskSize {
    let (cols, rows) = grid(m);
    let fits = |z: &DeskSize| *z <= want && z.span().0 <= cols && z.span().1 <= rows;
    kind.sizes().iter().copied().rfind(fits).unwrap_or_default()
}

/// Every place of monitor `m` a widget covering `span` fits in: down the right-hand column,
/// then the next one.
fn places(m: usize, span: Span, mons: &[Mon]) -> impl Iterator<Item = Cell> {
    let (cols, rows) = grid(&mons[m]);
    (0..=cols - span.0).flat_map(move |c| (0..=rows - span.1).map(move |r| (m, c, r)))
}

fn is_free(c: Cell, span: Span, taken: &[Spot]) -> bool {
    !taken.iter().any(|t| overlaps((c, span), *t))
}

/// The first free place of monitor `m`.
pub(super) fn free(m: usize, span: Span, taken: &[Spot], mons: &[Mon]) -> Option<Cell> {
    places(m, span, mons).find(|c| is_free(*c, span, taken))
}

/// The free place of monitor `at.0` nearest to `at` (the first one of those equally near).
fn free_near(at: Cell, span: Span, taken: &[Spot], mons: &[Mon]) -> Option<Cell> {
    places(at.0, span, mons).filter(|c| is_free(*c, span, taken)).min_by_key(|c| (c.1 - at.1).pow(2) + (c.2 - at.2).pow(2))
}

/// Where each of `wants` goes on `mons` and the size it has there: its cell from config.ini,
/// moved onto a monitor that exists and into its grid, at the size that fits there; a taken cell
/// gives way to the next free place. Without one (a display went away and the rest is full) it is
/// shown smaller, then on another display; only when there is no free cell left do two lie on each
/// other. config.ini keeps what it says (a monitor that comes back gets its widgets back).
pub(super) fn resolve(wants: &[DeskItem], mons: &[Mon]) -> Vec<(Cell, DeskSize)> {
    let mut out: Vec<(Cell, DeskSize)> = Vec::with_capacity(wants.len());
    let mut taken: Vec<Spot> = Vec::with_capacity(wants.len());
    for w in wants {
        let home = if (w.mon as usize) < mons.len() { w.mon as usize } else { 0 };
        let cell = |m: usize, z: DeskSize| {
            let (col, row) = clamp_to(&mons[m], w.col as i32, w.row as i32, z.span());
            (m, col, row)
        };
        let others = (0..mons.len()).filter(|&m| m != home);
        let found = std::iter::once(home).chain(others).find_map(|m| {
            let most = largest_fit(w.kind, w.size, &mons[m]);
            w.kind.sizes().iter().copied().filter(|z| *z <= most).rev().find_map(|z| {
                let own = Some(cell(m, z)).filter(|c| m == home && is_free(*c, z.span(), &taken));
                own.or_else(|| free(m, z.span(), &taken, mons)).map(|c| (c, z))
            })
        });
        let (c, z) = found.unwrap_or_else(|| (cell(home, DeskSize::Small), DeskSize::Small));
        out.push((c, z));
        taken.push((c, z.span()));
    }
    out
}

fn spots(wants: &[DeskItem], mons: &[Mon]) -> Vec<Spot> {
    resolve(wants, mons).into_iter().map(|(c, z)| (c, z.span())).collect()
}

/// Where each widget's body is on screen (its monitor's index and rect), as the live widgets
/// are laid out: the off-screen desktop render places them with it.
#[cfg_attr(not(aroot_dev), allow(dead_code))]
pub fn layout(items: &[DeskItem], mons: &[Mon]) -> Vec<(usize, RECT)> {
    if mons.is_empty() {
        return Vec::new();
    }
    spots(items, mons)
        .into_iter()
        .map(|((m, col, row), span)| {
            let (x, y) = place(&mons[m], col, row, span);
            let (w, h) = extent(mons[m].s, span);
            (m, RECT { left: x, top: y, right: x + w, bottom: y + h })
        })
        .collect()
}

/// Where a widget of `size` added now goes: the first free place of the primary monitor, then
/// of the others. None = no room left for it.
pub fn free_place(items: &[DeskItem], size: DeskSize, mons: &[Mon]) -> Option<(u8, u16, u16)> {
    if mons.is_empty() {
        return Some((0, 0, 0));
    }
    let taken = spots(items, mons);
    (0..mons.len()).find_map(|m| free(m, size.span(), &taken, mons)).map(|(m, c, r)| (m as u8, c as u16, r as u16))
}

/// `items` with the one at `i` at `size`: it keeps its cell, what is in its way moves to the
/// nearest free place. None = its monitor has no room for that (or there is no such widget).
pub fn resize(items: &[DeskItem], i: usize, size: DeskSize, mons: &[Mon]) -> Option<Vec<DeskItem>> {
    let kind = items.get(i)?.kind;
    let mut out = items.to_vec();
    out[i].size = size;
    if mons.is_empty() {
        return Some(out);
    }
    let now = spots(items, mons);
    let (m, col, row) = now[i].0;
    if largest_fit(kind, size, &mons[m]) != size {
        return None;
    }
    let (c, r) = clamp_to(&mons[m], col, row, size.span());
    for (j, to) in rearrange(&now, i, ((m, c, r), size.span()), mons)?.into_iter().enumerate() {
        // The others keep the cell config.ini says unless they had to move.
        if to != now[j].0 {
            (out[j].mon, out[j].col, out[j].row) = (to.0 as u8, to.1 as u16, to.2 as u16);
        }
    }
    Some(out)
}

/// Widget `i` is dropped at `new`: where every widget is then. Those it lands on move into the
/// place it left (lying there as they lay under it, so two of a size swap), else to the nearest
/// free place. None = there is no room for them: the drop doesn't happen.
pub(super) fn rearrange(now: &[Spot], i: usize, new: Spot, mons: &[Mon]) -> Option<Vec<Cell>> {
    let ((om, oc, or), (ow, oh)) = now[i];
    let mut out: Vec<Cell> = now.iter().map(|s| s.0).collect();
    out[i] = new.0;
    let hit = |j: usize| j != i && overlaps(now[j], new);
    let mut taken: Vec<Spot> = (0..now.len()).filter(|&j| j != i && !hit(j)).map(|j| now[j]).collect();
    taken.push(new);
    for j in (0..now.len()).filter(|&j| hit(j)) {
        let (at, span) = now[j];
        let as_it_lay = (oc + at.1 - new.0 .1, or + at.2 - new.0 .2);
        let left = (0..oh).flat_map(|r| (0..ow).map(move |c| (oc + c, or + r)));
        let to = std::iter::once(as_it_lay)
            .chain(left)
            .map(|(c, r)| {
                let (c, r) = clamp_to(&mons[om], c, r, span);
                (om, c, r)
            })
            .find(|c| places(om, span, mons).any(|p| p == *c) && is_free(*c, span, &taken))
            .or_else(|| free_near(at, span, &taken, mons))
            .or_else(|| (0..mons.len()).find_map(|m| free(m, span, &taken, mons)))?;
        out[j] = to;
        taken.push((to, span));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(wants: &[DeskItem], mons: &[Mon]) -> Vec<Cell> {
        resolve(wants, mons).into_iter().map(|(c, _)| c).collect()
    }

    /// No two of them share a cell, and each lies in the grid of its monitor.
    fn apart(wants: &[DeskItem], mons: &[Mon]) -> bool {
        let s = spots(wants, mons);
        let inside = |&((m, c, r), (w, h)): &Spot| c >= 0 && r >= 0 && c + w <= grid(&mons[m]).0 && r + h <= grid(&mons[m]).1;
        s.iter().all(inside) && (0..s.len()).all(|a| (0..a).all(|b| !overlaps(s[a], s[b])))
    }

    #[test]
    fn widgets_shrink_before_they_overlap() {
        use DeskSize::*;
        let it = |kind, m, col, row, size| DeskItem::new(kind, m, col, row, size);
        // 4 x 3 cells; the second display went away.
        let one = [mon(4 * 180 + 20, 24 + 3 * 180 + 20, 1.0)];
        assert_eq!(grid(&one[0]), (4, 3));
        let wants = [
            it(DeskKind::Calendar, 0, 0, 0, Large),
            it(DeskKind::Batteries, 0, 2, 0, Large),
            it(DeskKind::Weather, 1, 0, 0, Large),
            it(DeskKind::Month, 1, 2, 0, XLarge),
            it(DeskKind::Clock, 1, 0, 2, Small),
        ];
        assert!(apart(&wants, &one));
        // Weather: medium in the free row. Month has no medium: small. The config keeps the sizes.
        assert_eq!(resolve(&wants, &one).iter().map(|x| x.1).collect::<Vec<_>>(), [Large, Large, Medium, Small, Small]);
        assert_eq!(wants[3].size, XLarge);
        // With the display back, or another one with room: at their own sizes.
        let big = mon(1920, 1080, 1.0);
        assert!(resolve(&wants, &[one[0], big]).iter().zip(&wants).all(|(x, w)| x.1 == w.size));
        // Smaller on its own display comes before another display; a full one, the other display.
        let full: Vec<DeskItem> = (0..12).map(|k| it(DeskKind::Clock, 0, k % 4, k / 4, Small)).chain([it(DeskKind::Weather, 0, 0, 0, Large)]).collect();
        assert_eq!(resolve(&full, &[one[0], big])[12], ((1, 0, 0), Large));
        assert_eq!(resolve(&full[1..], &[one[0], big])[11], ((0, 0, 0), Small));
        // Nothing free anywhere: the smallest, on its own cell.
        assert_eq!(resolve(&full, &one)[12], ((0, 0, 0), Small));
        // The same line twice: next to each other.
        let twins = [it(DeskKind::Clock, 0, 1, 1, Small), it(DeskKind::Clock, 0, 1, 1, Small)];
        assert!(apart(&twins, &one));
    }

    fn mon(w: i32, h: i32, s: f32) -> Mon {
        Mon { area: RECT { left: 0, top: 24, right: w, bottom: h }, s }
    }

    #[test]
    fn cells_fill_from_the_top_right() {
        let m = mon(1920, 1080, 1.0);
        assert_eq!(origin(&m, 0, 0), (1920 - 16 - 164, 24 + 16));
        assert_eq!(origin(&m, 1, 2), (1920 - 16 - 164 - 180, 24 + 16 + 360));
        // 1920 wide: 10 columns of 180 after the first gap; 1056 high: 5 rows.
        assert_eq!(grid(&m), (10, 5));
        // A screen smaller than a widget still has one cell.
        assert_eq!(grid(&mon(120, 100, 1.0)), (1, 1));
    }

    #[test]
    fn a_dropped_widget_lands_in_the_nearest_cell() {
        for s in [1.0, 1.25, 1.5, 2.0] {
            let m = mon(2560, 1440, s);
            let (sz, _) = unit(s);
            let (cols, rows) = grid(&m);
            for (c, r) in [(0, 0), (1, 0), (2, 3.min(rows - 1)), (cols - 1, rows - 1)] {
                let (x, y) = origin(&m, c, r);
                assert_eq!(nearest(&m, x + sz / 2, y + sz / 2), (c, r));
                // A third of a cell off is still that cell.
                assert_eq!(nearest(&m, x + sz / 2 + sz / 3, y + sz / 2 - sz / 3), (c, r));
            }
            // Past the edges: the outermost cell.
            assert_eq!(nearest(&m, 5000, -300), (0, 0));
            assert_eq!(nearest(&m, -300, 5000), (cols - 1, rows - 1));
        }
    }

    #[test]
    fn widgets_never_share_a_cell_and_stay_on_a_monitor() {
        let mons = [mon(1920, 1080, 1.0), mon(1280, 720, 1.0)];
        let it = |kind, m, col, row| DeskItem::new(kind, m, col, row, DeskSize::Small);
        let wants = [
            it(DeskKind::Clock, 0, 0, 0),
            it(DeskKind::Calendar, 0, 0, 0), // taken: the next free cell
            it(DeskKind::Month, 3, 1, 1),    // no such monitor: the primary
            it(DeskKind::Batteries, 1, 40, 40), // past the grid: its last cell
        ];
        let at = cells(&wants, &mons);
        assert_eq!(at[0], (0, 0, 0));
        assert_eq!(at[1], (0, 0, 1));
        assert_eq!(at[2], (0, 1, 1));
        let (cols, rows) = grid(&mons[1]);
        assert_eq!(at[3], (1, cols - 1, rows - 1));
        // A new widget goes under the last one of the first column.
        assert_eq!(free_place(&wants[..2], DeskSize::Small, &mons), Some((0, 0, 2)));
        assert_eq!(free_place(&[], DeskSize::Large, &mons), Some((0, 0, 0)));
    }

    #[test]
    fn widgets_from_another_display_land_on_the_main_one() {
        // The widgets of a config that had them on display 1, after the move to the main display
        // (config.ini sets `mon` 0): their cells kept, nothing shared, all on the main display.
        let main = [mon(1920, 1080, 1.0)];
        let it = |kind, col, row, size| DeskItem::new(kind, 0, col, row, size);
        let wants = [it(DeskKind::Clock, 0, 0, DeskSize::Small), it(DeskKind::Calendar, 1, 0, DeskSize::Small), it(DeskKind::Batteries, 0, 1, DeskSize::Medium)];
        assert_eq!(cells(&wants, &main), vec![(0, 0, 0), (0, 1, 0), (0, 0, 1)]);
        let rects = layout(&wants, &main);
        assert!(rects.iter().all(|(m, r)| *m == 0 && r.right <= 1920 && r.left >= 0 && r.bottom <= 1080));
        assert_eq!(rects[2].1.right - rects[2].1.left, width(1.0, 2));
        // Only the main display handed over (widgets_display=main): a stale index lands there too.
        let stale = [DeskItem { mon: 1, ..wants[0].clone() }];
        assert_eq!(cells(&stale, &main), vec![(0, 0, 0)]);
    }

    #[test]
    fn medium_widgets_take_two_cells() {
        let mons = [mon(1920, 1080, 1.0)];
        let m = &mons[0];
        let it = |kind, col, row, size| DeskItem::new(kind, 0, col, row, size);
        // Its cell is the right-hand one; it reaches one column further left.
        assert_eq!(place(m, 0, 0, (2, 1)), origin(m, 1, 0));
        assert_eq!(width(1.0, 2), 344);
        assert_eq!(width(2.0, 2), 688);
        let wants = [
            it(DeskKind::Batteries, 0, 0, DeskSize::Medium),
            // Wants a cell the medium one covers: the next free place.
            it(DeskKind::Clock, 1, 0, DeskSize::Small),
            // A medium one at the left edge is moved in so both its cells fit.
            it(DeskKind::Calendar, 40, 1, DeskSize::Medium),
        ];
        let at = cells(&wants, &mons);
        assert_eq!(at[0], (0, 0, 0));
        assert_eq!(at[1], (0, 0, 1));
        let (cols, _) = grid(m);
        assert_eq!(at[2], (0, cols - 2, 1));
        // A medium widget looking for room skips a column with no room next to it.
        let taken = [((0, 1, 0), (1, 1))];
        assert_eq!(free(0, (2, 1), &taken, &mons), Some((0, 0, 1)));
        // A small widget added goes under the medium one.
        assert_eq!(free_place(&wants[..1], DeskSize::Small, &mons), Some((0, 0, 1)));
        let (two, one) = ((2, 1), (1, 1));
        assert!(overlaps(((0, 0, 0), two), ((0, 1, 0), one)) && !overlaps(((0, 0, 0), two), ((0, 2, 0), one)) && !overlaps(((0, 0, 0), two), ((0, 1, 1), one)));
    }

    #[test]
    fn large_widgets_take_four_cells() {
        let mons = [mon(1920, 1080, 1.0)];
        let it = |kind, col, row, size| DeskItem::new(kind, 0, col, row, size);
        assert_eq!(extent(1.0, DeskSize::Large.span()), (344, 344));
        let wants = [
            it(DeskKind::Calendar, 0, 0, DeskSize::Large),
            // Under the large one's lower left cell: the next free place.
            it(DeskKind::Clock, 1, 1, DeskSize::Small),
            // Past the bottom: moved up so both rows fit (5 rows).
            it(DeskKind::Batteries, 4, 40, DeskSize::Large),
        ];
        assert_eq!(cells(&wants, &mons), vec![(0, 0, 0), (0, 0, 2), (0, 4, 3)]);
        let r = layout(&wants, &mons)[0].1;
        assert_eq!((r.right - r.left, r.bottom - r.top, r.right), (344, 344, 1920 - 16));
        // A screen with one row of cells: medium instead, or small where there is no medium.
        let low = mon(1920, 24 + 300, 1.0);
        assert_eq!(largest_fit(DeskKind::Calendar, DeskSize::Large, &low), DeskSize::Medium);
        assert_eq!(largest_fit(DeskKind::Month, DeskSize::Large, &low), DeskSize::Small);
        assert_eq!(largest_fit(DeskKind::Calendar, DeskSize::Small, &mons[0]), DeskSize::Small);
    }

    #[test]
    fn no_room_is_said() {
        // Two columns, two rows.
        let mons = [mon(400, 24 + 400, 1.0)];
        assert_eq!(grid(&mons[0]), (2, 2));
        let it = |kind, col, row, size| DeskItem::new(kind, 0, col, row, size);
        let one = [it(DeskKind::Clock, 1, 1, DeskSize::Small)];
        assert_eq!(free_place(&one, DeskSize::Large, &mons), None);
        assert_eq!(free_place(&one, DeskSize::Medium, &mons), Some((0, 0, 0)));
        // The second display has room.
        assert_eq!(free_place(&one, DeskSize::Large, &[mons[0], mon(1920, 1080, 1.0)]), Some((1, 0, 0)));
    }

    #[test]
    fn a_drop_moves_the_others_out_of_the_way() {
        let mons = [mon(1920, 1080, 1.0)];
        let (one, two, four) = ((1, 1), (2, 1), (2, 2));
        let apart = |now: &[Spot], cells: &[Cell]| {
            let s: Vec<Spot> = cells.iter().zip(now).map(|(c, n)| (*c, n.1)).collect();
            (0..s.len()).all(|a| (0..a).all(|b| !overlaps(s[a], s[b])))
        };
        // Same size: they swap.
        let now = [((0, 0, 0), one), ((0, 3, 2), one)];
        assert_eq!(rearrange(&now, 0, ((0, 3, 2), one), &mons).unwrap(), vec![(0, 3, 2), (0, 0, 0)]);
        // A large one onto four small ones: they lie in the place it left as they lay here.
        let now = [((0, 0, 0), four), ((0, 4, 0), one), ((0, 5, 0), one), ((0, 4, 1), one), ((0, 5, 1), one)];
        assert_eq!(rearrange(&now, 0, ((0, 4, 0), four), &mons).unwrap(), vec![(0, 4, 0), (0, 0, 0), (0, 1, 0), (0, 0, 1), (0, 1, 1)]);
        // A large one moved by one column: what it lands on goes into the column it left.
        let now = [((0, 0, 0), four), ((0, 2, 0), one), ((0, 2, 1), one)];
        let to = rearrange(&now, 0, ((0, 1, 0), four), &mons).unwrap();
        assert_eq!(to, vec![(0, 1, 0), (0, 0, 0), (0, 0, 1)]);
        // A small one onto any cell of a large or a medium one: nothing shares a cell.
        for big in [two, four] {
            for (c, r) in [(4, 1), (5, 1), (4, 2), (5, 2)] {
                let now = [((0, 0, 0), one), ((0, 4, 1), big), ((0, 0, 1), one)];
                let to = rearrange(&now, 0, ((0, c, r), one), &mons).unwrap();
                assert!(apart(&now, &to), "{big:?} {c},{r}: {to:?}");
                assert_eq!((to[0], to[2]), ((0, c, r), (0, 0, 1)));
            }
        }
        // Nothing in the way: nobody else moves.
        let now = [((0, 0, 0), two), ((0, 3, 3), four)];
        assert_eq!(rearrange(&now, 0, ((0, 0, 2), two), &mons).unwrap(), vec![(0, 0, 2), (0, 3, 3)]);
        // A full screen: a medium one can't push the small ones anywhere, so it stays.
        let small = [mon(400, 24 + 400, 1.0)];
        let full = [((0, 0, 0), two), ((0, 0, 1), one), ((0, 1, 1), one)];
        assert!(rearrange(&full, 0, ((0, 0, 1), two), &small).is_some());
        let full = [((0, 0, 0), one), ((0, 0, 1), two), ((0, 1, 0), one)];
        assert_eq!(rearrange(&full, 0, ((0, 0, 1), one), &small), None);
    }

    #[test]
    fn a_new_size_keeps_the_cell() {
        let mons = [mon(1920, 1080, 1.0)];
        let it = |kind, col, row, size| DeskItem::new(kind, 0, col, row, size);
        let (small, large) = (DeskSize::Small, DeskSize::Large);
        // The default column: the Calendar grows where it is, the Batteries under it move over.
        let items = [it(DeskKind::Clock, 0, 0, small), it(DeskKind::Calendar, 0, 1, small), it(DeskKind::Batteries, 0, 2, small)];
        let out = resize(&items, 1, large, &mons).unwrap();
        assert_eq!(out[..2], [items[0].clone(), it(DeskKind::Calendar, 0, 1, large)]);
        assert_eq!((out[2].col, out[2].row), (0, 3));
        assert_eq!(cells(&out, &mons), vec![(0, 0, 0), (0, 0, 1), (0, 0, 3)]);
        // And back: nobody moves.
        assert_eq!(resize(&out, 1, small, &mons).unwrap()[2], out[2]);
        // At the bottom it grows upwards.
        let low = [it(DeskKind::Month, 0, 4, small)];
        assert_eq!(resize(&low, 0, large, &mons).unwrap(), vec![it(DeskKind::Month, 0, 3, large)]);
        // No room on a small screen.
        let tiny = [mon(400, 24 + 400, 1.0)];
        assert_eq!(resize(&items[..2], 1, large, &tiny), None);
        assert_eq!(resize(&items, 3, small, &mons), None);
        // The second of two clocks is another one than the first.
        let two = [it(DeskKind::Calendar, 0, 0, small), it(DeskKind::Calendar, 2, 0, small)];
        assert_eq!(resize(&two, 1, large, &mons).unwrap(), vec![two[0].clone(), it(DeskKind::Calendar, 2, 0, large)]);
    }

    #[test]
    fn extra_large_widgets_need_four_columns() {
        let it = |kind, col, row, size| DeskItem::new(kind, 0, col, row, size);
        let (xl, large) = (DeskSize::XLarge, DeskSize::Large);
        let mons = [mon(1920, 1080, 1.0)];
        assert_eq!(extent(1.0, xl.span()), (704, 344));
        // Its cell is the top right one; at the left edge it is moved in.
        let wants = [it(DeskKind::Month, 0, 0, xl), it(DeskKind::Clock, 3, 1, DeskSize::Small), it(DeskKind::Calendar, 9, 2, xl)];
        assert_eq!(cells(&wants, &mons), vec![(0, 0, 0), (0, 0, 2), (0, 6, 2)]);
        // A display three columns wide: refused, and one from a bigger display shows as large.
        let narrow = [mon(700, 1080, 1.0)];
        assert_eq!(free_place(&[], xl, &[narrow[0], mons[0]]).map(|p| p.0), Some(1));
        assert_eq!(resize(&[it(DeskKind::Month, 0, 0, large)], 0, xl, &narrow), None);
        assert_eq!(free_place(&[], xl, &narrow), None);
        assert_eq!(largest_fit(DeskKind::Month, xl, &narrow[0]), large);
        // Turned on its side (3 x 2 cells at most): still large, medium where one row is left.
        assert_eq!(largest_fit(DeskKind::Calendar, xl, &mon(1920, 24 + 300, 1.0)), DeskSize::Medium);
    }
}
