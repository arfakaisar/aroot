//! The desktop's icon grid (pure arithmetic, unit-tested): cells counted from the top RIGHT like
//! the Finder desktop (column 0 = the right edge, row 0 = the top), filled down a column and then
//! the next one to the left. Positions are kept as cells in `%APPDATA%\aroot\desktop.txt`, so they
//! survive a scale change; a cell that no longer exists (a smaller resolution) is left in the file
//! and the item gets a free cell meanwhile, until the screen is large enough again.

use std::collections::{HashMap, HashSet};

use windows::Win32::Foundation::RECT;

/// The icon (macOS Finder default, 64 pt) and its label, DIP.
pub const ICON: f32 = 64.0;
/// One grid cell: icon, label (two lines of 12 DIP text) and the space between items.
pub const CELL_W: f32 = 104.0;
pub const CELL_H: f32 = 106.0;
/// Room between the grid and the right and top edge of the area.
pub const EDGE_X: f32 = 10.0;
pub const EDGE_Y: f32 = 6.0;
/// The icon's top inside its cell (the selection's rounded backdrop sits around it).
pub const ICON_TOP: f32 = 6.0;
/// Between the icon and its label.
pub const LABEL_GAP: f32 = 5.0;

/// (column from the right edge, row from the top).
pub type Cell = (i32, i32);

/// The grid over an area of the screen (pixels) at a scale.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Grid {
    pub area: RECT,
    pub s: f32,
}

impl Grid {
    /// Cell width and height in pixels.
    pub fn step(&self) -> (i32, i32) {
        ((CELL_W * self.s).round().max(1.0) as i32, (CELL_H * self.s).round().max(1.0) as i32)
    }

    fn edges(&self) -> (i32, i32) {
        ((EDGE_X * self.s).round() as i32, (EDGE_Y * self.s).round() as i32)
    }

    /// Columns and rows that fit (at least one of each).
    pub fn dims(&self) -> (i32, i32) {
        let (cw, ch) = self.step();
        let (ex, ey) = self.edges();
        let cols = (self.area.right - self.area.left - ex) / cw;
        let rows = (self.area.bottom - self.area.top - ey) / ch;
        (cols.max(1), rows.max(1))
    }

    /// A cell's rect in screen pixels (columns past the last one go on to the left, off the
    /// area: where overflow lands).
    pub fn rect(&self, (col, row): Cell) -> RECT {
        let (cw, ch) = self.step();
        let (ex, ey) = self.edges();
        let right = self.area.right - ex - col * cw;
        let top = self.area.top + ey + row * ch;
        RECT { left: right - cw, top, right, bottom: top + ch }
    }

    /// The cell whose middle is nearest to (x, y), inside the grid.
    pub fn nearest(&self, x: i32, y: i32) -> Cell {
        let (cw, ch) = self.step();
        let (ex, ey) = self.edges();
        let (cols, rows) = self.dims();
        let col = ((self.area.right - ex - cw / 2 - x) as f32 / cw as f32).round() as i32;
        let row = ((y - (self.area.top + ey + ch / 2)) as f32 / ch as f32).round() as i32;
        (col.clamp(0, cols - 1), row.clamp(0, rows - 1))
    }

    pub fn contains(&self, (col, row): Cell) -> bool {
        let (cols, rows) = self.dims();
        (0..cols).contains(&col) && (0..rows).contains(&row)
    }

    /// Cells any of `rects` (screen pixels: the widgets) cover: icons keep out of them, as the
    /// Finder moves icons out of the way of widgets.
    pub fn blocked(&self, rects: &[RECT]) -> Vec<Cell> {
        let (cols, rows) = self.dims();
        let mut v = Vec::new();
        for col in 0..cols {
            for row in 0..rows {
                let c = self.rect((col, row));
                if rects.iter().any(|r| r.left < c.right && r.right > c.left && r.top < c.bottom && r.bottom > c.top) {
                    v.push((col, row));
                }
            }
        }
        v
    }
}

/// The free cells in fill order: down the right-hand column, then the next one to the left;
/// past the last column the order goes on (overflow, off the area).
fn fill_order(rows: i32) -> impl Iterator<Item = Cell> {
    (0..).flat_map(move |c| (0..rows.max(1)).map(move |r| (c, r)))
}

