//! Lists that scroll inside a panel (Wi‑Fi networks, Bluetooth devices, notifications): a clipped
//! area that ends in a partly visible row, moved by the wheel and by the focus ring, with a thin
//! overlay scroll bar that shows while it moves (macOS).
//!
//! A list puts its rows between `list_begin` and `list_end`; the rest follows from that. The rows
//! stay ordinary elements at the place they are drawn, between two markers (`El::List` ..
//! `El::ListEnd`): drawing clips them, hit-tests leave out what is clipped.

use super::*;

/// The lists that can scroll (each keeps its own place while the panel is open).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum List {
    Nets,
    Devices,
    Nearby,
    Apps,
    Outs,
    /// The Notification Center: cards of any height, as many as the display has room for
    /// (`list_end_px`), fading out at the ends it goes on past.
    Notes,
}

/// Most rows each list shows whole; with more than that it scrolls.
const ROWS: [usize; 6] = [8, 8, 6, 5, 8, usize::MAX];
/// On a display too short for that, lists give way down to this many rows.
const MIN_ROWS: usize = 4;
/// Wheel distance per notch (DIP), as in the menus.
const NOTCH: f32 = 72.0;
/// The scroll bar stays this long after the last move, then fades.
const BAR_MS: u64 = 900;
const BAR_FADE_MS: u64 = 250;
/// Room kept around a row brought into view (DIP): the focus ring, a hint of the next row.
const INTO_VIEW: f32 = 8.0;
/// The same for a sheet's buttons: its card ends that much below them.
const SHEET_INTO_VIEW: f32 = 20.0;
/// Between the cut row and what follows the list (DIP).
const AFTER: f32 = 4.0;
/// How far in the notifications fade at an end that goes on (DIP).
const EDGE: f32 = 16.0;

/// One scrolling list as laid out (px, panel coordinates).
#[derive(Clone, Copy)]
pub(super) struct Area {
    list: List,
    pub view: D2D_RECT_F,
    /// Height of all its rows.
    content: f32,
    off: f32,
}

impl Area {
    fn max(&self) -> f32 {
        (self.content - (self.view.bottom - self.view.top)).max(0.0)
    }
}

/// Scroll state of the panel's lists.
pub(super) struct Lists {
    /// Where each list is (DIP from its first row).
    off: [f32; ROWS.len()],
    /// Whole rows each may show on this display (`trim_lists`).
    rows: [usize; ROWS.len()],
    /// What this layout has: (list, rows, row height).
    laid: Vec<(List, usize, f32)>,
    /// The list that moved last, and when: its scroll bar shows.
    moved: Option<(List, Instant)>,
    /// The device sheet the last layout had: one that opens scrolls into view.
    sheet: Option<(String, BtSheet)>,
}

impl Default for Lists {
    fn default() -> Self {
        Lists { off: [0.0; ROWS.len()], rows: ROWS, laid: Vec::new(), moved: None, sheet: None }
    }
}

impl Lists {
    /// Before a layout starts over for a panel of this size.
    pub fn untrim(&mut self) {
        self.rows = ROWS;
    }

    pub fn clear_laid(&mut self) {
        self.laid.clear();
    }

    /// Where list `k` is (DIP).
    pub fn offset(&self, k: usize) -> f32 {
        self.off[k]
    }

    pub fn set_offset(&mut self, k: usize, off: f32) {
        self.off[k] = off;
    }
}

/// Rows a list of `n` shows when `most` fit whole: None = all of them, else it scrolls and the
/// last one is cut in half, so it is plain that there are more.
fn shown(n: usize, most: usize) -> Option<f32> {
    (n > most).then_some(most as f32 - 0.5)
}

/// `most` for a list of `n` rows that has to give up `over` rows (fractions count). None = it
/// can't show fewer.
fn fewer(n: usize, most: usize, over: f32) -> Option<usize> {
    let now = shown(n, most).unwrap_or(n as f32);
    let want = ((now - over + 0.5).floor().max(0.0) as usize).max(MIN_ROWS);
    (want < n.min(most)).then_some(want)
}

