//! The switcher's logic without windows: the app order (most recently used first), the icon
//! row fitted to the display, and the key state machine. Pure functions, unit tested.

// ---------------------------------------------------------------- most recently used order

/// Most apps remembered in the MRU list.
pub const MRU_CAP: usize = 64;

/// `key` became the front app: it moves to the head of `mru` (capped at `MRU_CAP`).
pub fn note_front(mru: &mut Vec<String>, key: &str) {
    if key.is_empty() {
        return;
    }
    if mru.first().is_some_and(|k| k == key) {
        return;
    }
    mru.retain(|k| k != key);
    mru.insert(0, key.to_string());
    mru.truncate(MRU_CAP);
}

/// The switcher's order of `keys` (the Dock's running apps, in Dock order): apps used since
/// Aroot started first, most recent first (`mru`); then the others by how high their front
/// window is in the z-order (`z`: rank of the app's topmost window, lower = nearer the top;
/// None = no window found there); ties keep the Dock's order. Returns indices into `keys`.
pub fn mru_order(keys: &[&str], mru: &[String], z: &[Option<usize>]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..keys.len()).collect();
    let rank = |i: usize| -> (usize, usize, usize) {
        match mru.iter().position(|k| k == keys[i]) {
            Some(p) => (0, p, i),
            None => (1, z.get(i).copied().flatten().unwrap_or(usize::MAX), i),
        }
    };
    idx.sort_by_key(|&i| rank(i));
    idx
}

// ---------------------------------------------------------------- geometry

/// Icon size at full size (DIP).
pub const ICON: f32 = 96.0;
/// The highlight reaches this far around the icon (DIP, at full size): one cell = icon + 2 pad.
pub const HL_PAD: f32 = 10.0;
/// Panel edge to the cells (DIP).
pub const PANEL_PAD: f32 = 14.0;
/// The name under the row: gap above it, line height, room below (DIP).
pub const LABEL_GAP: f32 = 5.0;
pub const LABEL_H: f32 = 18.0;
pub const BOTTOM: f32 = 12.0;
/// Panel and highlight corner radii (DIP, at full size).
pub const PANEL_R: f32 = crate::ui::radii::SWITCHER;
pub const HL_R: f32 = crate::ui::radii::SWITCHER_ITEM;
/// Space kept free at each side of the display (DIP).
pub const EDGE: f32 = 40.0;
/// Icons never get smaller than this (DIP); more apps than fit at this size are left out.
pub const MIN_ICON: f32 = 32.0;

/// The panel for `n` apps (pixels).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geo {
    /// Apps shown (at most `n`).
    pub n: usize,
    pub icon: f32,
    pub pad: f32,
    pub cell: f32,
    pub w: f32,
    pub h: f32,
    /// Panel edge to the first cell, and the cells' top.
    pub side: f32,
    pub top: f32,
    pub radius: f32,
    pub hl_r: f32,
}

impl Geo {
    /// Cell `i`'s rect (l, t, r, b) relative to the panel.
    pub fn cell_rect(&self, i: usize) -> (f32, f32, f32, f32) {
        let l = self.side + i as f32 * self.cell;
        (l, self.top, l + self.cell, self.top + self.cell)
    }

    /// The label's baseline box top (relative to the panel).
    pub fn label_top(&self, s: f32) -> f32 {
        self.top + self.cell + LABEL_GAP * s
    }
}

/// Fit `n` icons into `avail` pixels of width at scale `s`: full size (`ICON`) when they fit,
/// else every icon and its padding shrink by the same factor, down to `MIN_ICON` (then the
/// rest is cut). Margins and the label keep their size; whole pixels.
pub fn fit(n: usize, avail: f32, s: f32) -> Geo {
    let side = (PANEL_PAD * s).round();
    let full_cell = (ICON + 2.0 * HL_PAD) * s;
    let room = (avail - 2.0 * side).max(0.0);
    let min_k = MIN_ICON / ICON;
    let mut shown = n.max(1);
    let mut k = (room / (shown as f32 * full_cell)).min(1.0);
    if k < min_k {
        shown = ((room / (full_cell * min_k)).floor() as usize).clamp(1, shown);
        k = (room / (shown as f32 * full_cell)).clamp(min_k, 1.0);
    }
    // Whole pixels, never wider than the room: the icon is rounded, the padding takes what
    // is left of the floored cell.
    let max_cell = (full_cell * k).floor();
    let icon = (ICON * s * k).round().min(max_cell);
    let pad = ((max_cell - icon) / 2.0).floor().max(0.0);
    let cell = icon + 2.0 * pad;
    let top = side;
    let label = ((LABEL_GAP + LABEL_H + BOTTOM) * s).round();
    Geo {
        n: n.min(shown),
        icon,
        pad,
        cell,
        w: 2.0 * side + shown.min(n.max(1)) as f32 * cell,
        h: top + cell + label,
        side,
        top,
        radius: (PANEL_R * s).round(),
        hl_r: (HL_R * s * k.max(0.6)).round(),
    }
}

