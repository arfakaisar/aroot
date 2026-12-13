//! The drawing: field, panel (results, categories, the Applications grid, the action list),
//! the answer card, the glide and the fades (no window: also used off-screen).

use super::*;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};

/// The empty field's categories: filter, glyph, shortcut.
pub(super) const CATEGORIES: [(Filter, char, &str); 4] =
    [(Filter::Apps, '\u{ECA5}', "Ctrl+1"), (Filter::Files, '\u{E8B7}', "Ctrl+2"), (Filter::Actions, '\u{E945}', "Ctrl+3"), (Filter::Clipboard, '\u{E77F}', "Ctrl+4")];

/// The "Ask …" row's glyph and tile colour.
pub(super) const ASK_GLYPH: char = '\u{E8F2}';
const ASK_TILE: (u8, u8, u8) = (175, 82, 222);

impl Row {
    pub(super) fn new(line: Line, top: f32, bottom: f32, left: f32, right: f32) -> Row {
        Row { line, top, bottom, left, right, fit: Default::default(), more: OnceCell::new() }
    }
}

impl Card {
    pub(super) fn new(id: u64, query: &str) -> Card {
        Card {
            id,
            query: query.to_string(),
            status: String::new(),
            swap: None,
            body: String::new(),
            done: false,
            w: 0.0,
            h: 0.0,
            from: (0.0, 0.0),
            to: (0.0, 0.0),
            t0: None,
            scroll: 0.0,
            lay: RefCell::new(None),
        }
    }

    /// The springs or the status swap still move.
    pub(super) fn moving(&self) -> bool {
        self.t0.is_some() || self.swap.is_some()
    }
}

/// The field's palette: dark in light mode too (macOS 27); a contrast theme keeps its colours.
pub(super) fn field_palette(pal: &Palette) -> Palette {
    if pal.hc || pal.dark {
        return *pal;
    }
    let mut f = Palette::new(true, 0.25, crate::config::Accent::Auto);
    f.accent = pal.accent;
    if pal.opaque.is_some() && f.opaque.is_none() {
        f.opaque = Some(col(0.15, 0.15, 0.16, 1.0));
    }
    f
}

