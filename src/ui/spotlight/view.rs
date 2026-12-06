//! The drawing: field, results, action list, the glide and the fades (no window: also used off-screen).

use super::*;

impl Row {
    pub(super) fn new(line: Line, top: f32, bottom: f32) -> Row {
        Row { line, top, bottom, fit: Default::default(), more: OnceCell::new() }
    }
}

impl View {
    pub(super) fn new(pal: Palette, s: f32) -> Result<View> {
        let gfx = crate::ui::dialog::shared_gfx()?;
        let surf = Surface::new(&gfx, 1, 1)?;
        let f = gfx.text_format(13.0, DWRITE_FONT_WEIGHT_NORMAL)?;
        let mut v = View {
            pal,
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
            f_small_glyph: f,
            gfx,
            text: String::new(),
            sel: (0, 0),
            caret: 0,
            caret_on: true,
            focused: true,
            field_lay: std::cell::RefCell::new(None),
            scroll_x: 0.0,
            filter: Filter::All,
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
            w: 0.0,
            h: 0.0,
            margin: 0.0,
        };
        v.set_scale(s)?;
        Ok(v)
    }

    pub(super) fn set_scale(&mut self, s: f32) -> Result<()> {
        if (s - self.s).abs() < 0.001 {
            return Ok(());
        }
        let g = &self.gfx;
        self.field_lay.replace(None);
        self.f_field = g.text_format_scaled(22.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_name = g.text_format_scaled(13.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_sub = g.text_format_scaled(11.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_header = g.text_format_scaled(11.0 * s, s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        self.f_hint = g.text_format_scaled(11.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_chip = g.text_format_scaled(13.0 * s, s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        self.f_glyph = g.icon_format((20.0 * s).round())?;
        self.f_tile = g.icon_format((20.0 * s).round())?;
        self.f_small_glyph = g.icon_format((16.0 * s).round())?;
        unsafe {
            let _ = self.f_hint.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
        }
        self.s = s;
        self.w = (W * s).round();
        self.margin = (SHADOW * s).ceil();
        self.bitmaps.clear();
        for r in &mut self.rows {
            r.fit = Default::default();
        }
        Ok(())
    }

    pub(super) fn icon_px(&self) -> i32 {
        (32.0 * self.s).round() as i32
    }

    pub(super) fn field_h(&self) -> f32 {
        (FIELD_H * self.s).round()
    }

    pub(super) fn set_sections(&mut self, sections: Vec<Section>) {
        let s = self.s;
        self.rows.clear();
        let mut y = 0.0;
        for sec in sections {
            let hh = (HEADER_H * s).round();
            self.rows.push(Row::new(Line::Header(sec.title), y, y + hh));
            y += hh;
            for h in sec.hits {
                let rh = (ROW_H * s).round();
                self.rows.push(Row::new(Line::Hit(h), y, y + rh));
                y += rh;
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

    pub(super) fn first_hit(&self) -> Option<usize> {
        (0..self.rows.len()).find(|&i| self.hit(i).is_some())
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

    /// The glass height for the current content, the list capped at `max_list` pixels.
    pub(super) fn target_h(&self, max_list: f32) -> f32 {
        if self.rows.is_empty() && self.acts.is_none() {
            return self.field_h();
        }
        let s = self.s;
        (self.field_h() + PAD_T * s + self.shown_content_h().min(max_list) + PAD_B * s).round()
    }

    pub(super) fn list_top(&self) -> f32 {
        self.field_h() + (PAD_T * self.s).round()
    }

    /// Visible list height at the current glass height.
    pub(super) fn view_h(&self) -> f32 {
        (self.h - self.list_top() - (PAD_B * self.s).round()).max(0.0)
    }

    pub(super) fn max_scroll(&self) -> f32 {
        (self.shown_content_h() - self.view_h()).max(0.0)
    }

    pub(super) fn scroll_by(&mut self, d: f32) {
        self.scroll = clampf(self.scroll + d, 0.0, self.max_scroll());
    }

    /// Content y of the highlight's top now (results or actions).
    pub(super) fn sel_y(&self) -> Option<f32> {
        match &self.acts {
            Some((_, _, i)) => Some((HEADER_H * self.s).round() + *i as f32 * self.act_h()),
            None => self.selected.and_then(|i| self.rows.get(i)).map(|r| r.top),
        }
    }

    /// Start the highlight's glide from where it is now (before the selection changes).
    pub(super) fn begin_glide(&mut self) {
        if crate::ui::appearance::reduce_motion() {
            self.glide = None;
            return;
        }
        if let Some(y) = self.glide_y().or_else(|| self.sel_y()) {
            self.glide = Some((Instant::now(), y));
        }
    }

    /// Where the highlight is drawn: on its way from the glide start to the selected row.
    pub(super) fn glide_y(&self) -> Option<f32> {
        let to = self.sel_y()?;
        match self.glide {
            Some((t0, from)) => {
                let t = t0.elapsed().as_secs_f32() / GLIDE;
                Some(if t >= 1.0 { to } else { from + (to - from) * ease_out(t) })
            }
            None => Some(to),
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
        let hits: Vec<usize> = (0..self.rows.len()).filter(|&i| self.hit(i).is_some()).collect();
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

    /// Row (results) or action index under a surface y.
    pub(super) fn row_at(&self, y: f32) -> Option<usize> {
        let m = self.margin;
        let lt = m + self.list_top();
        if y < lt || y > lt + self.view_h() {
            return None;
        }
        let cy = y - lt + self.scroll;
        if let Some((_, rows, _)) = &self.acts {
            let i = ((cy - (HEADER_H * self.s).round()) / self.act_h()).floor();
            return (i >= 0.0 && (i as usize) < rows.len()).then_some(i as usize);
        }
        self.rows.iter().position(|r| cy >= r.top && cy < r.bottom).filter(|&i| self.hit(i).is_some())
    }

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
        (self.gfx.measure(&self.f_chip, self.filter.label()) + 22.0 * self.s + 8.0 * self.s).round()
    }

    /// Where the field text starts (surface x).
    pub(super) fn text_x(&self) -> f32 {
        self.margin + TEXT_X * self.s + self.chip_w()
    }

    /// Text position under x (surface pixels).
    pub(super) fn index_at(&self, x: f32) -> u32 {
        let Some(l) = self.layout() else { return 0 };
        tf::index_at(&l, x - self.text_x() + self.scroll_x, self.field_h() / 2.0)
    }

    pub(super) fn text_w(&self) -> f32 {
        self.w - (TEXT_X + TEXT_R) * self.s - self.chip_w()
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

    /// Draw into the surface (sized for the glass + shadow margin by the caller). `k` scales
    /// around the glass centre (open/close motion); `backdrop` paints a stand-in wallpaper
    /// (PNG checks only: on screen the blur sits behind).
    pub(super) fn render(&mut self, k: f32, backdrop: bool) {
        let s = self.s;
        let m = self.margin;
        let (gw, gh) = (self.w, self.h);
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
                rt.SetTransform(&Matrix3x2::scale_around(k, k, Vector2 { X: m + gw / 2.0, Y: m + gh / 2.0 }));
            }
            let radius = self.field_h() / 2.0;
            let glass = rf(m, m, m + gw, m + gh);
            // A big surface: a touch more tint than a menu (HIG: larger glass is more opaque).
            let tint = with_a(pal.menu_glass, (pal.menu_glass.a + 0.06).min(1.0));
            draw_glass(&self.gfx, &rt, glass, radius, s, &pal, tint, true);
            let Ok(brush) = rt.CreateSolidColorBrush(&pal.text, None) else {
                let _ = rt.EndDraw(None, None);
                return;
            };
            self.draw_field(&rt, &brush);
            // Results / actions.
            let fh = self.field_h();
            if (!self.rows.is_empty() || self.acts.is_some()) && gh > fh + 1.0 {
                brush.SetColor(&pal.separator);
                let y = (m + fh).round() + 0.5;
                rt.DrawLine(pt(m + 16.0 * s, y), pt(m + gw - 16.0 * s, y), &brush, 1.0, None);
                let lt = m + self.list_top();
                let vb = lt + self.view_h();
                rt.PushAxisAlignedClip(&rf(m, lt, m + gw, vb), D2D1_ANTIALIAS_MODE_ALIASED);
                let sk = self.slide_k();
                let shift = 0.22 * gw;
                if sk < 1.0 {
                    self.draw_results(&rt, &brush, lt, vb, -shift * sk, 1.0 - sk);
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

    pub(super) unsafe fn draw_field(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush) {
        let s = self.s;
        let m = self.margin;
        let gw = self.w;
        let pal = &self.pal;
        let fh = self.field_h();
        // Magnifier.
        brush.SetColor(&pal.text2);
        let mag: Vec<u16> = "\u{E721}".encode_utf16().collect();
        rt.DrawText(&mag, &self.f_glyph, &rf(m + 12.0 * s, m, m + 46.0 * s, m + fh), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        // Filter chip (Ctrl+1…4).
        if self.filter != Filter::All {
            let cw = self.chip_w() - 8.0 * s;
            let ch = (26.0 * s).round();
            let cx = (m + TEXT_X * s).round();
            let cy = (m + (fh - ch) / 2.0).round();
            let mut bg = pal.accent;
            bg.a = if pal.dark { 0.30 } else { 0.16 };
            brush.SetColor(&bg);
            rt.FillRoundedRectangle(&rr(cx, cy, cx + cw, cy + ch, ch / 2.0), brush);
            brush.SetColor(&if pal.dark { col(1.0, 1.0, 1.0, 0.92) } else { pal.accent });
            let v: Vec<u16> = self.filter.label().encode_utf16().collect();
            rt.DrawText(&v, &self.f_chip, &rf(cx + 11.0 * s, cy, cx + cw, cy + ch), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
        // Field text.
        let x0 = self.text_x();
        let x1 = m + gw - TEXT_R * s;
        rt.PushAxisAlignedClip(&rf(x0 - 2.0 * s, m, x1, m + fh), D2D1_ANTIALIAS_MODE_ALIASED);
        let caret_w = (2.0 * s).round().max(1.0);
        if self.text.is_empty() {
            brush.SetColor(&pal.text2);
            let ph = match self.filter {
                Filter::All => "Spotlight Search".to_string(),
                Filter::Clipboard => "Search Clipboard History".to_string(),
                f => format!("Search {}", f.label()),
            };
            let ph: Vec<u16> = ph.encode_utf16().collect();
            let px0 = x0 + caret_w + 1.0;
            rt.DrawText(&ph, &self.f_field, &rf(px0, m, x1, m + fh), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            if self.focused && self.caret_on {
                let ch = (26.0 * s).round();
                brush.SetColor(&pal.accent);
                let cy = (m + (fh - ch) / 2.0).round();
                rt.FillRectangle(&rf(x0.round(), cy, x0.round() + caret_w, cy + ch), brush);
            }
        } else if let Some(l) = self.layout() {
            let look = tf::Look { sel: self.sel, caret: (self.focused && self.caret_on).then_some(self.caret), focused: self.focused, caret_w, empty_line: (0.0, 0.0) };
            tf::draw(rt, brush, &l, x0 - self.scroll_x, m, &look, pal.text, pal);
        }
        rt.PopAxisAlignedClip();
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

    pub(super) unsafe fn draw_results(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, lt: f32, vb: f32, dx: f32, a: f32) {
        let s = self.s;
        let m = self.margin;
        let gw = self.w;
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
                    rt.DrawText(&v, &self.f_header, &rf(m + 20.0 * s + dx, t + 6.0 * s, m + gw - 20.0 * s + dx, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
                Line::Hit(_) => self.draw_hit(rt, brush, r, false, t, b, dx, a * ra),
            }
        }
        // The highlight (gliding), then the rows under it again in the selected colours.
        let (Some(sel), Some(gy)) = (self.selected, self.glide_y()) else { return };
        let Some(row) = self.rows.get(sel) else { return };
        let ht = lt + gy - self.scroll;
        let hb = ht + (row.bottom - row.top);
        let hr = rf(m + 8.0 * s + dx, ht, m + gw - 8.0 * s + dx, hb);
        brush.SetColor(&with_a(pal.accent, a));
        rt.FillRoundedRectangle(&rr(hr.left, hr.top, hr.right, hr.bottom, 10.0 * s), brush);
        rt.PushAxisAlignedClip(&hr, D2D1_ANTIALIAS_MODE_ALIASED);
        for (i, r) in self.rows.iter().enumerate() {
            let Some((t, b)) = visible(r) else { continue };
            if b < ht || t > hb {
                continue;
            }
            if let Line::Hit(h) = &r.line {
                self.draw_hit(rt, brush, r, true, t, b, dx, a);
                if i == sel && self.glide.is_none_or(|(t0, _)| t0.elapsed().as_secs_f32() >= GLIDE) && *r.more.get_or_init(|| actions(h).len() > 1) {
                    // The way to the actions (macOS shows them on the selected row).
                    brush.SetColor(&with_a(pal.on_accent, 0.72 * a));
                    let v: Vec<u16> = "Actions  Ctrl+K".encode_utf16().collect();
                    rt.DrawText(&v, &self.f_hint, &rf(m + gw - 220.0 * s + dx, t, m + gw - 22.0 * s + dx, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
            }
        }
        rt.PopAxisAlignedClip();
    }

    pub(super) unsafe fn draw_actions(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, lt: f32, _vb: f32, dx: f32, a: f32) {
        let Some((hit, rows, _)) = &self.acts else { return };
        let s = self.s;
        let m = self.margin;
        let gw = self.w;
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
        let sel_y = self.glide_y().unwrap_or(hh);
        let ht = top0 + sel_y;
        brush.SetColor(&with_a(pal.accent, a));
        rt.FillRoundedRectangle(&rr(m + 8.0 * s + dx, ht, m + gw - 8.0 * s + dx, ht + ah, 8.0 * s), brush);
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
        let m = self.margin + dx;
        let gw = self.w;
        let pal = &self.pal;
        // Icon (32 DIP).
        let isz = self.icon_px() as f32;
        let ix = (m + 18.0 * s).round();
        let iy = (t + (b - t - isz) / 2.0).round();
        let ir = rf(ix, iy, ix + isz, iy + isz);
        match &h.icon {
            Icon::Shell(src) => {
                if let Some(Some(bmp)) = self.bitmaps.get(src) {
                    rt.DrawBitmap(bmp, Some(&ir), a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                }
            }
            Icon::Glyph(ch, (r, g, bl)) => {
                let inset = 1.5 * s;
                let tile = rf(ix + inset, iy + inset, ix + isz - inset, iy + isz - inset);
                if let Some(geo) = self.gfx.squircle(tile.left, tile.top, tile.right, tile.bottom, 6.5 * s) {
                    brush.SetColor(&col(*r as f32 / 255.0, *g as f32 / 255.0, *bl as f32 / 255.0, a));
                    rt.FillGeometry(&geo, brush, None);
                    // Thin top-lit rim, like the dock's icons.
                    brush.SetColor(&col(1.0, 1.0, 1.0, 0.18 * a));
                    rt.DrawGeometry(&geo, brush, 1.0, None);
                }
                brush.SetColor(&col(1.0, 1.0, 1.0, a));
                let v: Vec<u16> = ch.encode_utf16(&mut [0; 2]).to_vec();
                rt.DrawText(&v, &self.f_tile, &tile, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        }
        // Name + subtitle (the selected row leaves room for its "Actions" hint).
        let tx = m + 62.0 * s;
        let tr = m + gw - if sel { 130.0 } else { 20.0 } * s;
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
        rt.DrawText(nv, &self.f_name, &rf(tx, t + 3.0 * s, tr, mid + 1.0 * s), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        brush.SetColor(&with_a(c2, c2.a * a));
        rt.DrawText(sv, &self.f_sub, &rf(tx, mid - 1.0 * s, tr, b - 3.0 * s), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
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
