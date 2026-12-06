//! The windows (glass host + layered content), frames, opening and closing, results and icons coming in, and the window procedure.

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
    let fg = CreateWindowExW(WS_EX_LAYERED | base, CLASS, w!("Spotlight"), WS_POPUP, 0, 0, 1, 1, Some(bg), None, Some(hinst.into()), None)?;
    shell::exclude_from_peek(bg);
    shell::exclude_from_peek(fg);
    let edit = tf::create_edit(fg, true, Some(edit_proc))?;
    SendMessageW(edit, EM_LIMITTEXT, Some(WPARAM(400)), None);
    let mut host = GlassHost::new(bd, bg, pal.dark);
    host.set_look(backdrop::Look::Large);
    let view = View::new(*pal, s)?;
    Ok(Spot {
        view,
        host,
        bg,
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
        self.fade != Fade::None || self.h_t0.is_some() || v.slide.is_some() || v.glide.is_some() || v.fresh_t0.is_some()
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

    /// Move the glass towards the height the content needs. `grow_only`: a partial answer (the
    /// index is still coming) never shrinks it, so typing doesn't make the glass pump.
    pub(super) fn retarget(&mut self, grow_only: bool) {
        let mut to = self.view.target_h(self.max_list);
        if grow_only {
            to = to.max(self.h_to);
        }
        if (to - self.h_to).abs() < 0.5 {
            if self.h_t0.is_none() {
                self.view.h = to;
            }
            self.h_to = to;
            return;
        }
        self.h_from = self.view.h;
        self.h_to = to;
        if crate::ui::appearance::reduce_motion() || !self.shown {
            self.view.h = to;
            self.h_t0 = None;
        } else {
            self.h_t0 = Some(Instant::now());
        }
        self.ensure_timer();
    }

    /// Draw and push one frame (the surface holds the tallest height of the running motion).
    pub(super) fn draw(&mut self) {
        let (a, k, _) = self.alpha_scale();
        let v = &mut self.view;
        let m = v.margin;
        let tall = v.h.max(if self.h_t0.is_some() { self.h_from.max(self.h_to) } else { 0.0 });
        let _ = v.surf.resize((v.w + 2.0 * m) as i32, (tall + 2.0 * m).ceil() as i32);
        v.fit_scroll();
        v.render(k, false);
        v.surf.present(self.fg, self.gx - m as i32, self.gy - m as i32, (a * 255.0).round() as u8);
        // Blur behind: the same shape, scaled the same way.
        let (gw, gh) = (v.w * k, v.h * k);
        let cx = self.gx as f32 + v.w / 2.0;
        let cy = self.gy as f32 + v.h / 2.0;
        let (x, y) = ((cx - gw / 2.0).round() as i32, (cy - gh / 2.0).round() as i32);
        self.host.place(x, y, gw.round() as i32, gh.round() as i32, v.field_h() / 2.0 * k, true);
        // `place` raises the blur window to the top of the topmost band: put the glass content
        // back above it, or the blur covers everything (seen live: an empty blurred pill).
        unsafe {
            let _ = SetWindowPos(self.fg, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        }
        self.host.set_opacity(a);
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
        let v = &mut self.view;
        if v.slide.is_some_and(|(t0, _)| t0.elapsed().as_secs_f32() >= SLIDE) {
            v.slide = None;
        }
        if v.glide.is_some_and(|(t0, _)| t0.elapsed().as_secs_f32() >= GLIDE) {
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
        self.view.pal = *pal;
        self.host.set_dark(pal.dark);
        if (s - self.view.s).abs() >= 0.001 {
            // Icons still loading come at the old size: ask again at the new one.
            self.pending_icons.clear();
        }
        let _ = self.view.set_scale(s);
        // Centred on the menu bar's monitor, the field's top ~22% down.
        let mh = mon.bottom - mon.top;
        self.gx = mon.left + ((mon.right - mon.left) as f32 - self.view.w).round() as i32 / 2;
        self.gy = mon.top + (mh as f32 * TOP_SHARE).round() as i32;
        let work = unsafe {
            let hm = MonitorFromRect(&mon, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(hm, &mut mi);
            mi.rcWork
        };
        // Leave room above the dock at the bottom.
        let avail = (work.bottom.min(mon.bottom) - self.gy) as f32 - self.view.field_h() - (96.0 * s);
        self.max_list = clampf((MAX_ROWS * ROW_H + 2.0 * HEADER_H) * s, 3.0 * ROW_H * s, avail.max(3.0 * ROW_H * s));
        self.open = true;
        self.shown = true;
        // Reduce Motion keeps the fade and drops the scale (`alpha_scale`).
        self.fade = Fade::In(Instant::now());
        self.view.acts = None;
        self.view.slide = None;
        self.view.glide = None;
        self.h_t0 = None;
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

    /// After the fade (or at once): hide both windows.
    pub(super) fn hidden(&mut self) {
        self.open = false;
        self.shown = false;
        self.fade = Fade::None;
        self.h_t0 = None;
        self.view.acts = None;
        self.view.slide = None;
        self.view.glide = None;
        self.view.fresh_t0 = None;
        self.view.fresh.clear();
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
        let keep: HashSet<&str> = self
            .view
            .rows
            .iter()
            .filter_map(|r| match &r.line {
                Line::Hit(Hit { icon: Icon::Shell(src), .. }) => Some(src.as_str()),
                _ => None,
            })
            .collect();
        self.view.bitmaps.retain(|k, _| keep.contains(k.as_str()));
    }

    pub(super) fn query(&mut self) {
        self.gen += 1;
        let v = &mut self.view;
        if v.text.trim().is_empty() && v.filter == Filter::All {
            v.set_sections(Vec::new());
            v.selected = None;
            v.acts = None;
            self.rows_gen = self.gen;
            self.retarget(false);
        } else {
            self.engine.query(self.gen, &self.view.text, self.view.filter);
        }
    }

    pub(super) fn set_filter(&mut self, f: Filter) {
        self.view.filter = if self.view.filter == f { Filter::All } else { f };
        self.view.acts = None;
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
        let keep = same.then(|| self.view.selected.and_then(|i| self.view.hit(i).map(|h| h.key.clone()))).flatten();
        let old_keys: HashSet<String> = self.view.rows.iter().filter_map(|r| if let Line::Hit(h) = &r.line { Some(h.key.clone()) } else { None }).collect();
        let scroll = self.view.scroll;
        self.view.set_sections(r.sections);
        self.rows_gen = r.gen;
        self.view.selected = keep
            .and_then(|k| (0..self.view.rows.len()).find(|&i| self.view.hit(i).is_some_and(|h| h.key == k)))
            .or_else(|| self.view.first_hit());
        self.view.scroll = if same { scroll } else { 0.0 };
        if !same {
            // A new answer replaces the action list.
            self.view.acts = None;
            self.view.slide = None;
            self.view.glide = None;
        }
        // Rows that weren't there before fade in, top to bottom.
        if self.shown && !crate::ui::appearance::reduce_motion() {
            let mut order = 0;
            let mut fresh = HashMap::new();
            for (i, row) in self.view.rows.iter().enumerate() {
                let new = match &row.line {
                    Line::Hit(h) => !old_keys.contains(&h.key),
                    Line::Header(_) => true,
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
        self.retarget(!r.complete);
        self.view.reveal_selected();
        self.request_icons();
        self.refresh();
    }

    pub(super) fn request_icons(&mut self) {
        let px = self.view.icon_px();
        let mut want = Vec::new();
        for r in &self.view.rows {
            if let Line::Hit(Hit { icon: Icon::Shell(src), .. }) = &r.line {
                if !self.view.bitmaps.contains_key(src) && !self.pending_icons.contains(src) {
                    want.push(src.clone());
                }
            }
        }
        if want.is_empty() {
            return;
        }
        let fg = self.fg;
        let loader = self.icons.get_or_insert_with(|| icons::IconLoader::new(fg, WM_SPOT_ICONS));
        for src in want {
            self.pending_icons.insert(src.clone());
            loader.request(&src, vec![px]);
        }
    }

    pub(super) fn take_icons(&mut self) {
        let rt: ID2D1RenderTarget = (*self.view.surf.rt).clone();
        if self.view.bitmaps.len() > 600 {
            self.view.bitmaps.clear();
        }
        let px = self.view.icon_px();
        for r in self.icons.as_ref().map(|l| l.drain()).unwrap_or_default() {
            let Some((size, p)) = r.px.into_iter().next() else { continue };
            // Asked for before a scale change: the request at the new size is on its way.
            if size != px {
                continue;
            }
            self.pending_icons.remove(&r.req);
            let bmp = p.and_then(|p| icons::to_bitmap(&rt, &p));
            self.view.bitmaps.insert(r.req, bmp);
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
        if on == self.view.acts.is_some() {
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
        self.retarget(false);
        self.refresh();
    }

    /// Run `action` on the selected result (or the chosen action row when `action` is None).
    pub(super) fn activate(&mut self, action: Option<Action>) {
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

    /// Tab on a path entry: put it into the field (browse into a folder).
    pub(super) fn completion(&self) -> Option<String> {
        if self.view.acts.is_some() {
            return None;
        }
        self.view.selected.and_then(|i| self.view.hit(i)).and_then(|h| h.complete.clone())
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
                let (x, y) = ((p.x - sp.gx) as f32, (p.y - sp.gy) as f32);
                x >= sp.view.text_x() - sp.view.margin - 4.0 && x < sp.view.w && y >= 0.0 && y < sp.view.field_h()
            })
            .unwrap_or(false);
            SetCursor(LoadCursorW(None, if beam { IDC_IBEAM } else { IDC_ARROW }).ok());
            return LRESULT(1);
        }
        WM_MOUSEWHEEL => {
            let d = ((wp.0 >> 16) & 0xFFFF) as i16 as f32;
            with(|sp| {
                sp.view.scroll_by(-d / 120.0 * ROW_H * 1.5 * sp.view.s);
                sp.refresh();
            });
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            // A right-click on a result shows its actions (the context menu, macOS-style).
            let (_, y) = xy(lp);
            with(|sp| {
                if sp.view.acts.is_none() {
                    if let Some(r) = sp.view.row_at(y as f32) {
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
                let inside = fx >= m && fx < m + v.w && fy >= m && fy < m + v.h;
                if !inside {
                    return Hitp::Close;
                }
                if fy < m + v.field_h() {
                    if v.filter != Filter::All && fx < v.text_x() - 4.0 && fx > m + TEXT_X * v.s {
                        return Hitp::Chip;
                    }
                    let i = v.index_at(fx);
                    return if msg == WM_LBUTTONDBLCLK { Hitp::Word(i) } else { Hitp::Caret(i, key_down(VK_SHIFT)) };
                }
                if let Some(r) = v.row_at(fy) {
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
                    if let Some(r) = sp.view.row_at(y as f32) {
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
            let (_, y) = xy(lp);
            let was_drag = with(|sp| sp.drag_anchor.take().is_some()).unwrap_or(false);
            if was_drag {
                let _ = ReleaseCapture();
                return LRESULT(0);
            }
            with(|sp| {
                let p = sp.pressed.take();
                if p.is_some() && sp.view.row_at(y as f32) == p {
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
