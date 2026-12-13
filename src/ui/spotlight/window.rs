//! The windows (two glass hosts + layered content), frames, opening and closing, results,
//! icons and answers coming in, and the window procedure.

use super::*;
use crate::ui::widgets::xy;

/// Run `f` on the state unless it is busy (a re-entrant message) or not created.
pub(super) fn with<R>(f: impl FnOnce(&mut Spot) -> R) -> Option<R> {
    ST.with(|c| match c.try_borrow_mut() {
        Ok(mut g) => g.as_mut().map(f),
        Err(_) => None,
    })
}

pub(super) fn wins() -> Option<(HWND, HWND, HWND)> {
    with(|sp| (sp.bg, sp.fg, sp.edit))
}

pub(super) unsafe fn set_click_through(h: HWND, on: bool) {
    let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
    let want = if on { ex | WS_EX_TRANSPARENT.0 } else { ex & !WS_EX_TRANSPARENT.0 };
    if want != ex {
        SetWindowLongPtrW(h, GWL_EXSTYLE, want as isize);
    }
}

pub(super) unsafe fn create(pal: &Palette, bd: Option<&Backdrop>, s: f32) -> Result<Spot> {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_DBLCLKS,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst.into(),
        hCursor: arrow_cursor(),
        lpszClassName: CLASS,
        ..Default::default()
    };
    RegisterClassExW(&wc);
    let glass_ex = if bd.is_some() { backdrop::EX_STYLE } else { WINDOW_EX_STYLE(0) };
    let base = WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
    let bg = CreateWindowExW(glass_ex | base | WS_EX_NOACTIVATE, CLASS, w!("aroot Spotlight glass"), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None)?;
    let bg2 = CreateWindowExW(glass_ex | base | WS_EX_NOACTIVATE, CLASS, w!("aroot Spotlight panel glass"), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None)?;
    let fg = CreateWindowExW(WS_EX_LAYERED | base, CLASS, w!("Spotlight"), WS_POPUP, 0, 0, 1, 1, Some(bg), None, Some(hinst.into()), None)?;
    shell::exclude_from_peek(bg);
    shell::exclude_from_peek(bg2);
    shell::exclude_from_peek(fg);
    FG.store(fg.0 as isize, std::sync::atomic::Ordering::Relaxed);
    let edit = tf::create_edit(fg, true, Some(edit_proc))?;
    SendMessageW(edit, EM_LIMITTEXT, Some(WPARAM(400)), None);
    let view = View::new(*pal, s)?;
    // The field is dark glass in both appearances (a contrast theme keeps its own colours).
    let mut host = GlassHost::new(bd, bg, view.fpal.dark);
    host.set_look(backdrop::Look::Large);
    let mut host2 = GlassHost::new(bd, bg2, pal.dark);
    host2.set_look(backdrop::Look::Large);
    Ok(Spot {
        view,
        host,
        host2,
        bg,
        bg2,
        panel_on: false,
        fg,
        edit,
        font: HFONT::default(),
        font_s: 0.0,
        engine: Engine::new(fg, WM_SPOT_RESULTS),
        icons: None,
        pending_icons: HashSet::new(),
        anim_timer: false,
        gx: 0,
        gy: 0,
        mon: RECT::default(),
        max_list: 0.0,
        fade: Fade::None,
        open: false,
        shown: false,
        h_from: 0.0,
        h_to: 0.0,
        h_t0: None,
        gen: 0,
        rows_gen: 0,
        last_mouse: (i32::MIN, i32::MIN),
        pressed: None,
        drag_anchor: None,
        launch: None,
        sync_queued: false,
        snap_gen: 0,
        ask_seq: 0,
    })
}

impl Spot {
    pub(super) fn alpha_scale(&self) -> (f32, f32, bool) {
        let reduce = crate::ui::appearance::reduce_motion();
        match self.fade {
            Fade::None => (1.0, 1.0, false),
            Fade::In(t0) => {
                let t = t0.elapsed().as_secs_f32() / FADE_IN;
                let e = ease_out(t);
                (e, if reduce { 1.0 } else { 0.97 + 0.03 * e }, t < 1.0)
            }
            Fade::Out(t0) => {
                let t = t0.elapsed().as_secs_f32() / FADE_OUT;
                let e = ease_out(t);
                (1.0 - e, if reduce { 1.0 } else { 1.0 - 0.02 * e }, t < 1.0)
            }
        }
    }

    pub(super) fn animating(&self) -> bool {
        let v = &self.view;
        self.fade != Fade::None || self.h_t0.is_some() || v.slide.is_some() || v.glide.is_some() || v.fresh_t0.is_some() || v.card.as_ref().is_some_and(|c| c.moving())
    }