// ---------------------------------------------------------------- keys

/// What the switcher hears while open.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    /// The trigger again (Tab with the modifier held), or → / ↓ .
    Next,
    /// Shift with the trigger, or ← / ↑.
    Prev,
    First,
    Last,
    /// The key above Tab: the selected app's next window.
    Windows,
    Quit,
    Hide,
    /// Return / Space: activate now.
    Commit,
    Cancel,
    /// A trigger modifier was released (checked with GetAsyncKeyState).
    ModUp,
    /// The show delay ran out.
    Timer,
    /// Another window took the focus.
    Lost,
}

/// What the switcher must do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Out {
    Nothing,
    /// Selection (or the window shown under the row) changed: draw again.
    Redraw,
    /// Become visible (the fade starts).
    Show,
    /// Close and activate app `sel`; `win` = the chosen window (key above Tab), else the app.
    Activate { sel: usize, win: Option<usize> },
    /// Close, nothing activated (the previous front app stays; Lost: focus is elsewhere).
    Cancel,
    /// Quit / hide app `sel` (the switcher stays open; `remove` is called for a quit).
    Quit(usize),
    Hide(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Closed,
    /// Open but not visible yet (the first ≈120 ms): a quick tap switches without showing it.
    Pending,
    Shown,
}

/// The selection and its phase. `n` = apps listed, `wins[i]` = windows of app `i`.
#[derive(Clone, Debug)]
pub struct Machine {
    pub phase: Phase,
    pub sel: usize,
    /// The window of `sel` picked with the key above Tab (None: the app as a whole).
    pub win: Option<usize>,
    pub wins: Vec<usize>,
}

impl Default for Machine {
    fn default() -> Self {
        Machine { phase: Phase::Closed, sel: 0, win: None, wins: Vec::new() }
    }
}

impl Machine {
    pub fn n(&self) -> usize {
        self.wins.len()
    }

    /// Opened by the trigger (`reverse`: with Shift). The first app is the front one, so the
    /// selection starts on the next (macOS: a tap goes back to the previous app); reverse
    /// starts on the last.
    pub fn open(&mut self, wins: Vec<usize>, reverse: bool) -> bool {
        if wins.is_empty() {
            *self = Machine::default();
            return false;
        }
        let n = wins.len();
        self.wins = wins;
        self.sel = if reverse { n - 1 } else { 1.min(n - 1) };
        self.win = None;
        self.phase = Phase::Pending;
        true
    }

    fn select(&mut self, i: usize) -> Out {
        let i = i.min(self.n().saturating_sub(1));
        if i == self.sel {
            return Out::Nothing;
        }
        self.sel = i;
        self.win = None;
        Out::Redraw
    }

    fn close(&mut self, out: Out) -> Out {
        self.phase = Phase::Closed;
        out
    }

    pub fn key(&mut self, k: Key) -> Out {
        if self.phase == Phase::Closed || self.n() == 0 {
            return Out::Nothing;
        }
        let n = self.n();
        let pending = self.phase == Phase::Pending;
        let moved = match k {
            Key::Next => self.select((self.sel + 1) % n),
            Key::Prev => self.select((self.sel + n - 1) % n),
            Key::First => self.select(0),
            Key::Last => self.select(n - 1),
            Key::Windows => {
                let w = self.wins[self.sel];
                if w < 2 {
                    return Out::Nothing;
                }
                self.win = Some(self.win.map_or(1, |x| (x + 1) % w));
                Out::Redraw
            }
            Key::Quit => return Out::Quit(self.sel),
            Key::Hide => return Out::Hide(self.sel),
            Key::Commit | Key::ModUp => {
                let out = Out::Activate { sel: self.sel, win: self.win };
                return self.close(out);
            }
            Key::Cancel | Key::Lost => return self.close(Out::Cancel),
            Key::Timer => {
                if pending {
                    self.phase = Phase::Shown;
                    return Out::Show;
                }
                return Out::Nothing;
            }
        };
        // Moving through the apps before the panel shows shows it at once (the person is
        // choosing, not tapping).
        if pending && matches!(k, Key::Next | Key::Prev | Key::First | Key::Last | Key::Windows) {
            self.phase = Phase::Shown;
            return Out::Show;
        }
        moved
    }