/// The offset that shows `a..b` (px in the list) in a view `h` high, moving as little as possible.
fn into_view(off: f32, h: f32, content: f32, (a, b): (f32, f32), pad: f32) -> f32 {
    let o = if a - pad < off {
        a - pad
    } else if b + pad > off + h {
        // (Something taller than the view shows its top.)
        (b + pad - h).min(a - pad)
    } else {
        off
    };
    o.clamp(0.0, (content - h).max(0.0))
}

/// Scroll bar thumb in a track `track` long, for a view `h` high: (start, length).
fn thumb(track: f32, h: f32, content: f32, off: f32, min: f32) -> (f32, f32) {
    let len = (track * h / content.max(1.0)).clamp(min.min(track), track);
    let max = content - h;
    ((track - len) * if max > 0.0 { (off / max).clamp(0.0, 1.0) } else { 0.0 }, len)
}

/// Opacity of the scroll bar `ms` after the last move.
fn bar_alpha(ms: u64) -> f32 {
    1.0 - (ms.saturating_sub(BAR_MS) as f32 / BAR_FADE_MS as f32).min(1.0)
}

/// The element under (x, y), topmost first; a list's rows only where they show.
pub(super) fn hit(els: &[El], x: f32, y: f32) -> Option<u32> {
    let mut view = None;
    let mut over = None;
    for e in els {
        match e {
            El::List(a) => view = Some(a.view),
            El::ListEnd => view = None,
            _ if view.is_none_or(|v| wg::inside(&v, x, y)) => over = e.hit(x, y).or(over),
            _ => {}
        }
    }
    over
}

/// Actionable element `id`: its rect and, in a list, the list's view.
pub(super) fn find(els: &[El], id: u32) -> Option<(D2D_RECT_F, Option<D2D_RECT_F>)> {
    let mut view = None;
    for e in els {
        match e {
            El::List(a) => view = Some(a.view),
            El::ListEnd => view = None,
            _ => {
                if let Some((r, _)) = e.rect_id().filter(|(_, i)| *i == id) {
                    return Some((r, view));
                }
            }
        }
    }
    None
}

impl Panel {
    /// The rows of `list` follow. Returns the slot `list_end` wants.
    pub(super) fn list_begin(&mut self, list: List) -> usize {
        self.els.push(El::List(Area { list, view: rf(0.0, 0.0, 0.0, 0.0), content: 0.0, off: 0.0 }));
        self.els.len() - 1
    }