    /// Start the frame timer (if anything moves); a frame is drawn on the next tick.
    pub(super) fn ensure_timer(&mut self) {
        if self.animating() && !self.anim_timer {
            self.anim_timer = unsafe { SetTimer(Some(self.fg), TIMER_ANIM, 8, None) } != 0;
        }
    }

    /// Redraw now unless a frame is coming anyway.
    pub(super) fn refresh(&mut self) {
        if !self.shown {
            return;
        }
        if self.animating() {
            self.ensure_timer();
        } else {
            self.draw();
        }
    }

    /// The caret shows again and blinks: the timer runs only while a caret is drawn (open,
    /// focused, no selection), never behind a selection or an unfocused field.
    pub(super) fn restart_caret(&mut self) {
        self.view.caret_on = true;
        unsafe {
            if self.open && self.view.caret_shown() {
                SetTimer(Some(self.fg), TIMER_CARET, tf::blink_ms(), None);
            } else {
                let _ = KillTimer(Some(self.fg), TIMER_CARET);
            }
        }
    }

    /// The glass hosts' appearance: the field always dark; the panel follows the theme, dark
    /// under the answer card.
    pub(super) fn set_hosts_dark(&mut self) {
        let card = self.view.card.is_some() && !self.view.pal.hc;
        self.host.set_dark(self.view.fpal.dark);
        self.host2.set_dark(self.view.pal.dark || card);
    }