/// Text drawn soft (the status swap): copies on a small circle whose stacked alpha equals `a`
/// where they all overlap. `r` = blur radius in pixels (0 = sharp).
#[allow(clippy::too_many_arguments)]
unsafe fn blur_text(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, text: &[u16], fmt: &IDWriteTextFormat, r: D2D_RECT_F, c: D2D1_COLOR_F, a: f32, radius: f32) {
    let target: f32 = (c.a * a).clamp(0.0, 1.0);
    if target <= 0.002 {
        return;
    }
    if radius < 0.3 {
        brush.SetColor(&with_a(c, target));
        rt.DrawText(text, fmt, &r, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        return;
    }
    let n = 8;
    let q = 1.0 - (1.0 - target).powf(1.0 / n as f32);
    brush.SetColor(&with_a(c, q));
    for k in 0..n {
        let ang = k as f32 * std::f32::consts::TAU / n as f32;
        let (dx, dy) = (radius * ang.cos(), radius * ang.sin());
        rt.DrawText(text, fmt, &rf(r.left + dx, r.top + dy, r.right + dx, r.bottom + dy), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
    }
}

impl View {
    pub(super) fn new(pal: Palette, s: f32) -> Result<View> {
        let gfx = crate::ui::dialog::shared_gfx()?;
        let surf = Surface::new(&gfx, 1, 1)?;
        let f = gfx.text_format(13.0, DWRITE_FONT_WEIGHT_NORMAL)?;
        let mut v = View {
            pal,
            fpal: field_palette(&pal),
            s: 0.0,
            surf,
            f_field: f.clone(),
            f_name: f.clone(),
            f_sub: f.clone(),
            f_header: f.clone(),
            f_hint: f.clone(),
            f_chip: f.clone(),
            f_glyph: f.clone(),
            f_tile: f.clone(),
            f_small_glyph: f.clone(),
            f_cell: f.clone(),
            f_body: f.clone(),
            f_status: f,
            gfx,
            text: String::new(),
            sel: (0, 0),
            caret: 0,
            caret_on: true,
            focused: true,
            field_lay: std::cell::RefCell::new(None),
            scroll_x: 0.0,
            filter: Filter::All,
            grid: false,
            ask_label: None,
            rows: Vec::new(),
            content_h: 0.0,
            scroll: 0.0,
            selected: None,
            acts: None,
            slide: None,
            glide: None,
            fresh: HashMap::new(),
            fresh_t0: None,
            bitmaps: HashMap::new(),
            card: None,
            w: 0.0,
            h: 0.0,
            margin: 0.0,
        };
        v.set_scale(s)?;
        Ok(v)
    }

    pub(super) fn set_palette(&mut self, pal: Palette) {
        self.pal = pal;
        self.fpal = field_palette(&pal);
    }

    pub(super) fn set_scale(&mut self, s: f32) -> Result<()> {
        if (s - self.s).abs() < 0.001 {
            return Ok(());
        }
        let g = &self.gfx;
        self.field_lay.replace(None);
        self.f_field = g.text_format_scaled(22.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_name = g.text_format_scaled(14.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_sub = g.text_format_scaled(12.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_header = g.text_format_scaled(12.0 * s, s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        self.f_hint = g.text_format_scaled(12.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_chip = g.text_format_scaled(14.0 * s, s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        self.f_cell = g.text_format_scaled(12.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_body = g.text_format_scaled(14.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_status = g.text_format_scaled(14.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_glyph = g.icon_format((22.0 * s).round())?;
        self.f_tile = g.icon_format((22.0 * s).round())?;
        self.f_small_glyph = g.icon_format((16.0 * s).round())?;
        unsafe {
            let _ = self.f_hint.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
            let _ = self.f_cell.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = self.f_body.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            let _ = self.f_body.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
        }
        self.s = s;
        self.margin = (SHADOW * s).ceil();
        self.set_width();
        self.bitmaps.clear();
        for r in &mut self.rows {
            r.fit = Default::default();
        }
        if let Some(c) = &self.card {
            c.lay.replace(None);
        }
        Ok(())
    }

    // ------------------------------------------------------------ geometry (pixels)

    /// Icon size for the rows on screen (grid cells are bigger).
    pub(super) fn icon_px(&self) -> i32 {
        ((if self.grid { GRID_ICON } else { ICON }) * self.s).round() as i32
    }

    /// The bitmap cache key: the same source can be loaded at the row and the grid size.
    pub(super) fn icon_key(src: &str, px: i32) -> String {
        format!("{px}|{src}")
    }

    pub(super) fn field_h(&self) -> f32 {
        (FIELD_H * self.s).round()
    }

    pub(super) fn field_w(&self) -> f32 {
        (FIELD_W * self.s).round()
    }

    pub(super) fn gap(&self) -> f32 {
        (GAP * self.s).round()
    }

    pub(super) fn panel_w(&self) -> f32 {
        if self.grid {
            ((GRID_COLS as f32 * CELL_W + 2.0 * GRID_PAD) * self.s).round()
        } else {
            self.field_w()
        }
    }

    /// Content width: the wider of the field and the panel.
    pub(super) fn set_width(&mut self) {
        self.w = self.field_w().max(self.panel_w());
    }

    /// Field left edge (surface x).
    pub(super) fn field_x(&self) -> f32 {
        self.margin + ((self.w - self.field_w()) / 2.0).round()
    }

    /// Panel left edge (surface x).
    pub(super) fn panel_x(&self) -> f32 {
        self.margin + ((self.w - self.panel_w()) / 2.0).round()
    }

    /// Panel top, from the content top.
    pub(super) fn panel_top(&self) -> f32 {
        self.field_h() + self.gap()
    }

    /// What sits under the field now: the answer card or the panel (its height, 0 = nothing).
    pub(super) fn under_h(&self) -> f32 {
        match &self.card {
            Some(c) => c.h,
            None => self.h,
        }
    }

    /// Content height for a given height under the field.
    pub(super) fn total_h(&self, under: f32) -> f32 {
        if under > 0.5 {
            self.panel_top() + under
        } else {
            self.field_h()
        }
    }

    /// The answer card's rect (surface pixels) at its current size.
    pub(super) fn card_rect(&self) -> Option<D2D_RECT_F> {
        let c = self.card.as_ref()?;
        let cx = self.field_x() + self.field_w() / 2.0;
        let top = self.margin + self.panel_top();
        Some(rf((cx - c.w / 2.0).round(), top, (cx + c.w / 2.0).round(), top + c.h.round()))
    }

    // ------------------------------------------------------------ rows

    /// Lay out the rows: the Applications grid, the empty field's categories, or the results
    /// (with the "Ask …" row last when an asker is registered).
    pub(super) fn set_sections(&mut self, sections: Vec<Section>) {
        let s = self.s;
        self.grid = self.filter == Filter::Apps;
        self.set_width();
        let pw = self.panel_w();
        self.rows.clear();
        let mut y = 0.0;
        let q = self.text.trim().to_string();
        if self.grid {
            let mut seen = HashSet::new();
            let mut apps: Vec<Hit> = sections.into_iter().flat_map(|sec| sec.hits).filter(|h| h.kind == Kind::App && seen.insert(h.key.clone())).collect();
            if q.is_empty() {
                apps.sort_by_cached_key(|h| h.name.to_lowercase());
            }
            let (cw, ch) = ((CELL_W * s).round(), (CELL_H * s).round());
            let left0 = ((pw - GRID_COLS as f32 * cw) / 2.0).round();
            let n = apps.len();
            for (i, h) in apps.into_iter().enumerate() {
                let (c, r) = ((i % GRID_COLS) as f32, (i / GRID_COLS) as f32);
                let (l, t) = (left0 + c * cw, r * ch);
                self.rows.push(Row::new(Line::Hit(h), t, t + ch, l, l + cw));
            }
            y = n.div_ceil(GRID_COLS) as f32 * ch;
        } else if sections.is_empty() && q.is_empty() && self.filter == Filter::All {
            let ch = (CAT_H * s).round();
            for (f, _, _) in CATEGORIES {
                self.rows.push(Row::new(Line::Category(f), y, y + ch, 0.0, pw));
                y += ch;
            }
        } else {
            let (hh, rh) = ((HEADER_H * s).round(), (ROW_H * s).round());
            for sec in sections {
                self.rows.push(Row::new(Line::Header(sec.title), y, y + hh, 0.0, pw));
                y += hh;
                for h in sec.hits {
                    self.rows.push(Row::new(Line::Hit(h), y, y + rh, 0.0, pw));
                    y += rh;
                }
            }
            if let Some(label) = self.ask_label.as_ref().filter(|_| !q.is_empty() && self.filter == Filter::All) {
                let h = Hit {
                    kind: Kind::Command,
                    name: format!("Ask {label}: {q}"),
                    sub: String::new(),
                    act: Act::Ask(q.clone()),
                    path: None,
                    copy: q.clone(),
                    complete: None,
                    icon: Icon::Glyph(ASK_GLYPH, ASK_TILE),
                    score: 0,
                    key: "ask".into(),
                };
                let top = y + if self.rows.is_empty() { 0.0 } else { (6.0 * s).round() };
                self.rows.push(Row::new(Line::Hit(h), top, top + rh, 0.0, pw));
                y = top + rh;
            }
        }
        self.content_h = y;
    }

    pub(super) fn hit(&self, i: usize) -> Option<&Hit> {
        match self.rows.get(i).map(|r| &r.line) {
            Some(Line::Hit(h)) => Some(h),
            _ => None,
        }
    }

    /// A row the selection can land on (a result or a category).
    pub(super) fn selectable(&self, i: usize) -> bool {
        matches!(self.rows.get(i).map(|r| &r.line), Some(Line::Hit(_) | Line::Category(_)))
    }

    pub(super) fn first_hit(&self) -> Option<usize> {
        (0..self.rows.len()).find(|&i| self.hit(i).is_some())
    }

    /// The "Ask …" row.
    pub(super) fn ask_row(&self) -> Option<usize> {
        (0..self.rows.len()).rev().find(|&i| matches!(self.hit(i), Some(Hit { act: Act::Ask(_), .. })))
    }

    /// Where the selection starts for new results: a question selects the "Ask …" row,
    /// otherwise the first result (the categories start unselected).
    pub(super) fn default_sel(&self) -> Option<usize> {
        if self.text.trim_end().ends_with('?') {
            if let Some(i) = self.ask_row() {
                return Some(i);
            }
        }
        self.first_hit()
    }

    pub(super) fn act_h(&self) -> f32 {
        (ACT_H * self.s).round()
    }

    /// Content height of what the list shows now (results or actions).
    pub(super) fn shown_content_h(&self) -> f32 {
        match &self.acts {
            Some((_, rows, _)) => (HEADER_H * self.s).round() + rows.len() as f32 * self.act_h(),
            None => self.content_h,
        }
    }

    /// The panel height for the current content, the list capped at `max_list` pixels (0 = no
    /// panel).
    pub(super) fn target_h(&self, max_list: f32) -> f32 {
        if self.rows.is_empty() && self.acts.is_none() {
            return 0.0;
        }
        let s = self.s;
        (PAD_T * s + self.shown_content_h().min(max_list) + PAD_B * s).round()
    }

    /// List top, from the content top.
    pub(super) fn list_top(&self) -> f32 {
        self.panel_top() + (PAD_T * self.s).round()
    }

    /// Visible list height at the current panel height.
    pub(super) fn view_h(&self) -> f32 {
        (self.h - (PAD_T * self.s).round() - (PAD_B * self.s).round()).max(0.0)
    }

    pub(super) fn max_scroll(&self) -> f32 {
        (self.shown_content_h() - self.view_h()).max(0.0)
    }

    pub(super) fn scroll_by(&mut self, d: f32) {
        self.scroll = clampf(self.scroll + d, 0.0, self.max_scroll());
    }

    /// Content x, y of the highlight's top-left now (results or actions).
    pub(super) fn sel_xy(&self) -> Option<(f32, f32)> {
        match &self.acts {
            Some((_, _, i)) => Some((0.0, (HEADER_H * self.s).round() + *i as f32 * self.act_h())),
            None => self.selected.and_then(|i| self.rows.get(i)).map(|r| (r.left, r.top)),
        }
    }

    /// Start the highlight's glide from where it is now (before the selection changes).
    pub(super) fn begin_glide(&mut self) {
        if crate::ui::appearance::reduce_motion() {
            self.glide = None;
            return;
        }
        if let Some((x, y)) = self.glide_xy().or_else(|| self.sel_xy()) {
            self.glide = Some((Instant::now(), x, y));
        }
    }

    /// Where the highlight is drawn: on its way from the glide start to the selected row.
    pub(super) fn glide_xy(&self) -> Option<(f32, f32)> {
        let (tx, ty) = self.sel_xy()?;
        match self.glide {
            Some((t0, fx, fy)) => {
                let t = t0.elapsed().as_secs_f32() / GLIDE;
                if t >= 1.0 {
                    Some((tx, ty))
                } else {
                    let e = ease_out(t);
                    Some((fx + (tx - fx) * e, fy + (ty - fy) * e))
                }
            }
            None => Some((tx, ty)),
        }
    }

    /// Scroll so the selected row (and its section header, for the first row) is in view.
    pub(super) fn reveal_selected(&mut self) {
        if self.acts.is_some() {
            return;
        }
        let Some(i) = self.selected else { return };
        let Some(r) = self.rows.get(i) else { return };
        let mut top = r.top;
        if i > 0 && matches!(self.rows[i - 1].line, Line::Header(_)) {
            top = self.rows[i - 1].top;
        }
        let vh = self.view_h();
        if top < self.scroll {
            self.scroll = top;
        } else if r.bottom > self.scroll + vh {
            self.scroll = r.bottom - vh;
        }
        self.scroll = clampf(self.scroll, 0.0, self.max_scroll());
    }

    pub(super) fn move_sel(&mut self, dir: i32) {
        self.begin_glide();
        if let Some((_, rows, i)) = &mut self.acts {
            let n = rows.len() as i32;
            if n > 0 {
                *i = (*i as i32 + dir.signum()).rem_euclid(n) as usize;
            }
            return;
        }
        let hits: Vec<usize> = (0..self.rows.len()).filter(|&i| self.selectable(i)).collect();
        if hits.is_empty() {
            return;
        }
        let pos = self.selected.and_then(|c| hits.iter().position(|&i| i == c));
        let n = hits.len() as i32;
        let next = match pos {
            None => {
                if dir > 0 {
                    0
                } else {
                    n - 1
                }
            }
            // No wrap for page moves; arrows wrap like macOS.
            Some(p) if dir.abs() > 1 => (p as i32 + dir).clamp(0, n - 1),
            Some(p) => (p as i32 + dir).rem_euclid(n),
        };
        self.selected = Some(hits[next as usize]);
        self.reveal_selected();
    }

    /// The Applications grid: arrows move in 2D (no wrap; up/down by a row).
    pub(super) fn move_grid(&mut self, dx: i32, dy: i32) {
        let n = self.rows.len() as i32;
        if n == 0 {
            return;
        }
        self.begin_glide();
        let cols = GRID_COLS as i32;
        let next = match self.selected {
            None => 0,
            Some(c) => {
                let c = c as i32;
                let to = c + dx + dy * cols;
                if dy != 0 && !(0..n).contains(&to) {
                    // Down from the last full row lands on the last cell; up from the top stays.
                    if dy > 0 && c / cols < (n - 1) / cols {
                        n - 1
                    } else {
                        c
                    }
                } else {
                    to.clamp(0, n - 1)
                }
            }
        };
        self.selected = Some(next as usize);
        self.reveal_selected();
    }

    /// Row (results) or action index under a surface point.
    pub(super) fn row_at(&self, x: f32, y: f32) -> Option<usize> {
        if self.card.is_some() {
            return None;
        }
        let m = self.margin;
        let lt = m + self.list_top();
        let (px, pw) = (self.panel_x(), self.panel_w());
        if y < lt || y > lt + self.view_h() || x < px || x >= px + pw {
            return None;
        }
        let cy = y - lt + self.scroll;
        let cx = x - px;
        if let Some((_, rows, _)) = &self.acts {
            let i = ((cy - (HEADER_H * self.s).round()) / self.act_h()).floor();
            return (i >= 0.0 && (i as usize) < rows.len()).then_some(i as usize);
        }
        self.rows.iter().position(|r| cy >= r.top && cy < r.bottom && cx >= r.left && cx < r.right).filter(|&i| self.selectable(i))
    }

    /// A surface point is on the field, the panel or the card.
    pub(super) fn inside(&self, x: f32, y: f32) -> bool {
        let m = self.margin;
        let (fx, fw, fh) = (self.field_x(), self.field_w(), self.field_h());
        if x >= fx && x < fx + fw && y >= m && y < m + fh {
            return true;
        }
        if let Some(r) = self.card_rect() {
            return x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        }
        let (px, pw, pt) = (self.panel_x(), self.panel_w(), m + self.panel_top());
        self.h > 0.5 && x >= px && x < px + pw && y >= pt && y < pt + self.h
    }

    // ------------------------------------------------------------ field

    pub(super) fn text16(&self) -> Vec<u16> {
        self.text.encode_utf16().collect()
    }

    /// A caret is drawn (and blinks): the field has the focus and nothing is selected.
    pub(super) fn caret_shown(&self) -> bool {
        self.focused && (self.text.is_empty() || self.sel.0 == self.sel.1)
    }

    pub(super) fn layout(&self) -> Option<IDWriteTextLayout> {
        let h = self.field_h();
        if let Some((t, hb, l)) = &*self.field_lay.borrow() {
            if *hb == h.to_bits() && *t == self.text {
                return Some(l.clone());
            }
        }
        let t = self.text16();
        let l = unsafe { self.gfx.dw.CreateTextLayout(&t, &self.f_field, 100_000.0, h).ok()? };
        self.field_lay.replace(Some((self.text.clone(), h.to_bits(), l.clone())));
        Some(l)
    }

    /// x of a text position inside the layout, and the line's top + height.
    pub(super) fn pos_x(layout: &IDWriteTextLayout, i: u32) -> (f32, f32, f32) {
        tf::caret_pos(layout, i)
    }

    /// Width of the filter chip in the field (0 = none), gap included.
    pub(super) fn chip_w(&self) -> f32 {
        if self.filter == Filter::All {
            return 0.0;
        }
        (self.gfx.measure(&self.f_chip, self.filter.label()) + 24.0 * self.s + 8.0 * self.s).round()
    }

    /// The chip's rect (surface pixels), when a filter is on.
    pub(super) fn chip_rect(&self) -> Option<D2D_RECT_F> {
        if self.filter == Filter::All {
            return None;
        }
        let s = self.s;
        let (m, fh) = (self.margin, self.field_h());
        let ch = (30.0 * s).round();
        let cx = (self.field_x() + TEXT_X * s).round();
        let cy = (m + (fh - ch) / 2.0).round();
        Some(rf(cx, cy, cx + self.chip_w() - 8.0 * s, cy + ch))
    }

    /// Where the field text starts (surface x).
    pub(super) fn text_x(&self) -> f32 {
        self.field_x() + TEXT_X * self.s + self.chip_w()
    }

    /// Text position under x (surface pixels).
    pub(super) fn index_at(&self, x: f32) -> u32 {
        let Some(l) = self.layout() else { return 0 };
        tf::index_at(&l, x - self.text_x() + self.scroll_x, self.field_h() / 2.0)
    }

    pub(super) fn text_w(&self) -> f32 {
        self.field_w() - (TEXT_X + TEXT_R) * self.s - self.chip_w()
    }

    /// Keep the caret inside the field.
    pub(super) fn fit_scroll(&mut self) {
        let Some(l) = self.layout() else { return };
        let (cx, _, _) = Self::pos_x(&l, self.caret);
        let mut tm = DWRITE_TEXT_METRICS::default();
        unsafe {
            let _ = l.GetMetrics(&mut tm);
        }
        let area = self.text_w() - 2.0 * self.s;
        self.scroll_x = tf::fit_scroll(cx, tm.widthIncludingTrailingWhitespace, area, self.scroll_x);
    }

    /// The inline top hit: " — Title" after the typed text, and the hit for the icon at the
    /// field's right end (None for the "Ask …" row). Only with the caret at the end of the text
    /// and nothing selected.
    pub(super) fn inline_hint(&self) -> Option<(String, Option<&Hit>)> {
        if self.text.trim().is_empty() || self.acts.is_some() || self.card.is_some() {
            return None;
        }
        let n = self.text.encode_utf16().count() as u32;
        if self.sel.0 != self.sel.1 || self.caret != n {
            return None;
        }
        let h = self.selected.and_then(|i| self.hit(i))?;
        match &h.act {
            Act::Ask(_) => Some((format!(" \u{2014} Ask {}", self.ask_label.as_deref().unwrap_or_default()), None)),
            // A calculation reads "12*7 = 84".
            _ if h.name.starts_with('=') => Some((format!(" {}", h.name), Some(h))),
            _ => Some((format!(" \u{2014} {}", h.name), Some(h))),
        }
    }

    /// The results <-> actions slide: progress towards the action list (0..1).
    pub(super) fn slide_k(&self) -> f32 {
        match self.slide {
            Some((t0, to_acts)) => {
                let e = ease_out(t0.elapsed().as_secs_f32() / SLIDE);
                if to_acts {
                    e
                } else {
                    1.0 - e
                }
            }
            None => {
                if self.acts.is_some() {
                    1.0
                } else {
                    0.0
                }
            }
        }
    }

    // ------------------------------------------------------------ answer card

    /// The card body laid out for `w` pixels, and its height.
    pub(super) fn card_body(&self, w: f32) -> Option<(IDWriteTextLayout, f32)> {
        let c = self.card.as_ref()?;
        if c.body.trim().is_empty() {
            return None;
        }
        let l = {
            let cached = c.lay.borrow();
            match &*cached {
                Some((t, wb, l)) if *t == c.body && *wb == w.to_bits() => Some(l.clone()),
                _ => None,
            }
        };
        let l = match l {
            Some(l) => l,
            None => {
                let t: Vec<u16> = c.body.encode_utf16().collect();
                let l = unsafe { self.gfx.dw.CreateTextLayout(&t, &self.f_body, w, 100_000.0).ok()? };
                c.lay.replace(Some((c.body.clone(), w.to_bits(), l.clone())));
                l
            }
        };
        let mut tm = DWRITE_TEXT_METRICS::default();
        unsafe {
            let _ = l.GetMetrics(&mut tm);
        }
        Some((l, tm.height.ceil()))
    }

    /// The card's status line (the query until the asker says something).
    pub(super) fn card_status(c: &Card) -> &str {
        if c.status.is_empty() {
            &c.query
        } else {
            &c.status
        }
    }

    /// The card's size for its content: a pill around the status while there is no body,
    /// then the field's width and the body's height (at most `max_h`).
    pub(super) fn card_target(&self, max_h: f32) -> (f32, f32) {
        let Some(c) = &self.card else { return (0.0, 0.0) };
        let s = self.s;
        let fw = self.field_w();
        let pill_h = (CARD_PILL.1 * s).round();
        let pad = CARD_PAD * s;
        match self.card_body(fw - 2.0 * pad) {
            None => {
                let tw = self.gfx.measure(&self.f_status, Self::card_status(c)) + 2.0 * pad + 18.0 * s;
                ((fw * CARD_PILL.0).max(tw).min(fw).round(), pill_h)
            }
            Some((_, bh)) => (fw, (pill_h + bh + pad).min(max_h.max(pill_h * 2.0)).min(CARD_MAX_H * s).round()),
        }
    }

    pub(super) fn card_max_scroll(&self) -> f32 {
        let Some(c) = &self.card else { return 0.0 };
        let s = self.s;
        let pad = CARD_PAD * s;
        let Some((_, bh)) = self.card_body(self.field_w() - 2.0 * pad) else { return 0.0 };
        (bh - (c.h - (CARD_PILL.1 * s).round() - pad)).max(0.0)
    }

    // ------------------------------------------------------------ render

    /// Draw into the surface (sized for the content + shadow margin by the caller). `k` scales
    /// around the content centre (open/close motion); `backdrop` paints a stand-in wallpaper
    /// (PNG checks only: on screen the blur sits behind).
    pub(super) fn render(&mut self, k: f32, backdrop: bool) {
        let s = self.s;
        let m = self.margin;
        let pal = self.pal;
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            if backdrop {
                let (a, b) = if pal.dark { (col(0.10, 0.16, 0.30, 1.0), col(0.30, 0.12, 0.26, 1.0)) } else { (col(0.62, 0.78, 0.95, 1.0), col(0.96, 0.80, 0.70, 1.0)) };
                if let Some(br) = linear(&rt, pt(0.0, 0.0), pt(self.surf.w as f32, self.surf.h as f32), &[(0.0, a), (1.0, b)]) {
                    rt.FillRectangle(&rf(0.0, 0.0, self.surf.w as f32, self.surf.h as f32), &br);
                }
                // PNG checks: the DWM face is simulated over the backdrop's middle colour.
                set_sim_backdrop(Some(col((a.r + b.r) / 2.0, (a.g + b.g) / 2.0, (a.b + b.b) / 2.0, 1.0)));
            }
            if (k - 1.0).abs() > 0.0005 {
                let th = self.total_h(self.under_h());
                rt.SetTransform(&Matrix3x2::scale_around(k, k, Vector2 { X: m + self.w / 2.0, Y: m + th / 2.0 }));
            }
            let Ok(brush) = rt.CreateSolidColorBrush(&pal.text, None) else {
                let _ = rt.EndDraw(None, None);
                return;
            };
            // The field: its own dark capsule.
            let fh = self.field_h();
            let field = rf(self.field_x(), m, self.field_x() + self.field_w(), m + fh);
            self.dark_material(&rt, field, fh / 2.0);
            self.draw_field(&rt, &brush);
            if self.card.is_some() {
                self.draw_card(&rt, &brush);
            } else if self.h > 0.5 {
                // The panel: theme glass (a touch more tint than a menu: larger glass is more opaque).
                let (px, pw, pt_) = (self.panel_x(), self.panel_w(), m + self.panel_top());
                let panel = rf(px, pt_, px + pw, pt_ + self.h);
                let tint = with_a(pal.menu_glass, (pal.menu_glass.a + 0.06).min(1.0));
                draw_glass(&self.gfx, &rt, panel, (PANEL_R * s).min(self.h / 2.0), s, &pal, tint, true);
                let lt = m + self.list_top();
                let vb = lt + self.view_h();
                rt.PushAxisAlignedClip(&rf(px, pt_ + 1.0, px + pw, pt_ + self.h - 1.0), D2D1_ANTIALIAS_MODE_ALIASED);
                let sk = self.slide_k();
                let shift = 0.22 * pw;
                if sk < 1.0 {
                    if self.grid {
                        self.draw_grid(&rt, &brush, lt, vb, -shift * sk, 1.0 - sk);
                    } else {
                        self.draw_results(&rt, &brush, lt, vb, -shift * sk, 1.0 - sk);
                    }
                }
                if sk > 0.0 && self.acts.is_some() {
                    self.draw_actions(&rt, &brush, lt, vb, shift * (1.0 - sk), sk);
                }
                rt.PopAxisAlignedClip();
            }
            rt.SetTransform(&Matrix3x2::identity());
            let _ = rt.EndDraw(None, None);
        }
    }

    /// The field's (and the answer card's) dark smoky glass: the dark face, then a gradient
    /// from nearly black at the top to a light smoke at the bottom edge (macOS 27 measures luma
    /// ~10 -> ~66 over a mid-grey wallpaper).
    pub(super) unsafe fn dark_material(&self, rt: &ID2D1RenderTarget, rect: D2D_RECT_F, radius: f32) {
        let fp = &self.fpal;
        let tint = with_a(fp.menu_glass, (fp.menu_glass.a + 0.06).min(1.0));
        draw_glass(&self.gfx, rt, rect, radius, self.s, fp, tint, true);
        if fp.hc {
            return;
        }
        let radius = radius.min((rect.right - rect.left) / 2.0).min((rect.bottom - rect.top) / 2.0);
        let Some(geo) = self.gfx.glass_shape(rect, radius) else { return };
        let stops = [(0.0, col(0.0, 0.0, 0.0, 0.86)), (0.55, col(0.0, 0.0, 0.0, 0.45)), (1.0, col(0.0, 0.0, 0.0, 0.08))];
        if let Some(b) = linear(rt, pt(0.0, rect.top), pt(0.0, rect.bottom), &stops) {
            rt.FillGeometry(&geo, &b, None);
        }
    }

    pub(super) unsafe fn draw_field(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush) {
        let s = self.s;
        let m = self.margin;
        let fp = &self.fpal;
        let (fx, fw, fh) = (self.field_x(), self.field_w(), self.field_h());
        // Magnifier.
        brush.SetColor(&fp.text2);
        let mag: Vec<u16> = "\u{E721}".encode_utf16().collect();
        rt.DrawText(&mag, &self.f_glyph, &rf(fx + 16.0 * s, m, fx + 52.0 * s, m + fh), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        // Filter chip (Ctrl+1…4).
        if let Some(c) = self.chip_rect() {
            brush.SetColor(&if fp.hc { fp.accent } else { with_a(fp.text, 0.16) });
            rt.FillRoundedRectangle(&rr(c.left, c.top, c.right, c.bottom, (c.bottom - c.top) / 2.0), brush);
            brush.SetColor(&if fp.hc { fp.on_accent } else { fp.text });
            let v: Vec<u16> = self.filter.label().encode_utf16().collect();
            rt.DrawText(&v, &self.f_chip, &rf(c.left + 12.0 * s, c.top, c.right, c.bottom), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
        // Field text.
        let x0 = self.text_x();
        let x1 = fx + fw - TEXT_R * s;
        rt.PushAxisAlignedClip(&rf(x0 - 2.0 * s, m, x1, m + fh), D2D1_ANTIALIAS_MODE_ALIASED);
        let caret_w = (2.0 * s).round().max(1.0);
        if self.text.is_empty() {
            brush.SetColor(&fp.text2);
            let ph = match self.filter {
                Filter::All if self.ask_label.is_some() => "Search or Ask".to_string(),
                Filter::All => "Spotlight Search".to_string(),
                Filter::Clipboard => "Search Clipboard History".to_string(),
                f => format!("Search {}", f.label()),
            };
            let ph: Vec<u16> = ph.encode_utf16().collect();
            let px0 = x0 + caret_w + 1.0;
            rt.DrawText(&ph, &self.f_field, &rf(px0, m, x1, m + fh), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            if self.focused && self.caret_on {
                let ch = (28.0 * s).round();
                brush.SetColor(&fp.accent);
                let cy = (m + (fh - ch) / 2.0).round();
                rt.FillRectangle(&rf(x0.round(), cy, x0.round() + caret_w, cy + ch), brush);
            }
        } else if let Some(l) = self.layout() {
            let look = tf::Look { sel: self.sel, caret: (self.focused && self.caret_on).then_some(self.caret), focused: self.focused, caret_w, empty_line: (0.0, 0.0) };
            tf::draw(rt, brush, &l, x0 - self.scroll_x, m, &look, fp.text, fp);
            // The inline top hit, in the secondary colour after the text.
            if let Some((hint, _)) = self.inline_hint() {
                let mut tm = DWRITE_TEXT_METRICS::default();
                let _ = l.GetMetrics(&mut tm);
                let hx = x0 - self.scroll_x + tm.widthIncludingTrailingWhitespace;
                let fit = if x1 - hx > 40.0 * s { fit_text(&self.gfx, &self.f_field, &hint, x1 - hx) } else { String::new() };
                // Not just a dash and an ellipsis: some of the title must fit.
                if fit.trim_start_matches([' ', '\u{2014}']).chars().count() >= 4 {
                    let v: Vec<u16> = fit.encode_utf16().collect();
                    brush.SetColor(&fp.text2);
                    rt.DrawText(&v, &self.f_field, &rf(hx, m, x1 + 200.0 * s, m + fh), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
            }
        }
        rt.PopAxisAlignedClip();
        // The inline hit's icon at the field's right end.
        if let Some((_, Some(h))) = self.inline_hint() {
            let isz = (HIT_ICON * s).round();
            let cx = fx + fw - fh / 2.0;
            let r = rf((cx - isz / 2.0).round(), (m + (fh - isz) / 2.0).round(), (cx + isz / 2.0).round(), (m + (fh + isz) / 2.0).round());
            self.draw_icon(rt, brush, &h.icon, r, 1.0);
        }
    }

    /// Fade-in of a fresh row (1 = settled).
    pub(super) fn row_alpha(&self, i: usize) -> f32 {
        match (self.fresh.get(&i), self.fresh_t0) {
            (Some(&order), Some(t0)) => {
                let t = t0.elapsed().as_secs_f32() - order as f32 * ROW_STAGGER;
                ease_out(t / ROW_FADE)
            }
            _ => 1.0,
        }
    }

    /// A result's icon in `r`: the loaded bitmap, or a glyph on a coloured squircle.
    pub(super) unsafe fn draw_icon(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, icon: &Icon, r: D2D_RECT_F, a: f32) {
        let s = self.s;
        match icon {
            Icon::Shell(src) => {
                if let Some(Some(bmp)) = self.bitmaps.get(&Self::icon_key(src, self.icon_px())) {
                    rt.DrawBitmap(bmp, Some(&r), a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                }
            }
            Icon::Glyph(ch, (cr, cg, cb)) => {
                let isz = r.right - r.left;
                let inset = isz * 0.045;
                let tile = rf(r.left + inset, r.top + inset, r.right - inset, r.bottom - inset);
                if let Some(geo) = self.gfx.squircle(tile.left, tile.top, tile.right, tile.bottom, isz * 0.22) {
                    brush.SetColor(&col(*cr as f32 / 255.0, *cg as f32 / 255.0, *cb as f32 / 255.0, a));
                    rt.FillGeometry(&geo, brush, None);
                    // Thin top-lit rim, like the dock's icons.
                    brush.SetColor(&col(1.0, 1.0, 1.0, 0.18 * a));
                    rt.DrawGeometry(&geo, brush, 1.0, None);
                }
                brush.SetColor(&col(1.0, 1.0, 1.0, a));
                let v: Vec<u16> = ch.encode_utf16(&mut [0; 2]).to_vec();
                let fmt = if isz > 44.0 * s { self.gfx.icon_format_shared((isz * 0.5).round()).ok() } else { None };
                rt.DrawText(&v, fmt.as_ref().unwrap_or(&self.f_tile), &tile, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        }
    }

    pub(super) unsafe fn draw_results(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, lt: f32, vb: f32, dx: f32, a: f32) {
        let s = self.s;
        let (x0, pw) = (self.panel_x(), self.panel_w());
        let pal = &self.pal;
        let visible = |r: &Row| {
            let (t, b) = (lt + r.top - self.scroll, lt + r.bottom - self.scroll);
            (b >= lt && t <= vb).then_some((t, b))
        };
        for (i, r) in self.rows.iter().enumerate() {
            let Some((t, b)) = visible(r) else { continue };
            let ra = self.row_alpha(i);
            let (t, b) = (t + (1.0 - ra) * 6.0 * s, b + (1.0 - ra) * 6.0 * s);
            match &r.line {
                Line::Header(title) => {
                    brush.SetColor(&with_a(pal.text2, pal.text2.a * a * ra));
                    let v: Vec<u16> = title.encode_utf16().collect();
                    rt.DrawText(&v, &self.f_header, &rf(x0 + 20.0 * s + dx, t + 6.0 * s, x0 + pw - 20.0 * s + dx, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
                Line::Hit(_) => self.draw_hit(rt, brush, r, false, t, b, dx, a * ra),
                Line::Category(f) => self.draw_category(rt, brush, *f, false, t, b, dx, a * ra),
            }
        }
        // The highlight (gliding), then the rows under it again in the selected colours.
        let (Some(sel), Some((_, gy))) = (self.selected, self.glide_xy()) else { return };
        let Some(row) = self.rows.get(sel) else { return };
        let ht = lt + gy - self.scroll;
        let hb = ht + (row.bottom - row.top);
        let hr = rf(x0 + 8.0 * s + dx, ht, x0 + pw - 8.0 * s + dx, hb);
        brush.SetColor(&with_a(pal.accent, a));
        rt.FillRoundedRectangle(&rr(hr.left, hr.top, hr.right, hr.bottom, 12.0 * s), brush);
        rt.PushAxisAlignedClip(&hr, D2D1_ANTIALIAS_MODE_ALIASED);
        for (i, r) in self.rows.iter().enumerate() {
            let Some((t, b)) = visible(r) else { continue };
            if b < ht || t > hb {
                continue;
            }
            match &r.line {
                Line::Hit(h) => {
                    self.draw_hit(rt, brush, r, true, t, b, dx, a);
                    if i == sel && self.glide.is_none_or(|(t0, _, _)| t0.elapsed().as_secs_f32() >= GLIDE) && *r.more.get_or_init(|| actions(h).len() > 1) {
                        // The way to the actions (macOS shows them on the selected row).
                        brush.SetColor(&with_a(pal.on_accent, 0.72 * a));
                        let v: Vec<u16> = "Actions  Ctrl+K".encode_utf16().collect();
                        rt.DrawText(&v, &self.f_hint, &rf(x0 + pw - 220.0 * s + dx, t, x0 + pw - 22.0 * s + dx, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                    }
                }
                Line::Category(f) => self.draw_category(rt, brush, *f, true, t, b, dx, a),
                Line::Header(_) => {}
            }
        }
        rt.PopAxisAlignedClip();
    }

    /// One of the empty field's category rows: glyph, name, shortcut.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn draw_category(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: Filter, sel: bool, t: f32, b: f32, dx: f32, a: f32) {
        let s = self.s;
        let (x0, pw) = (self.panel_x() + dx, self.panel_w());
        let pal = &self.pal;
        let Some(&(_, glyph, key)) = CATEGORIES.iter().find(|c| c.0 == f) else { return };
        let (c1, c2) = if sel { (pal.on_accent, with_a(pal.on_accent, 0.75)) } else { (pal.text, pal.text2) };
        brush.SetColor(&with_a(c1, c1.a * a));
        let g: Vec<u16> = glyph.encode_utf16(&mut [0; 2]).to_vec();
        rt.DrawText(&g, &self.f_small_glyph, &rf(x0 + 18.0 * s, t, x0 + 46.0 * s, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        let v: Vec<u16> = f.label().encode_utf16().collect();
        rt.DrawText(&v, &self.f_name, &rf(x0 + 56.0 * s, t, x0 + pw - 100.0 * s, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        brush.SetColor(&with_a(c2, c2.a * a));
        let k: Vec<u16> = key.encode_utf16().collect();
        rt.DrawText(&k, &self.f_hint, &rf(x0 + pw - 160.0 * s, t, x0 + pw - 22.0 * s, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
    }

    /// The Applications grid: icons with their names under them; the selection is a soft
    /// rounded square that glides between cells.
    pub(super) unsafe fn draw_grid(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, lt: f32, vb: f32, dx: f32, a: f32) {
        let s = self.s;
        let x0 = self.panel_x() + dx;
        let pal = &self.pal;
        let ch = (CELL_H * s).round();
        let cw = (CELL_W * s).round();
        if let (Some(_), Some((gx, gy))) = (self.selected, self.glide_xy()) {
            let (l, t) = (x0 + gx, lt + gy - self.scroll);
            let i = 4.0 * s;
            brush.SetColor(&with_a(if pal.hc { pal.accent } else { pal.text }, if pal.hc { a } else { 0.12 * a }));
            rt.FillRoundedRectangle(&rr(l + i, t + i, l + cw - i, t + ch - i, 16.0 * s), brush);
        }
        let isz = self.icon_px() as f32;
        for (idx, r) in self.rows.iter().enumerate() {
            let (t, b) = (lt + r.top - self.scroll, lt + r.bottom - self.scroll);
            if b < lt || t > vb {
                continue;
            }
            let Line::Hit(h) = &r.line else { continue };
            let ra = self.row_alpha(idx) * a;
            let cx = x0 + (r.left + r.right) / 2.0;
            let iy = (t + 10.0 * s).round();
            let ir = rf((cx - isz / 2.0).round(), iy, (cx - isz / 2.0).round() + isz, iy + isz);
            self.draw_icon(rt, brush, &h.icon, ir, ra);
            let on = self.selected == Some(idx) && pal.hc;
            let c = if on { pal.on_accent } else { pal.text };
            let (nv, _) = r.fit[0].get_or_init(|| (fit_text(&self.gfx, &self.f_cell, &h.name, cw - 10.0 * s).encode_utf16().collect(), Vec::new()));
            brush.SetColor(&with_a(c, c.a * ra));
            rt.DrawText(nv, &self.f_cell, &rf(x0 + r.left + 5.0 * s, iy + isz + 4.0 * s, x0 + r.right - 5.0 * s, b - 6.0 * s), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    pub(super) unsafe fn draw_actions(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, lt: f32, _vb: f32, dx: f32, a: f32) {
        let Some((hit, rows, _)) = &self.acts else { return };
        let s = self.s;
        let (m, gw) = (self.panel_x(), self.panel_w());
        let pal = &self.pal;
        let hh = (HEADER_H * s).round();
        let ah = self.act_h();
        let top0 = lt - self.scroll;
        // Header: "Actions for “Notepad”"
        brush.SetColor(&with_a(pal.text2, pal.text2.a * a));
        let title = format!("Actions for \u{201C}{}\u{201D}", hit.name);
        let title = fit_text(&self.gfx, &self.f_header, &title, gw - 40.0 * s);
        let v: Vec<u16> = title.encode_utf16().collect();
        rt.DrawText(&v, &self.f_header, &rf(m + 20.0 * s + dx, top0 + 6.0 * s, m + gw - 20.0 * s + dx, top0 + hh), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        let sel_y = self.glide_xy().map_or(hh, |p| p.1);
        let ht = top0 + sel_y;
        brush.SetColor(&with_a(pal.accent, a));
        rt.FillRoundedRectangle(&rr(m + 8.0 * s + dx, ht, m + gw - 8.0 * s + dx, ht + ah, 10.0 * s), brush);
        for (i, r) in rows.iter().enumerate() {
            let t = top0 + hh + i as f32 * ah;
            let b = t + ah;
            // Selected colours where the (gliding) highlight covers the row.
            let on = (t + ah / 2.0 - (ht + ah / 2.0)).abs() < ah / 2.0;
            let (c1, c2) = if on { (pal.on_accent, with_a(pal.on_accent, 0.75)) } else { (pal.text, pal.text2) };
            brush.SetColor(&with_a(c1, c1.a * a));
            let g: Vec<u16> = r.glyph.encode_utf16(&mut [0; 2]).to_vec();
            rt.DrawText(&g, &self.f_small_glyph, &rf(m + 18.0 * s + dx, t, m + 46.0 * s + dx, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            let v: Vec<u16> = r.label.encode_utf16().collect();
            rt.DrawText(&v, &self.f_name, &rf(m + 56.0 * s + dx, t, m + gw - 180.0 * s + dx, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            if !r.hint.is_empty() {
                brush.SetColor(&with_a(c2, c2.a * a));
                let h: Vec<u16> = r.hint.encode_utf16().collect();
                rt.DrawText(&h, &self.f_hint, &rf(m + gw - 220.0 * s + dx, t, m + gw - 22.0 * s + dx, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn draw_hit(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, row: &Row, sel: bool, t: f32, b: f32, dx: f32, a: f32) {
        let Line::Hit(h) = &row.line else { return };
        let s = self.s;
        let m = self.panel_x() + dx;
        let gw = self.panel_w();
        let pal = &self.pal;
        let isz = self.icon_px() as f32;
        let ix = (m + 16.0 * s).round();
        let iy = (t + (b - t - isz) / 2.0).round();
        self.draw_icon(rt, brush, &h.icon, rf(ix, iy, ix + isz, iy + isz), a);
        // Name + subtitle (the selected row leaves room for its "Actions" hint).
        let tx = m + 64.0 * s;
        let tr = m + gw - if sel { 124.0 } else { 20.0 } * s;
        let (c1, c2) = if sel { (pal.on_accent, with_a(pal.on_accent, 0.8)) } else { (pal.text, pal.text2) };
        // The width depends only on the scale and `sel` (`dx` moves both edges).
        let (nv, sv) = row.fit[sel as usize].get_or_init(|| {
            let name = fit_text(&self.gfx, &self.f_name, &h.name, tr - tx);
            let sub = if h.sub.is_empty() {
                String::new()
            } else if h.kind.is_file() {
                middle_fit(&self.gfx, &self.f_sub, &h.sub, tr - tx)
            } else {
                fit_text(&self.gfx, &self.f_sub, &h.sub, tr - tx)
            };
            (name.encode_utf16().collect(), sub.encode_utf16().collect())
        });
        brush.SetColor(&with_a(c1, c1.a * a));
        if h.sub.is_empty() {
            rt.DrawText(nv, &self.f_name, &rf(tx, t, tr, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            return;
        }
        let mid = t + (b - t) * 0.52;
        rt.DrawText(nv, &self.f_name, &rf(tx, t + 6.0 * s, tr, mid + 1.0 * s), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        brush.SetColor(&with_a(c2, c2.a * a));
        rt.DrawText(sv, &self.f_sub, &rf(tx, mid - 1.0 * s, tr, b - 6.0 * s), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
    }

    /// The answer card: dark glass like the field, the status line (blur-swapped when it
    /// changes) and the body, which shows once the card has its width.
    pub(super) unsafe fn draw_card(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush) {
        let (Some(c), Some(r)) = (&self.card, self.card_rect()) else { return };
        if c.h < 1.0 {
            return;
        }
        let s = self.s;
        let fp = &self.fpal;
        let radius = (PANEL_R * s).min(c.h / 2.0);
        self.dark_material(rt, r, radius);
        let pad = CARD_PAD * s;
        let pill_h = (CARD_PILL.1 * s).round();
        rt.PushAxisAlignedClip(&rf(r.left + 1.0, r.top + 1.0, r.right - 1.0, r.bottom - 1.0), D2D1_ANTIALIAS_MODE_ALIASED);
        // Status: a dot while waiting, then the line.
        let mut tx = r.left + pad;
        if !c.done {
            let d = 3.0 * s;
            let cy = r.top + pill_h / 2.0;
            brush.SetColor(&fp.accent);
            rt.FillEllipse(&D2D1_ELLIPSE { point: pt(tx + d, cy), radiusX: d, radiusY: d }, brush);
            tx += 4.0 * d;
        }
        let line = rf(tx, r.top, r.right - pad, r.top + pill_h);
        let fit = |t: &str| -> Vec<u16> { fit_text(&self.gfx, &self.f_status, t, line.right - line.left).encode_utf16().collect() };
        let reduce = crate::ui::appearance::reduce_motion();
        match &c.swap {
            Some((old, t0)) if !reduce => {
                let t = t0.elapsed().as_secs_f32();
                let eo = ease_out(t / SWAP_OUT);
                blur_text(rt, brush, &fit(old), &self.f_status, line, fp.text2, 1.0 - eo, 4.0 * s * eo);
                let ei = ease_out((t - SWAP_DELAY) / SWAP_IN);
                blur_text(rt, brush, &fit(Self::card_status(c)), &self.f_status, line, fp.text2, ei, 4.0 * s * (1.0 - ei));
            }
            _ => blur_text(rt, brush, &fit(Self::card_status(c)), &self.f_status, line, fp.text2, 1.0, 0.0),
        }
        // Body: in once the card is nearly at its width (the width leads the height).
        let fw = self.field_w();
        if let Some((l, _)) = self.card_body(fw - 2.0 * pad) {
            let a = ((c.w - 0.85 * fw) / (0.15 * fw)).clamp(0.0, 1.0) * ((c.h - pill_h) / (32.0 * s)).clamp(0.0, 1.0);
            if a > 0.0 {
                let top = r.top + pill_h;
                rt.PushAxisAlignedClip(&rf(r.left, top, r.right, r.bottom - 8.0 * s), D2D1_ANTIALIAS_MODE_ALIASED);
                brush.SetColor(&with_a(fp.text, fp.text.a * a));
                let cx = r.left + (r.right - r.left - (fw - 2.0 * pad)) / 2.0;
                rt.DrawTextLayout(pt(cx, top - c.scroll), &l, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                rt.PopAxisAlignedClip();
            }
        }
        rt.PopAxisAlignedClip();
    }
}

/// Paths keep their start and end ("~\Documents\…\Project\src"): the most characters that fit,
/// found by bisection (a few measurements instead of one per two characters).
pub(super) fn middle_fit(g: &Gfx, fmt: &IDWriteTextFormat, text: &str, max_w: f32) -> String {
    if g.measure(fmt, text) <= max_w {
        return text.to_string();
    }
    let n = text.chars().count();
    let fits = |k: usize| g.measure(fmt, &middle_ellipsis(text, k)) <= max_w;
    if n <= 6 || !fits(5) {
        return fit_text(g, fmt, text, max_w);
    }
    // Largest `keep` in 5..n that fits (the width grows with it).
    let (mut lo, mut hi) = (5, n - 1);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    middle_ellipsis(text, lo)
}