    /// App `i` left the list (quit). false = nothing left (close).
    pub fn remove(&mut self, i: usize) -> bool {
        if i >= self.n() {
            return self.n() > 0;
        }
        self.wins.remove(i);
        if self.wins.is_empty() {
            self.phase = Phase::Closed;
            return false;
        }
        if self.sel > i || self.sel >= self.n() {
            self.sel = self.sel.saturating_sub(1).min(self.n() - 1);
        }
        self.win = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mru_note_and_cap() {
        let mut m = Vec::new();
        note_front(&mut m, "a");
        note_front(&mut m, "b");
        note_front(&mut m, "a");
        note_front(&mut m, "");
        assert_eq!(m, vec!["a".to_string(), "b".to_string()]);
        for i in 0..100 {
            note_front(&mut m, &format!("x{i}"));
        }
        assert_eq!(m.len(), MRU_CAP);
        assert_eq!(m[0], "x99");
    }

    #[test]
    fn mru_order_puts_used_apps_first() {
        let keys = ["edge", "code", "notepad", "term"];
        // Code used last, then Edge; Notepad and Terminal never focused since start:
        // Terminal's window is higher in the z-order than Notepad's.
        let mru = vec!["code".to_string(), "edge".to_string(), "gone".to_string()];
        let z = [Some(3), Some(0), Some(5), Some(1)];
        assert_eq!(mru_order(&keys, &mru, &z), vec![1, 0, 3, 2]);
        // No history: pure z-order, no z: Dock order.
        assert_eq!(mru_order(&keys, &[], &z), vec![1, 3, 0, 2]);
        assert_eq!(mru_order(&keys, &[], &[None, None, None, None]), vec![0, 1, 2, 3]);
    }

    #[test]
    fn fit_full_size_when_room() {
        let g = fit(6, 1920.0, 1.0);
        assert_eq!(g.n, 6);
        assert_eq!(g.icon, ICON);
        assert_eq!(g.cell, ICON + 2.0 * HL_PAD);
        assert_eq!(g.w, 2.0 * PANEL_PAD + 6.0 * g.cell);
        // Scale 1.5: everything 1.5x.
        let g = fit(6, 2880.0, 1.5);
        assert_eq!(g.icon, 144.0);
    }

    #[test]
    fn fit_shrinks_to_the_display() {
        let avail = 1920.0 - 2.0 * EDGE;
        let g = fit(20, avail, 1.0);
        assert_eq!(g.n, 20);
        assert!(g.icon < ICON && g.icon >= MIN_ICON, "icon {}", g.icon);
        assert!(g.w <= avail, "{} > {}", g.w, avail);
        // Nearly full: no more than a cell's rounding wasted.
        assert!(avail - g.w < 20.0 * 2.0, "wasted {}", avail - g.w);
        // Far too many: cut at the minimum size, still inside.
        let g = fit(200, avail, 1.0);
        assert!(g.icon >= MIN_ICON && g.icon < MIN_ICON + 2.0, "icon {}", g.icon);
        assert!(g.n < 200 && g.n > 20);
        assert!(g.w <= avail);
        // One app on a tiny display still gets one cell.
        let g = fit(1, 50.0, 1.0);
        assert_eq!(g.n, 1);
    }

    fn opened(wins: Vec<usize>) -> Machine {
        let mut m = Machine::default();
        assert!(m.open(wins, false));
        m
    }

    #[test]
    fn quick_tap_switches_to_the_previous_app_without_showing() {
        let mut m = opened(vec![1, 1, 1]);
        assert_eq!(m.phase, Phase::Pending);
        assert_eq!(m.key(Key::ModUp), Out::Activate { sel: 1, win: None });
        assert_eq!(m.phase, Phase::Closed);
        // Nothing after closing.
        assert_eq!(m.key(Key::Timer), Out::Nothing);
    }

    #[test]
    fn hold_shows_after_the_delay_then_tab_moves() {
        let mut m = opened(vec![1, 2, 1, 1]);
        assert_eq!(m.key(Key::Timer), Out::Show);
        assert_eq!(m.key(Key::Timer), Out::Nothing);
        assert_eq!(m.key(Key::Next), Out::Redraw);
        assert_eq!(m.key(Key::Next), Out::Redraw);
        assert_eq!(m.sel, 3);
        assert_eq!(m.key(Key::Next), Out::Redraw); // wraps
        assert_eq!(m.sel, 0);
        assert_eq!(m.key(Key::Prev), Out::Redraw);
        assert_eq!(m.sel, 3);
        assert_eq!(m.key(Key::First), Out::Redraw);
        assert_eq!(m.key(Key::ModUp), Out::Activate { sel: 0, win: None });
    }

    #[test]
    fn second_tab_before_the_delay_shows_at_once() {
        let mut m = opened(vec![1, 1, 1]);
        assert_eq!(m.key(Key::Next), Out::Show);
        assert_eq!(m.sel, 2);
        assert_eq!(m.key(Key::Timer), Out::Nothing);
        assert_eq!(m.key(Key::ModUp), Out::Activate { sel: 2, win: None });
    }

    #[test]
    fn reverse_starts_on_the_last_app() {
        let mut m = Machine::default();
        m.open(vec![1, 1, 1, 1], true);
        assert_eq!(m.sel, 3);
        assert_eq!(m.key(Key::ModUp), Out::Activate { sel: 3, win: None });
    }

    #[test]
    fn one_app_and_none() {
        let mut m = opened(vec![3]);
        assert_eq!(m.sel, 0);
        assert_eq!(m.key(Key::Timer), Out::Show);
        assert_eq!(m.key(Key::Next), Out::Nothing);
        assert_eq!(m.key(Key::ModUp), Out::Activate { sel: 0, win: None });
        let mut m = Machine::default();
        assert!(!m.open(Vec::new(), false));
        assert_eq!(m.key(Key::ModUp), Out::Nothing);
    }

    #[test]
    fn escape_and_focus_loss_cancel() {
        let mut m = opened(vec![1, 1]);
        m.key(Key::Timer);
        assert_eq!(m.key(Key::Cancel), Out::Cancel);
        assert_eq!(m.key(Key::ModUp), Out::Nothing);
        let mut m = opened(vec![1, 1]);
        assert_eq!(m.key(Key::Lost), Out::Cancel);
    }

    #[test]
    fn windows_key_cycles_the_selected_apps_windows() {
        let mut m = opened(vec![1, 3, 1]);
        // Before the delay: shows at once, the second window picked.
        assert_eq!(m.key(Key::Windows), Out::Show);
        assert_eq!(m.win, Some(1));
        assert_eq!(m.key(Key::Windows), Out::Redraw);
        assert_eq!(m.key(Key::Windows), Out::Redraw);
        assert_eq!(m.win, Some(0)); // wraps to the front window
        // Moving to another app forgets the window.
        assert_eq!(m.key(Key::Next), Out::Redraw);
        assert_eq!(m.win, None);
        // An app with one window: nothing to cycle.
        assert_eq!(m.key(Key::Windows), Out::Nothing);
        m.key(Key::Prev);
        m.key(Key::Windows);
        assert_eq!(m.key(Key::ModUp), Out::Activate { sel: 1, win: Some(1) });
    }

    #[test]
    fn quit_and_hide_keep_it_open() {
        let mut m = opened(vec![1, 1, 1]);
        m.key(Key::Timer);
        m.key(Key::Next); // sel 2
        assert_eq!(m.key(Key::Hide), Out::Hide(2));
        assert_eq!(m.phase, Phase::Shown);
        assert_eq!(m.key(Key::Quit), Out::Quit(2));
        assert!(m.remove(2));
        assert_eq!(m.sel, 1);
        assert_eq!(m.n(), 2);
        assert!(m.remove(0));
        assert_eq!(m.sel, 0);
        assert!(!m.remove(0));
        assert_eq!(m.phase, Phase::Closed);
    }
}