    /// Centre the content on the display, the field's top at 30% (24% for the grid), and size
    /// the list so the panel stays above the dock.
    pub(super) fn place(&mut self) {
        let mon = self.mon;
        let s = self.view.s;
        let mh = mon.bottom - mon.top;
        let share = if self.view.grid { TOP_SHARE_GRID } else { TOP_SHARE };
        self.gx = mon.left + (((mon.right - mon.left) as f32 - self.view.w) / 2.0).round() as i32;
        self.gy = mon.top + (mh as f32 * share).round() as i32;
        let work = unsafe {
            let hm = MonitorFromRect(&mon, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(hm, &mut mi);
            mi.rcWork
        };
        // Leave room above the dock at the bottom.
        let pads = (PAD_T + PAD_B) * s;
        let avail = (work.bottom.min(mon.bottom) - self.gy) as f32 - self.view.panel_top() - pads - (96.0 * s);
        let unit = if self.view.grid { CELL_H } else { ROW_H } * s;
        let want = if self.view.grid { 4.6 * CELL_H * s } else { (MAX_ROWS * ROW_H + 2.0 * HEADER_H) * s };
        self.max_list = clampf(want, 2.0 * unit, avail.max(2.0 * unit));
    }

    /// Move the panel towards the height the content needs. `grow_only`: a partial answer (the
    /// index is still coming) never shrinks it, so typing doesn't make the panel pump. `snap`:
    /// no spring (category switches).
    pub(super) fn retarget(&mut self, grow_only: bool, snap: bool) {
        let mut to = self.view.target_h(self.max_list);
        if grow_only {
            to = to.max(self.h_to);
        }
        if (to - self.h_to).abs() < 0.5 && !snap {
            if self.h_t0.is_none() {
                self.view.h = to;
            }
            self.h_to = to;
            return;
        }
        self.h_from = self.view.h;
        self.h_to = to;
        if snap || crate::ui::appearance::reduce_motion() || !self.shown {
            self.view.h = to;
            self.h_t0 = None;
        } else {
            self.h_t0 = Some(Instant::now());
        }
        self.view.scroll = clampf(self.view.scroll, 0.0, self.view.max_scroll());
        self.ensure_timer();
    }

    /// The rows were laid out again: a change between list and grid moves the field (at once,
    /// like a category switch); then the panel goes to its new height.
    pub(super) fn after_rows(&mut self, was_grid: bool, grow_only: bool, snap: bool) {
        let jump = was_grid != self.view.grid;
        if jump {
            self.place();
            self.place_edit();
        }
        self.retarget(grow_only, snap || jump);
    }

    /// Move the answer card towards the size its content needs.
    pub(super) fn retarget_card(&mut self) {
        let to = self.view.card_target(self.max_list);
        let snap = crate::ui::appearance::reduce_motion() || !self.shown;
        let max_scroll = self.view.card_max_scroll();
        let Some(c) = &mut self.view.card else { return };
        if (to.0 - c.to.0).abs() < 0.5 && (to.1 - c.to.1).abs() < 0.5 && c.w > 0.0 {
            return;
        }
        if c.w <= 0.0 || snap {
            // A new card starts as the pill (no growth from nothing).
            c.w = to.0;
            c.h = to.1;
            c.t0 = None;
        } else {
            c.from = (c.w, c.h);
            c.t0 = Some(Instant::now());
        }
        c.to = to;
        c.scroll = clampf(c.scroll, 0.0, max_scroll);
        self.ensure_timer();
    }

    /// Draw and push one frame (the surface holds the tallest height of the running motion).
    pub(super) fn draw(&mut self) {
        let (a, k, _) = self.alpha_scale();
        let v = &mut self.view;
        let m = v.margin;
        let mut tall = v.under_h();
        if v.card.is_none() && self.h_t0.is_some() {
            tall = tall.max(self.h_from.max(self.h_to));
        }
        if let Some(c) = &v.card {
            tall = tall.max(c.to.1);
        }
        let _ = v.surf.resize((v.w + 2.0 * m) as i32, (v.total_h(tall) + 2.0 * m).ceil() as i32);
        v.fit_scroll();
        v.render(k, false);
        v.surf.present(self.fg, self.gx - m as i32, self.gy - m as i32, (a * 255.0).round() as u8);
        // Blur behind: the same shapes, scaled the same way (around the content centre).
        let th = v.total_h(v.under_h());
        let (cx, cy) = (self.gx as f32 + v.w / 2.0, self.gy as f32 + th / 2.0);
        let map = |l: f32, t: f32, r: f32, b: f32| {
            let (x0, y0) = (cx + (l - cx) * k, cy + (t - cy) * k);
            let (x1, y1) = (cx + (r - cx) * k, cy + (b - cy) * k);
            (x0.round() as i32, y0.round() as i32, (x1 - x0).round() as i32, (y1 - y0).round() as i32)
        };
        // Surface pixels -> screen: the surface's top-left is the content origin minus the margin.
        let (ox, oy) = (self.gx as f32 - m, self.gy as f32 - m);
        let under = match v.card_rect() {
            Some(r) => Some((r, (PANEL_R * v.s).min((r.bottom - r.top) / 2.0))),
            None if v.h > 0.5 => {
                let (px, pt_) = (v.panel_x(), m + v.panel_top());
                Some((rf(px, pt_, px + v.panel_w(), pt_ + v.h), (PANEL_R * v.s).min(v.h / 2.0)))
            }
            None => None,
        };
        let fx = v.field_x();
        let (fw, fh) = (v.field_w(), v.field_h());
        let field = map(ox + fx, oy + m, ox + fx + fw, oy + m + fh);
        match under {
            Some((r, radius)) => {
                let (x, y, w, h) = map(ox + r.left, oy + r.top, ox + r.right, oy + r.bottom);
                self.host2.place(x, y, w, h, radius * k, true);
                if !self.panel_on {
                    self.panel_on = true;
                    unsafe {
                        let _ = ShowWindow(self.bg2, SW_SHOWNOACTIVATE);
                    }
                    self.host2.shown();
                }
            }
            None => {
                if self.panel_on {
                    self.panel_on = false;
                    unsafe {
                        let _ = ShowWindow(self.bg2, SW_HIDE);
                    }
                }
            }
        }
        self.host.place(field.0, field.1, field.2, field.3, fh / 2.0 * k, true);
        // `place` raises the blur windows to the top of the topmost band: put the glass content
        // back above them, or the blur covers everything (seen live: an empty blurred pill).
        unsafe {
            let _ = SetWindowPos(self.fg, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        }
        self.host.set_opacity(a);
        self.host2.set_opacity(a);
    }

    /// Animation tick.
    pub(super) fn frame(&mut self) -> FrameEnd {
        if let Some(t0) = self.h_t0 {
            let t = t0.elapsed().as_secs_f32();
            let p = spring(t);
            self.view.h = self.h_from + (self.h_to - self.h_from) * p;
            if (self.h_to - self.view.h).abs() < 0.4 || t > 0.6 {
                self.h_t0 = None;
                self.view.h = self.h_to;
            }
            self.view.scroll = clampf(self.view.scroll, 0.0, self.view.max_scroll());
        }
        if let Some(c) = &mut self.view.card {
            if let Some(t0) = c.t0 {
                let t = t0.elapsed().as_secs_f32();
                c.w = c.from.0 + (c.to.0 - c.from.0) * spring_at(CARD_SPRING_W, t);
                c.h = c.from.1 + (c.to.1 - c.from.1) * spring_at(CARD_SPRING_H, t);
                if t > 0.45 || ((c.to.0 - c.w).abs() < 0.4 && (c.to.1 - c.h).abs() < 0.4) {
                    c.t0 = None;
                    (c.w, c.h) = c.to;
                }
            }
            if c.swap.as_ref().is_some_and(|(_, t0)| t0.elapsed().as_secs_f32() >= SWAP_DELAY + SWAP_IN) {
                c.swap = None;
            }
        }
        let v = &mut self.view;
        if v.slide.is_some_and(|(t0, _)| t0.elapsed().as_secs_f32() >= SLIDE) {
            v.slide = None;
        }
        if v.glide.is_some_and(|(t0, _, _)| t0.elapsed().as_secs_f32() >= GLIDE) {
            v.glide = None;
        }
        if let Some(t0) = v.fresh_t0 {
            let last = v.fresh.values().max().copied().unwrap_or(0) as f32;
            if t0.elapsed().as_secs_f32() >= ROW_FADE + last * ROW_STAGGER {
                v.fresh_t0 = None;
                v.fresh.clear();
            }
        }
        let (_, _, running) = self.alpha_scale();
        if !running {
            match self.fade {
                Fade::Out(_) => {
                    self.fade = Fade::None;
                    return FrameEnd::Hide;
                }
                Fade::In(_) => self.fade = Fade::None,
                Fade::None => {}
            }
        }
        self.draw();
        if self.animating() {
            FrameEnd::More
        } else {
            // The caller kills the timer.
            self.anim_timer = false;
            FrameEnd::Done
        }
    }

    /// The EDIT sits on the field text (after the chip), so the IME's windows appear there.
    pub(super) fn place_edit(&self) {
        let s = self.view.s;
        let eh = (30.0 * s).round();
        unsafe {
            let _ = SetWindowPos(
                self.edit,
                None,
                self.view.text_x() as i32,
                (self.view.margin + (self.view.field_h() - eh) / 2.0) as i32,
                self.view.text_w() as i32,
                eh as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    pub(super) fn prepare_open(&mut self, pal: &Palette, mon: RECT, s: f32, windows: Vec<WinEntry>) -> bool {
        let reopen = self.shown && matches!(self.fade, Fade::Out(_));
        if self.open && !reopen {
            return false;
        }
        self.view.set_palette(*pal);
        self.view.card = None;
        self.set_hosts_dark();
        if (s - self.view.s).abs() >= 0.001 {
            // Icons still loading come at the old size: ask again at the new one.
            self.pending_icons.clear();
        }
        let _ = self.view.set_scale(s);
        // The asker may come and go (an extension's setting): read it per open.
        self.view.ask_label = crate::features::ext::ask_label();
        self.mon = mon;
        self.view.grid = self.view.filter == Filter::Apps;
        self.view.set_width();
        self.place();
        self.open = true;
        self.shown = true;
        // Reduce Motion keeps the fade and drops the scale (`alpha_scale`).
        self.fade = Fade::In(Instant::now());
        self.view.acts = None;
        self.view.slide = None;
        self.view.glide = None;
        self.h_t0 = None;
        // The empty field's categories right away (a remembered query asks again below).
        if self.view.text.trim().is_empty() && self.view.filter == Filter::All {
            self.view.set_sections(Vec::new());
            self.view.selected = None;
        }
        self.h_to = self.view.target_h(self.max_list);
        self.view.h = self.h_to;
        self.view.focused = true;
        self.restart_caret();
        // Fresh windows, the app list, and the remembered query again (files may have changed).
        self.engine.windows(windows);
        self.engine.refresh();
        if !self.view.text.trim().is_empty() || self.view.filter != Filter::All {
            self.gen += 1;
            self.engine.query(self.gen, &self.view.text, self.view.filter);
        }
        unsafe {
            set_click_through(self.fg, false);
            if (self.font_s - s).abs() > 0.001 {
                tf::set_font(&[self.edit], &mut self.font, 22.0 * s, w!("Segoe UI Variable Display"));
                self.font_s = s;
            }
        }
        self.place_edit();
        self.draw();
        self.ensure_timer();
        true
    }

    pub(super) fn begin_close(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        self.pressed = None;
        self.drag_anchor = None;
        unsafe {
            let _ = KillTimer(Some(self.fg), TIMER_CARET);
            set_click_through(self.fg, true);
        }
        self.fade = Fade::Out(Instant::now());
        self.ensure_timer();
    }

    /// After the fade (or at once): hide the windows.
    pub(super) fn hidden(&mut self) {
        self.open = false;
        self.shown = false;
        self.fade = Fade::None;
        self.h_t0 = None;
        self.panel_on = false;
        self.view.acts = None;
        self.view.slide = None;
        self.view.glide = None;
        self.view.fresh_t0 = None;
        self.view.fresh.clear();
        // An answer still coming has nowhere to go.
        self.view.card = None;
        self.engine.idle();
        unsafe {
            let _ = KillTimer(Some(self.fg), TIMER_ANIM);
            let _ = KillTimer(Some(self.fg), TIMER_CARET);
        }
        self.anim_timer = false;
        // Give the memory back while hidden: the pixels (prepare_open draws, and so resizes,
        // before the first present), the loader threads, and every icon except the rows still
        // on the list (the next open shows them on its first frame).
        self.view.surf.release();
        self.icons = None;
        self.pending_icons.clear();
        let px = self.view.icon_px();
        let keep: HashSet<String> = self
            .view
            .rows
            .iter()
            .filter_map(|r| match &r.line {
                Line::Hit(Hit { icon: Icon::Shell(src), .. }) => Some(View::icon_key(src, px)),
                _ => None,
            })
            .collect();
        self.view.bitmaps.retain(|k, _| keep.contains(k));
    }

    pub(super) fn query(&mut self) {
        self.gen += 1;
        let v = &mut self.view;
        if v.text.trim().is_empty() && v.filter == Filter::All {
            let was_grid = v.grid;
            let snap = self.snap_gen == self.gen;
            v.set_sections(Vec::new());
            v.selected = None;
            v.acts = None;
            v.scroll = 0.0;
            self.rows_gen = self.gen;
            self.after_rows(was_grid, false, snap);
        } else {
            self.engine.query(self.gen, &self.view.text, self.view.filter);
        }
    }

    /// Ctrl+1…4, a category row, the chip: the new rows replace the old ones at once.
    pub(super) fn set_filter(&mut self, f: Filter) {
        self.view.filter = if self.view.filter == f { Filter::All } else { f };
        self.view.acts = None;
        self.view.slide = None;
        self.view.glide = None;
        self.view.fresh_t0 = None;
        self.view.fresh.clear();
        self.view.card = None;
        self.set_hosts_dark();
        self.snap_gen = self.gen + 1;
        self.place_edit();
        self.query();
        self.refresh();
    }

    pub(super) fn apply_results(&mut self) {
        let Some(r) = self.engine.take() else { return };
        // Closed (or closing): nothing to show, no icons to load.
        if r.gen != self.gen || !self.open {
            return;
        }
        let same = r.gen == self.rows_gen;
        let snap = r.gen == self.snap_gen;
        let keep = same.then(|| self.view.selected.and_then(|i| self.view.hit(i).map(|h| h.key.clone()))).flatten();
        let old_keys: HashSet<String> = self.view.rows.iter().filter_map(|r| if let Line::Hit(h) = &r.line { Some(h.key.clone()) } else { None }).collect();
        let scroll = self.view.scroll;
        let was_grid = self.view.grid;
        self.view.set_sections(r.sections);
        self.rows_gen = r.gen;
        self.view.selected = keep.and_then(|k| (0..self.view.rows.len()).find(|&i| self.view.hit(i).is_some_and(|h| h.key == k))).or_else(|| self.view.default_sel());
        self.view.scroll = if same { scroll } else { 0.0 };
        if !same {
            // A new answer replaces the action list.
            self.view.acts = None;
            self.view.slide = None;
            self.view.glide = None;
        }
        // Rows that weren't there before fade in, top to bottom (not after a category switch:
        // that content appears in one frame).
        if self.shown && !snap && was_grid == self.view.grid && !crate::ui::appearance::reduce_motion() {
            let mut order = 0;
            let mut fresh = HashMap::new();
            for (i, row) in self.view.rows.iter().enumerate() {
                let new = match &row.line {
                    Line::Hit(h) => !old_keys.contains(&h.key),
                    Line::Header(_) | Line::Category(_) => true,
                };
                if new && order < 14 {
                    fresh.insert(i, order);
                    order += 1;
                }
            }
            // A header stays put when its section was already on screen.
            fresh.retain(|&i, _| match &self.view.rows[i].line {
                Line::Header(_) => self.view.rows.get(i + 1).is_none_or(|n| matches!(&n.line, Line::Hit(h) if !old_keys.contains(&h.key))),
                _ => true,
            });
            if !fresh.is_empty() {
                self.view.fresh = fresh;
                self.view.fresh_t0 = Some(Instant::now());
            }
        }
        self.after_rows(was_grid, !r.complete && !snap, snap);
        self.view.reveal_selected();
        self.request_icons();
        self.refresh();
    }

    pub(super) fn request_icons(&mut self) {
        let px = self.view.icon_px();
        let mut want = Vec::new();
        for r in &self.view.rows {
            if let Line::Hit(Hit { icon: Icon::Shell(src), .. }) = &r.line {
                let key = View::icon_key(src, px);
                if !self.view.bitmaps.contains_key(&key) && !self.pending_icons.contains(&key) {
                    want.push((src.clone(), key));
                }
            }
        }
        if want.is_empty() {
            return;
        }
        let fg = self.fg;
        let loader = self.icons.get_or_insert_with(|| icons::IconLoader::new(fg, WM_SPOT_ICONS));
        for (src, key) in want {
            self.pending_icons.insert(key);
            loader.request(&src, vec![px]);
        }
    }

    pub(super) fn take_icons(&mut self) {
        let rt: ID2D1RenderTarget = (*self.view.surf.rt).clone();
        if self.view.bitmaps.len() > 900 {
            self.view.bitmaps.clear();
        }
        for r in self.icons.as_ref().map(|l| l.drain()).unwrap_or_default() {
            let Some((size, p)) = r.px.into_iter().next() else { continue };
            let key = View::icon_key(&r.req, size);
            // Asked for before a scale change: the request at the new size is on its way.
            if !self.pending_icons.remove(&key) {
                continue;
            }
            let bmp = p.and_then(|p| icons::to_bitmap(&rt, &p));
            self.view.bitmaps.insert(key, bmp);
        }
        self.refresh();
    }

    pub(super) fn selected_hit(&self) -> Option<Hit> {
        match &self.view.acts {
            Some((h, _, _)) => Some(h.clone()),
            None => self.view.selected.and_then(|i| self.view.hit(i).cloned()),
        }
    }

    /// Show the selected result's actions (or go back to the results).
    pub(super) fn toggle_actions(&mut self, on: bool) {
        if on == self.view.acts.is_some() || self.view.card.is_some() {
            return;
        }
        if on {
            let Some(h) = self.view.selected.and_then(|i| self.view.hit(i).cloned()) else { return };
            let rows = actions(&h);
            self.view.acts = Some((h, rows, 0));
        } else {
            self.view.acts = None;
        }
        self.view.glide = None;
        self.view.scroll = 0.0;
        if !crate::ui::appearance::reduce_motion() {
            self.view.slide = Some((Instant::now(), on));
        }
        if !on {
            self.view.reveal_selected();
        }
        self.retarget(false, false);
        self.refresh();
    }

    /// Run `action` on the selected result (or the chosen action row when `action` is None).
    pub(super) fn activate(&mut self, action: Option<Action>) {
        if self.view.card.is_some() {
            return;
        }
        // A category row picks its filter.
        if self.view.acts.is_none() {
            if let Some(Line::Category(f)) = self.view.selected.and_then(|i| self.view.rows.get(i)).map(|r| &r.line) {
                let f = *f;
                self.set_filter(f);
                return;
            }
        }
        let Some(h) = self.selected_hit() else { return };
        let action = match (action, &self.view.acts) {
            (Some(a), _) => a,
            (None, Some((_, rows, i))) => match rows.get(*i) {
                Some(r) => r.action,
                None => return,
            },
            (None, None) => Action::Primary,
        };
        // Only what this result offers (a shortcut for something else does nothing).
        if action != Action::Primary && !actions(&h).iter().any(|r| r.action == action) {
            return;
        }
        // Copies happen here and Spotlight closes; nothing is started.
        match (action, &h.act) {
            (Action::Copy, _) | (Action::Primary, Act::Copy(_)) => {
                let v = if let (Action::Primary, Act::Copy(v)) = (action, &h.act) { v.clone() } else { h.copy.clone() };
                search::copy_text(&v);
                self.begin_close();
                return;
            }
            (Action::Primary, Act::Clip(id)) => {
                self.engine.clip_pick(id);
                self.begin_close();
                return;
            }
            (Action::Primary, Act::Ask(q)) => {
                let q = q.clone();
                self.ask(&q);
                return;
            }
            _ => {}
        }
        if action == Action::Primary && !matches!(h.kind, Kind::Web | Kind::Explorer | Kind::Calc | Kind::Convert | Kind::Dev | Kind::Window) {
            self.engine.used(&h.key);
        }
        self.launch = Some((h, action));
        unsafe {
            let _ = PostMessageW(Some(self.fg), WM_SPOT_LAUNCH, WPARAM(0), LPARAM(0));
        }
        self.begin_close();
    }

    /// Hand `q` to the extension's asker; the answer card opens as a pill.
    pub(super) fn ask(&mut self, q: &str) {
        let q = q.trim();
        if q.is_empty() || self.view.ask_label.is_none() || self.view.card.is_some() {
            return;
        }
        let id = self.ask_seq + 1;
        if !crate::features::ext::ask(id, q) {
            return;
        }
        self.ask_seq = id;
        self.view.acts = None;
        self.view.slide = None;
        self.view.glide = None;
        self.view.card = Some(Card::new(id, q));
        self.set_hosts_dark();
        self.retarget_card();
        self.refresh();
    }

    /// The answer waiting in `ANSWER` (posted by `post_answer`).
    pub(super) fn take_answer(&mut self) {
        let Some(a) = ANSWER.lock().ok().and_then(|mut g| g.take()) else { return };
        let reduce = crate::ui::appearance::reduce_motion();
        let shown = self.shown;
        let Some(c) = self.view.card.as_mut().filter(|c| c.id == a.id) else { return };
        if !a.status.is_empty() && a.status != c.status {
            let old = std::mem::replace(&mut c.status, a.status);
            // The first status replaces the query line the same way.
            let old = if old.is_empty() { c.query.clone() } else { old };
            if shown && !reduce {
                c.swap = Some((old, Instant::now()));
            }
        }
        c.body = a.body;
        c.done = a.done;
        self.retarget_card();
        self.refresh();
    }

    /// Esc on the card: back to the results.
    pub(super) fn close_card(&mut self) -> bool {
        if self.view.card.take().is_none() {
            return false;
        }
        self.set_hosts_dark();
        self.retarget(false, true);
        self.refresh();
        true
    }

    /// Tab: a path entry browses into it; otherwise the inline top hit's title goes into the
    /// field (for things with a name to search for).
    pub(super) fn completion(&self) -> Option<String> {
        if self.view.acts.is_some() || self.view.card.is_some() {
            return None;
        }
        let h = self.view.selected.and_then(|i| self.view.hit(i))?;
        if let Some(c) = &h.complete {
            return Some(c.clone());
        }
        let named = matches!(h.kind, Kind::App | Kind::Window | Kind::Setting | Kind::Command | Kind::Project) || h.kind.is_file();
        let typed = self.view.text.trim();
        (named && !matches!(h.act, Act::Ask(_)) && !typed.is_empty() && !h.name.eq_ignore_ascii_case(typed) && self.view.inline_hint().is_some()).then(|| h.name.clone())
    }
}

pub(super) unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let is_fg = ST.with(|c| c.try_borrow().map(|g| g.as_ref().is_some_and(|s| s.fg == hwnd)).unwrap_or(true));
    if !is_fg {
        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    match msg {
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                // A click elsewhere closes (also while busy: post it).
                if with(|sp| sp.begin_close()).is_none() {
                    let _ = PostMessageW(Some(hwnd), WM_SPOT_HIDE, WPARAM(1), LPARAM(0));
                }
            } else if let Some((_, _, edit)) = wins() {
                let _ = SetFocus(Some(edit));
            }
            return LRESULT(0);
        }
        WM_SETFOCUS => {
            if let Some((_, _, edit)) = wins() {
                let _ = SetFocus(Some(edit));
            }
            return LRESULT(0);
        }
        WM_COMMAND if ((wp.0 >> 16) & 0xFFFF) as u32 == EN_CHANGE => {
            queue_sync();
            return LRESULT(0);
        }
        WM_SPOT_SYNC => {
            sync_from_edit();
            return LRESULT(0);
        }
        WM_SPOT_RESULTS => {
            if with(|sp| sp.apply_results()).is_none() {
                let _ = PostMessageW(Some(hwnd), msg, wp, lp);
            }
            return LRESULT(0);
        }
        WM_SPOT_ICONS => {
            if with(|sp| sp.take_icons()).is_none() {
                let _ = PostMessageW(Some(hwnd), msg, wp, lp);
            }
            return LRESULT(0);
        }
        WM_SPOT_ANSWER => {
            if with(|sp| sp.take_answer()).is_none() {
                let _ = PostMessageW(Some(hwnd), msg, wp, lp);
            }
            return LRESULT(0);
        }
        WM_SPOT_HIDE => {
            with(|sp| sp.begin_close());
            return LRESULT(0);
        }
        WM_SPOT_LAUNCH => {
            // Out of the key handler, while our window still has the foreground: the app we
            // start (or the window we switch to) may take it over.
            if let Some((h, a)) = with(|sp| sp.launch.take()).flatten() {
                perform(&h, a);
            }
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == TIMER_ANIM => {
            match with(|sp| sp.frame()) {
                Some(FrameEnd::More) | None => {}
                Some(FrameEnd::Done) => {
                    let _ = KillTimer(Some(hwnd), TIMER_ANIM);
                }
                Some(FrameEnd::Hide) => hide_now(),
            }
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == TIMER_CARET => {
            with(|sp| {
                sp.view.caret_on = !sp.view.caret_on;
                // Only when a caret is drawn: the field has focus and no selection.
                if sp.view.caret_shown() {
                    sp.refresh();
                } else {
                    let _ = KillTimer(Some(hwnd), TIMER_CARET);
                }
            });
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let beam = with(|sp| {
                // Surface pixels (the surface starts a margin before the content).
                let m = sp.view.margin;
                let (x, y) = ((p.x - sp.gx) as f32 + m, (p.y - sp.gy) as f32 + m);
                let fx = sp.view.field_x();
                x >= sp.view.text_x() - 4.0 && x < fx + sp.view.field_w() && y >= m && y < m + sp.view.field_h()
            })
            .unwrap_or(false);
            SetCursor(LoadCursorW(None, if beam { IDC_IBEAM } else { IDC_ARROW }).ok());
            return LRESULT(1);
        }
        WM_MOUSEWHEEL => {
            let d = ((wp.0 >> 16) & 0xFFFF) as i16 as f32;
            with(|sp| {
                let s = sp.view.s;
                if sp.view.card.is_some() {
                    let max = sp.view.card_max_scroll();
                    if let Some(c) = &mut sp.view.card {
                        c.scroll = clampf(c.scroll - d / 120.0 * 48.0 * s, 0.0, max);
                    }
                } else {
                    let unit = if sp.view.grid { CELL_H * 0.75 } else { ROW_H * 1.5 };
                    sp.view.scroll_by(-d / 120.0 * unit * s);
                }
                sp.refresh();
            });
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            // A right-click on a result shows its actions (the context menu, macOS-style).
            let (x, y) = xy(lp);
            with(|sp| {
                if sp.view.acts.is_none() {
                    if let Some(r) = sp.view.row_at(x as f32, y as f32).filter(|&r| sp.view.hit(r).is_some()) {
                        sp.view.selected = Some(r);
                        sp.toggle_actions(true);
                    }
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = xy(lp);
            let (fx, fy) = (x as f32, y as f32);
            enum Hitp {
                None,
                Close,
                Chip,
                Caret(u32, bool),
                Word(u32),
            }
            let act = with(|sp| {
                let v = &sp.view;
                let m = v.margin;
                if !v.inside(fx, fy) {
                    return Hitp::Close;
                }
                if fy < m + v.field_h() {
                    if v.chip_rect().is_some_and(|c| fx >= c.left && fx < c.right) {
                        return Hitp::Chip;
                    }
                    let i = v.index_at(fx);
                    return if msg == WM_LBUTTONDBLCLK { Hitp::Word(i) } else { Hitp::Caret(i, key_down(VK_SHIFT)) };
                }
                if let Some(r) = v.row_at(fx, fy) {
                    sp.view.begin_glide();
                    match &mut sp.view.acts {
                        Some((_, _, i)) => *i = r,
                        None => sp.view.selected = Some(r),
                    }
                    sp.pressed = Some(r);
                    sp.refresh();
                }
                Hitp::None
            })
            .unwrap_or(Hitp::None);
            let edit = wins().map(|w| w.2).unwrap_or_default();
            match act {
                Hitp::Close => close(),
                // Clicking the chip removes the filter.
                Hitp::Chip => {
                    with(|sp| sp.set_filter(Filter::All));
                }
                Hitp::Caret(i, extend) => {
                    let anchor = if extend { with(|sp| if sp.view.caret == sp.view.sel.0 { sp.view.sel.1 } else { sp.view.sel.0 }).unwrap_or(i) } else { i };
                    with(|sp| sp.drag_anchor = Some(anchor));
                    SendMessageW(edit, EM_SETSEL, Some(WPARAM(anchor as usize)), Some(LPARAM(i as isize)));
                    SetCapture(hwnd);
                    sync_from_edit();
                    with(|sp| sp.view.caret = i);
                }
                Hitp::Word(i) => {
                    let (text, _, _) = edit_text(edit);
                    let t: Vec<u16> = text.encode_utf16().collect();
                    let (a, b) = tf::word_at(&t, i as usize);
                    tf::set_sel(edit, a, b as isize);
                    sync_from_edit();
                }
                Hitp::None => {}
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lp);
            let edit = wins().map(|w| w.2).unwrap_or_default();
            let drag = with(|sp| {
                if let Some(anchor) = sp.drag_anchor {
                    return Some((anchor, sp.view.index_at(x as f32)));
                }
                // Hover selects, but only when the pointer itself moved (not the list under it).
                if (x, y) != sp.last_mouse {
                    sp.last_mouse = (x, y);
                    if let Some(r) = sp.view.row_at(x as f32, y as f32) {
                        let cur = match &sp.view.acts {
                            Some((_, _, i)) => Some(*i),
                            None => sp.view.selected,
                        };
                        if cur != Some(r) {
                            sp.view.begin_glide();
                            match &mut sp.view.acts {
                                Some((_, _, i)) => *i = r,
                                None => sp.view.selected = Some(r),
                            }
                            sp.refresh();
                        }
                    }
                }
                None
            })
            .flatten();
            if let Some((a, i)) = drag {
                SendMessageW(edit, EM_SETSEL, Some(WPARAM(a as usize)), Some(LPARAM(i as isize)));
                sync_from_edit();
                with(|sp| sp.view.caret = i);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lp);
            let was_drag = with(|sp| sp.drag_anchor.take().is_some()).unwrap_or(false);
            if was_drag {
                let _ = ReleaseCapture();
                return LRESULT(0);
            }
            with(|sp| {
                let p = sp.pressed.take();
                if p.is_some() && sp.view.row_at(x as f32, y as f32) == p {
                    let a = if sp.view.acts.is_some() { None } else if key_down(VK_CONTROL) { Some(Action::Reveal) } else { Some(Action::Primary) };
                    sp.activate(a);
                }
            });
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}