/// Where each item (by key, in display order) goes: its saved cell when it exists in this grid,
/// is not blocked and is not taken by an item before it; else the first free cell. Items that
/// have no saved cell at all get one in `saved` (the next drag or folder change writes the file);
/// an item whose saved cell is off this grid keeps it in `saved` (back when the grid grows).
/// Returns the cells and whether `saved` gained entries.
pub fn place(keys: &[String], saved: &mut HashMap<String, Cell>, dims: (i32, i32), blocked: &[Cell]) -> (Vec<Cell>, bool) {
    let (cols, rows) = dims;
    let inside = |c: Cell| (0..cols).contains(&c.0) && (0..rows).contains(&c.1);
    let mut taken: HashSet<Cell> = blocked.iter().copied().collect();
    let mut out: Vec<Option<Cell>> = vec![None; keys.len()];
    for (i, k) in keys.iter().enumerate() {
        if let Some(&c) = saved.get(k) {
            if inside(c) && taken.insert(c) {
                out[i] = Some(c);
            }
        }
    }
    let mut added = false;
    let mut free = fill_order(rows).filter(|c| !blocked.contains(c));
    for (i, k) in keys.iter().enumerate() {
        if out[i].is_some() {
            continue;
        }
        let c = free.by_ref().find(|c| !taken.contains(c)).unwrap_or((cols, 0));
        taken.insert(c);
        out[i] = Some(c);
        if !saved.contains_key(k) {
            saved.insert(k.clone(), c);
            added = true;
        }
    }
    (out.into_iter().map(|c| c.unwrap_or((0, 0))).collect(), added)
}

/// Items `moved` were dropped; `targets[k]` is where `moved[k]` wants to go (already moved by the
/// drag). Each lands there if it is in the grid and free, else in the free cell nearest to it.
/// Items that were not moved stay where they are.
pub fn drop_on(cells: &mut [Cell], moved: &[usize], targets: &[Cell], dims: (i32, i32), blocked: &[Cell]) {
    let (cols, rows) = dims;
    let mut taken: HashSet<Cell> = blocked.iter().copied().collect();
    for (i, c) in cells.iter().enumerate() {
        if !moved.contains(&i) {
            taken.insert(*c);
        }
    }
    for (&i, &t) in moved.iter().zip(targets) {
        let t = (t.0.clamp(0, cols - 1), t.1.clamp(0, rows - 1));
        let c = if taken.contains(&t) { nearest_free(t, &taken, dims).unwrap_or(t) } else { t };
        taken.insert(c);
        if let Some(slot) = cells.get_mut(i) {
            *slot = c;
        }
    }
}

/// The free cell of the grid nearest to `t` (rings around it; ties: top-right first).
fn nearest_free(t: Cell, taken: &HashSet<Cell>, (cols, rows): (i32, i32)) -> Option<Cell> {
    let mut best: Option<(i32, Cell)> = None;
    for col in 0..cols {
        for row in 0..rows {
            if taken.contains(&(col, row)) {
                continue;
            }
            let d = (col - t.0).pow(2) + (row - t.1).pow(2);
            if best.is_none_or(|(bd, bc)| d < bd || (d == bd && (col, row) < bc)) {
                best = Some((d, (col, row)));
            }
        }
    }
    best.map(|(_, c)| c)
}

/// `desktop.txt`: one `column<TAB>row<TAB>path` line per item (paths lower case).
pub fn parse(text: &str) -> HashMap<String, Cell> {
    let mut m = HashMap::new();
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(c), Some(r), Some(k)) = (parts.next(), parts.next(), parts.next()) else { continue };
        if let (Ok(c), Ok(r)) = (c.trim().parse::<i32>(), r.trim().parse::<i32>()) {
            if c >= 0 && r >= 0 && c < 1000 && r < 1000 && !k.trim().is_empty() {
                m.insert(k.trim().to_string(), (c, r));
            }
        }
    }
    m
}