    /// All `n` rows are laid out, from `top` to `bottom` (`row` px each; a sheet open in one adds
    /// to that). Too many: they scroll. Returns where the panel goes on.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn list_end(&mut self, slot: usize, w: f32, top: f32, bottom: f32, n: usize, row: f32) -> f32 {
        let Some(El::List(a)) = self.els.get(slot) else { return bottom };
        let (list, s) = (a.list, self.s);
        self.lists.laid.push((list, n, row));
        let Some(rows) = shown(n, self.lists.rows[list as usize]) else {
            self.els.remove(slot);
            return bottom;
        };
        let content = bottom - top;
        let end = top + content - (n as f32 - rows) * row;
        let mut a = Area { list, view: rf(0.0, top, w * s, end), content, off: 0.0 };
        a.off = (self.lists.off[list as usize] * s).clamp(0.0, a.max());
        for e in &mut self.els[slot + 1..] {
            e.shift(-a.off);
        }
        self.els[slot] = El::List(a);
        self.els.push(El::ListEnd);
        end + AFTER * s
    }

    /// The same for a list measured in pixels: `content` px of anything from `top` on, in at most
    /// `room` px.
    pub(super) fn list_end_px(&mut self, slot: usize, w: f32, top: f32, content: f32, room: f32) -> f32 {
        let Some(El::List(a)) = self.els.get(slot) else { return top + content };
        let list = a.list;
        if content <= room + 0.5 {
            self.els.remove(slot);
            return top + content;
        }
        let mut a = Area { list, view: rf(0.0, top, w * self.s, top + room), content, off: 0.0 };
        a.off = (self.lists.off[list as usize] * self.s).clamp(0.0, a.max());
        for e in &mut self.els[slot + 1..] {
            e.shift(-a.off);
        }
        self.els[slot] = El::List(a);
        self.els.push(El::ListEnd);
        top + room
    }

    /// Scroll the panel's list by `views` of what it shows (Page keys; ±MAX = to its ends).
    pub(super) fn list_page(&mut self, g: &Gfx, pal: &Palette, views: f32) {
        let at = self.els.iter().enumerate().find_map(|(i, e)| if let El::List(a) = e { Some((i, *a)) } else { None });
        let Some((slot, a)) = at else { return };
        self.nc.stop_glide();
        self.list_to(slot, (a.off + views * (a.view.bottom - a.view.top)).clamp(0.0, a.max()));
        self.list_moved(slot);
        self.render(g, pal);
    }

    /// Clip to the list `a`. true = with a layer (its rows fade at the ends it goes on past;
    /// `PopLayer` ends it), false = an axis-aligned clip.
    pub(super) unsafe fn list_clip(&self, rt: &ID2D1RenderTarget, a: &Area) -> bool {
        let h = a.view.bottom - a.view.top;
        let e = EDGE * self.s;
        if a.list == List::Notes && h > 3.0 * e {
            // As much as there is to see past that end, so nothing is faint at rest there.
            let clear = |past: f32| 1.0 - (past / e).clamp(0.0, 1.0);
            let ink = |k: f32| col(0.0, 0.0, 0.0, k);
            let stops = [(0.0, ink(clear(a.off))), (e / h, ink(1.0)), (1.0 - e / h, ink(1.0)), (1.0, ink(clear(a.max() - a.off)))];
            if let Some(b) = linear(rt, pt(0.0, a.view.top), pt(0.0, a.view.bottom), &stops).and_then(|b| b.cast::<ID2D1Brush>().ok()) {
                let p = D2D1_LAYER_PARAMETERS {
                    contentBounds: a.view,
                    geometricMask: std::mem::ManuallyDrop::new(None),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_ALIASED,
                    maskTransform: Matrix3x2::identity(),
                    opacity: 1.0,
                    opacityBrush: std::mem::ManuallyDrop::new(Some(b)),
                    layerOptions: D2D1_LAYER_OPTIONS_NONE,
                };
                rt.PushLayer(&p, None);
                // The parameters hold a reference to the brush: release it.
                let _ = std::mem::ManuallyDrop::into_inner(p.opacityBrush);
                return true;
            }
        }
        rt.PushAxisAlignedClip(&a.view, D2D1_ANTIALIAS_MODE_ALIASED);
        false
    }

    /// The panel is `over` px too tall for its display: its longest list shows fewer rows.
    /// false = none can (the caller lays out again otherwise).
    pub(super) fn trim_lists(&mut self, over: f32) -> bool {
        let rows = &self.lists.rows;
        let most = |l: &(List, usize, f32)| l.1.min(rows[l.0 as usize]);
        let Some(&(list, n, row)) = self.lists.laid.iter().max_by_key(|l| most(l)) else { return false };
        match fewer(n, rows[list as usize], over / row) {
            Some(k) => {
                self.lists.rows[list as usize] = k;
                true
            }
            None => false,
        }
    }

    /// Scroll the list that starts at `slot` to `off` px. true = it moved.
    fn list_to(&mut self, slot: usize, off: f32) -> bool {
        let Some(El::List(a)) = self.els.get_mut(slot) else { return false };
        let d = a.off - off;
        if d.abs() < 0.05 {
            return false;
        }
        a.off = off;
        self.lists.off[a.list as usize] = off / self.s;
        for e in self.els[slot + 1..].iter_mut().take_while(|e| !matches!(e, El::ListEnd)) {
            e.shift(d);
        }
        // Opening panels draw their content once and scale that.
        self.bloom_bmp = None;
        true
    }

    /// Bring element `id` into view, with `pad` DIP around it, if it is in a list: the list's slot,
    /// and whether it moved.
    fn list_show(&mut self, id: u32, pad: f32) -> Option<(usize, bool)> {
        let (mut at, mut found) = (None, None);
        for (i, e) in self.els.iter().enumerate() {
            match e {
                El::List(a) => at = Some((i, *a)),
                El::ListEnd => at = None,
                _ => {
                    if let (Some((i, a)), Some((r, _))) = (at, e.rect_id().filter(|(_, k)| *k == id)) {
                        found = Some((i, a, r));
                        break;
                    }
                }
            }
        }
        let (slot, a, r) = found?;
        self.nc.stop_glide();
        let start = a.view.top - a.off;
        let off = into_view(a.off, a.view.bottom - a.view.top, a.content, (r.top - start, r.bottom - start), pad * self.s);
        Some((slot, self.list_to(slot, off)))
    }

    /// The focus ring moved to `id`: its list follows.
    pub(super) fn list_follow_focus(&mut self, id: u32) {
        if let Some((slot, true)) = self.list_show(id, INTO_VIEW) {
            self.list_moved(slot);
        }
    }

    /// A device's sheet opened in this layout: it scrolls into view.
    pub(super) fn list_follow_sheet(&mut self) {
        if self.lists.sheet != self.bt_sheet {
            self.lists.sheet = self.bt_sheet.clone();
            let _ = self.list_show(A_BTS_FORGET_OK, SHEET_INTO_VIEW).or_else(|| self.list_show(A_BTS_FORGET, SHEET_INTO_VIEW));
        }
    }

    /// The wheel over a list. false = no list there.
    pub(super) fn list_wheel(&mut self, g: &Gfx, pal: &Palette, at: (f32, f32), notches: f32) -> bool {
        // An open row menu belongs to the row it was opened on.
        if self.wfx.menu_open() {
            return false;
        }
        let over = self.els.iter().enumerate().find_map(|(i, e)| match e {
            El::List(a) if wg::inside(&a.view, at.0, at.1) => Some((i, *a)),
            _ => None,
        });
        let Some((slot, a)) = over else { return false };
        self.nc.stop_glide();
        self.list_to(slot, (a.off - notches * NOTCH * self.s).clamp(0.0, a.max()));
        self.list_moved(slot);
        // The rows moved under a pointer that didn't.
        self.hover = hit(&self.els, at.0, at.1);
        self.render(g, pal);
        true
    }

    /// Show the scroll bar, for a while.
    fn list_moved(&mut self, slot: usize) {
        let Some(El::List(a)) = self.els.get(slot) else { return };
        self.lists.moved = Some((a.list, Instant::now()));
        if !self.offscreen {
            unsafe {
                SetTimer(Some(self.fg), SCROLL_TIMER, BAR_MS as u32 + 30, Some(post_async));
            }
        }
    }

    /// `SCROLL_TIMER` came back (through `on_async`): the scroll bar goes. true = draw again.
    pub(super) fn list_bar_tick(&mut self) -> bool {
        if self.lists.moved.is_none_or(|(_, t)| (t.elapsed().as_millis() as u64) < BAR_MS) {
            return false;
        }
        if crate::ui::appearance::reduce_motion() {
            self.lists.moved = None;
            return true;
        }
        self.anim_kick = true;
        false
    }

    /// One frame of the scroll bar's fade. true = draw it (and come back).
    pub(super) fn list_bar_step(&mut self) -> bool {
        let Some((_, t)) = self.lists.moved else { return false };
        let ms = t.elapsed().as_millis() as u64;
        if ms >= BAR_MS + BAR_FADE_MS {
            self.lists.moved = None;
        }
        ms >= BAR_MS
    }

    /// The scroll bar of `a`, over its rows.
    pub(super) unsafe fn draw_list_bar(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, a: &Area) {
        let Some((_, t)) = self.lists.moved.filter(|(l, _)| *l == a.list) else { return };
        let k = bar_alpha(t.elapsed().as_millis() as u64);
        if k <= 0.0 {
            return;
        }
        let (s, v) = (self.s, a.view);
        let inset = 2.0 * s;
        let h = v.bottom - v.top;
        let (pos, len) = thumb((h - 2.0 * inset).max(0.0), h, a.content, a.off, 24.0 * s);
        let y = v.top + inset + pos;
        brush.SetColor(&with_a(pal.text, 0.35 * k));
        rt.FillRoundedRectangle(&rr(v.right - 7.0 * s, y, v.right - 3.0 * s, y + len, 2.0 * s), brush);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_list_ends_in_half_a_row() {
        assert_eq!(shown(8, 8), None);
        assert_eq!(shown(9, 8), Some(7.5));
        assert_eq!(shown(0, 8), None);
    }

    #[test]
    fn lists_give_way_to_a_short_display() {
        // Every step shows fewer rows, and it ends.
        assert_eq!(fewer(20, 8, 2.0), Some(6));
        assert_eq!(fewer(20, 8, 0.2), Some(7));
        assert_eq!(fewer(7, 8, 1.0), Some(6));
        assert_eq!(fewer(20, 8, 50.0), Some(MIN_ROWS));
        assert_eq!(fewer(20, MIN_ROWS, 1.0), None);
        assert_eq!(fewer(3, 8, 1.0), None);
        for n in 0..30 {
            for over in [0.01, 0.5, 1.0, 3.3] {
                let (mut most, mut steps) = (8, 0);
                while let Some(k) = fewer(n, most, over) {
                    assert!(k < most.min(n));
                    most = k;
                    steps += 1;
                }
                assert!(steps <= 8);
            }
        }
    }

    #[test]
    fn a_focused_row_comes_into_view() {
        // View 100 of 400.
        assert_eq!(into_view(0.0, 100.0, 400.0, (10.0, 40.0), 5.0), 0.0);
        assert_eq!(into_view(50.0, 100.0, 400.0, (60.0, 90.0), 5.0), 50.0);
        assert_eq!(into_view(0.0, 100.0, 400.0, (120.0, 150.0), 5.0), 55.0);
        assert_eq!(into_view(200.0, 100.0, 400.0, (120.0, 150.0), 5.0), 115.0);
        // The ends: never past them.
        assert_eq!(into_view(90.0, 100.0, 400.0, (0.0, 30.0), 5.0), 0.0);
        assert_eq!(into_view(0.0, 100.0, 400.0, (370.0, 400.0), 5.0), 300.0);
        // Taller than the view: its top.
        assert_eq!(into_view(0.0, 100.0, 400.0, (100.0, 260.0), 5.0), 95.0);
    }

    #[test]
    fn the_thumb_stays_in_its_track() {
        let (p, l) = thumb(100.0, 100.0, 400.0, 0.0, 20.0);
        assert_eq!((p, l), (0.0, 25.0));
        let (p, l) = thumb(90.0, 100.0, 400.0, 300.0, 20.0);
        assert_eq!((l, p + l), (22.5, 90.0));
        let (p, l) = thumb(100.0, 100.0, 10_000.0, 9_900.0, 20.0);
        assert_eq!((l, p + l), (20.0, 100.0));
    }

    #[test]
    fn the_bar_fades_once_the_list_rests() {
        assert_eq!(bar_alpha(0), 1.0);
        assert_eq!(bar_alpha(BAR_MS), 1.0);
        assert!(bar_alpha(BAR_MS + BAR_FADE_MS / 2) < 0.6);
        assert_eq!(bar_alpha(BAR_MS + BAR_FADE_MS * 4), 0.0);
    }
}

/// With a real panel, which only developer builds can make off screen.
#[cfg(all(test, aroot_dev))]
mod panel_tests {
    use super::*;

    fn nets(n: usize) -> Vec<WifiNet> {
        (0..n).map(|i| WifiNet { ssid: format!("Network {i:02}"), profile: format!("p{i:02}"), signal: 90 - (i as u32 * 2).min(80), ..Default::default() }).collect()
    }

    fn wifi_panel(g: &Gfx, pal: &Palette, n: usize, bottom: i32) -> Panel {
        let mut p = Panel::offscreen(g, true).unwrap();
        p.kind = Some(PanelKind::Wifi);
        p.mon = RECT { left: 0, top: 0, right: 1920, bottom };
        (p.anchor, p.top) = ((1700, 1730), 30);
        p.wifi = WifiState { present: true, radio_on: true, nets: nets(n), ..Default::default() };
        p.wifi_loaded = true;
        p.relayout(g, pal);
        p
    }

    fn area(p: &Panel) -> Option<Area> {
        p.els.iter().find_map(|e| if let El::List(a) = e { Some(*a) } else { None })
    }

    #[test]
    fn every_network_can_be_reached() {
        let g = Gfx::new().unwrap();
        let pal = Palette::new(true, 0.5, crate::config::Accent::Blue);
        assert!(area(&wifi_panel(&g, &pal, 8, 1080)).is_none(), "eight fit");
        let mut p = wifi_panel(&g, &pal, 30, 1080);
        assert_eq!(p.net_rows.len(), 30);
        let a = area(&p).unwrap();
        assert!((a.view.bottom - a.view.top - 7.5 * 34.0).abs() < 0.5);
        // A clipped row isn't there for the pointer ("Other…" below the list is).
        let last = find(&p.els, A_NET + 29).unwrap().0;
        assert_ne!(hit(&p.els, 100.0, (last.top + last.bottom) / 2.0), Some(A_NET + 29));
        let other = find(&p.els, A_WIN_NETS).unwrap().0;
        assert_eq!(hit(&p.els, 100.0, (other.top + other.bottom) / 2.0), Some(A_WIN_NETS));
        // Focus on the last one: the list goes to its end, and stays there over a refresh.
        p.list_follow_focus(A_NET + 29);
        let r = find(&p.els, A_NET + 29).unwrap().0;
        assert!((r.bottom - a.view.bottom).abs() < 0.5);
        assert_eq!(hit(&p.els, 100.0, (r.top + r.bottom) / 2.0), Some(A_NET + 29));
        p.relayout(&g, &pal);
        assert!((find(&p.els, A_NET + 29).unwrap().0.top - r.top).abs() < 0.5);
        // The wheel takes it back up; past the ends nothing moves.
        assert!(p.list_wheel(&g, &pal, (100.0, a.view.top + 5.0), 200.0));
        assert_eq!(area(&p).unwrap().off, 0.0);
        assert!(!p.list_wheel(&g, &pal, (100.0, other.top + 5.0), 1.0));
        // A shorter list later: no gap below its last row.
        p.list_follow_focus(A_NET + 29);
        p.wifi.nets = nets(12);
        p.relayout(&g, &pal);
        let r = find(&p.els, A_NET + 11).unwrap().0;
        assert!((r.bottom - area(&p).unwrap().view.bottom).abs() < 0.5);
    }