pub fn format(m: &HashMap<String, Cell>) -> String {
    let mut v: Vec<(&String, &Cell)> = m.iter().collect();
    v.sort();
    let mut s = String::from("# Aroot desktop icon positions: column from the right edge, row from the top, path\r\n");
    for (k, (c, r)) in v {
        s.push_str(&format!("{c}\t{r}\t{k}\r\n"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(w: i32, h: i32, s: f32) -> Grid {
        Grid { area: RECT { left: 0, top: 0, right: w, bottom: h }, s }
    }

    fn keys(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("c:\\desktop\\item{i}")).collect()
    }

    #[test]
    fn the_grid_fills_column_major_from_the_top_right() {
        let g = grid(1920, 1080, 1.0);
        let (cols, rows) = g.dims();
        assert_eq!((cols, rows), ((1920 - 10) / 104, (1080 - 6) / 106));
        // Cell (0, 0) touches the right edge (minus the margin), at the top.
        let r = g.rect((0, 0));
        assert_eq!((r.right, r.top), (1910, 6));
        assert_eq!(r.right - r.left, 104);
        // Column 1 is to the left of column 0.
        assert!(g.rect((1, 0)).right == r.left);
        let mut saved = HashMap::new();
        let (cells, added) = place(&keys(rows as usize + 2), &mut saved, (cols, rows), &[]);
        assert!(added);
        // Down the first column ...
        for (i, c) in cells.iter().take(rows as usize).enumerate() {
            assert_eq!(*c, (0, i as i32));
        }
        // ... then on to the next column leftwards.
        assert_eq!(cells[rows as usize], (1, 0));
        assert_eq!(cells[rows as usize + 1], (1, 1));
    }

    #[test]
    fn positions_persist_and_survive_a_resolution_change() {
        let k = keys(3);
        let mut saved = HashMap::new();
        saved.insert(k[0].clone(), (5, 8));
        // Large screen: item 0 sits where it was put, the others fill from the top right.
        let (cells, _) = place(&k, &mut saved, (18, 10), &[]);
        assert_eq!(cells, vec![(5, 8), (0, 0), (0, 1)]);
        // Written and read back unchanged.
        let back = parse(&format(&saved));
        assert_eq!(back, saved);
        // Smaller screen: (5, 8) does not exist, the item takes a free cell, its place is kept.
        let mut small = back.clone();
        let (cells, added) = place(&k, &mut small, (4, 6), &[]);
        assert!(!added);
        assert_eq!(cells[0], (0, 2));
        assert_eq!(small.get(&k[0]), Some(&(5, 8)));
        // The large screen again: back where it was.
        let (cells, _) = place(&k, &mut small, (18, 10), &[]);
        assert_eq!(cells[0], (5, 8));
        // Scale changes keep the cell (the grid is counted in cells, not pixels).
        let g1 = grid(2560, 1600, 1.0);
        let g2 = grid(2560, 1600, 1.5);
        assert!(g1.contains((5, 8)));
        assert_eq!(g2.nearest(g2.rect((3, 4)).left + 5, g2.rect((3, 4)).top + 5), (3, 4));
    }

    #[test]
    fn widgets_block_cells_and_drops_find_a_free_one() {
        let g = grid(1920, 1080, 1.0);
        let dims = g.dims();
        // A widget at the top right covers the first cells of the right-hand columns.
        let w = RECT { left: 1920 - 16 - 164, top: 16, right: 1920 - 16, bottom: 16 + 164 };
        let blocked = g.blocked(&[w]);
        assert!(blocked.contains(&(0, 0)) && blocked.contains(&(1, 0)) && blocked.contains(&(0, 1)));
        assert!(!blocked.contains(&(0, 2)));
        let k = keys(2);
        let mut saved = HashMap::new();
        let (mut cells, _) = place(&k, &mut saved, dims, &blocked);
        assert_eq!(cells, vec![(0, 2), (0, 3)]);
        // Item 1 dropped on item 0's cell: the nearest free cell instead.
        drop_on(&mut cells, &[1], &[(0, 2)], dims, &blocked);
        assert_ne!(cells[1], (0, 2));
        assert!(!blocked.contains(&cells[1]));
        // Dropped far outside: clamped into the grid.
        drop_on(&mut cells, &[1], &[(99, 99)], dims, &blocked);
        assert_eq!(cells[1], (dims.0 - 1, dims.1 - 1));
    }

    #[test]
    fn nearest_cell_is_clamped_to_the_grid() {
        let g = grid(1920, 1080, 1.0);
        let (cols, rows) = g.dims();
        assert_eq!(g.nearest(1919, 0), (0, 0));
        assert_eq!(g.nearest(-500, 5000), (cols - 1, rows - 1));
        let r = g.rect((2, 3));
        assert_eq!(g.nearest((r.left + r.right) / 2, (r.top + r.bottom) / 2), (2, 3));
    }

    #[test]
    fn the_file_ignores_junk() {
        let m = parse("# comment\r\n1\t2\tc:\\a\r\nx\t1\tc:\\b\r\n3\t4\r\n-1\t0\tc:\\c\r\n");
        assert_eq!(m.len(), 1);
        assert_eq!(m.get("c:\\a"), Some(&(1, 2)));
    }
}