    #[test]
    fn a_short_display_shows_fewer_rows() {
        let g = Gfx::new().unwrap();
        let pal = Palette::new(true, 0.5, crate::config::Accent::Blue);
        let p = wifi_panel(&g, &pal, 30, 380);
        assert!(p.h <= (380 - 30) as f32, "{}", p.h);
        assert!(area(&p).unwrap().max() > 0.0);
    }

    #[test]
    fn a_device_sheet_scrolls_into_view() {
        let g = Gfx::new().unwrap();
        let pal = Palette::new(true, 0.5, crate::config::Accent::Blue);
        let mut p = Panel::offscreen(&g, true).unwrap();
        (p.kind, p.view) = (Some(PanelKind::Control), CcView::Bluetooth);
        p.mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        (p.bt, p.bt_loaded, p.bt_list_ok) = (Some(true), true, Some(true));
        p.bt_devs = (0..15).map(|i| BtDev { id: format!("d{i}"), name: format!("Device {i}"), kind: BtKind::Other, connected: false, audio: false }).collect();
        p.relayout(&g, &pal);
        let v = area(&p).unwrap().view;
        p.bt_sheet = Some(("d7".into(), BtSheet::Forget));
        p.relayout(&g, &pal);
        let a = area(&p).unwrap();
        assert!(a.view.bottom > v.bottom, "the sheet's height comes on top");
        let b = find(&p.els, A_BTS_FORGET_OK).unwrap().0;
        assert!(b.top >= a.view.top && b.bottom <= a.view.bottom);
    }
}
