//! The windows (two glass hosts + layered content), frames, opening and closing, saving, and the
//! window procedure.

use super::*;
use crate::features::capture as notes;
use crate::ui::widgets::xy;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;

/// A fade in or out under way.
#[derive(Clone, Copy, PartialEq)]
enum Fade {
    None,
    In(Instant),
    Out(Instant),
}

/// A note handed to the worker: enough to put it back.
struct Sent {
    id: u64,
    text: String,
    pick: Option<usize>,
    to: String,
}

pub(super) struct Cap {
    pub view: View,
    pub host: GlassHost,
    pub host2: GlassHost,
    pub bg: HWND,
    pub bg2: HWND,
    pub fg: HWND,
    pub edit: HWND,
    /// The panel's glass window is shown.
    panel_on: bool,
    font: HFONT,
    font_s: f32,
    /// The field's top left on screen.
    gx: i32,
    gy: i32,
    fade: Fade,
    pub open: bool,
    pub shown: bool,
    /// Closing by itself after a save: a key that still arrives brings it back.
    done_close: bool,
    /// TIMER_ANIM's interval (0 = off).
    anim_ms: u32,
    clock: Clock,
    sent: Vec<Sent>,
    /// Notes that could not be written, as they were put back at the start of the field.
    back: String,
    seq: u64,
    pub sync_queued: bool,
    /// The IME writes a word right now.
    pub composing: bool,
    /// The column Up and Down keep to.
    pub goal_x: Option<f32>,
    drag_anchor: Option<u32>,
    pressed: Option<Part>,
    /// WM_MOUSELEAVE is asked for.
    tracking: bool,
}

/// Run `f` on the state unless it is busy (a re-entrant message) or not created.
pub(super) fn with<R>(f: impl FnOnce(&mut Cap) -> R) -> Option<R> {
    ST.with(|c| match c.try_borrow_mut() {
        Ok(mut g) => g.as_mut().map(f),
        Err(_) => None,
    })
}

pub(super) fn wins() -> Option<(HWND, HWND, HWND)> {
    with(|c| (c.bg, c.fg, c.edit))
}

pub(super) unsafe fn create(pal: &Palette, bd: Option<&Backdrop>, s: f32) -> Result<Cap> {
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
    let view = View::new(*pal, s)?;
    let glass_ex = if bd.is_some() { backdrop::EX_STYLE } else { WINDOW_EX_STYLE(0) };
    let base = WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
    let window = |ex, title, owner| CreateWindowExW(ex | base, CLASS, title, WS_POPUP, 0, 0, 1, 1, owner, None, Some(hinst.into()), None);
    let bg = window(glass_ex | WS_EX_NOACTIVATE, w!("aroot Quick Capture glass"), None)?;
    let bg2 = window(glass_ex | WS_EX_NOACTIVATE, w!("aroot Quick Capture panel glass"), None)?;
    let fg = window(WS_EX_LAYERED, w!("Quick Capture"), Some(bg))?;
    for h in [bg, bg2, fg] {
        shell::exclude_from_peek(h);
    }
    let edit = tf::create_text_edit(fg, Some(field::edit_proc))?;
    SendMessageW(edit, EM_LIMITTEXT, Some(WPARAM(TEXT_LIMIT)), None);
    // The field is dark glass in both appearances, the panel follows the theme.
    let mut host = GlassHost::new(bd, bg, view.fpal.dark);
    host.set_look(backdrop::Look::Large);
    let mut host2 = GlassHost::new(bd, bg2, pal.dark);
    host2.set_look(backdrop::Look::Large);
    Ok(Cap {
        view,
        host,
        host2,
        bg,
        bg2,
        fg,
        edit,
        panel_on: false,
        font: HFONT::default(),
        font_s: 0.0,
        gx: 0,
        gy: 0,
        fade: Fade::None,
        open: false,
        shown: false,
        done_close: false,
        anim_ms: 0,
        clock: Clock::new(),
        sent: Vec::new(),
        back: String::new(),
        seq: 0,
        sync_queued: false,
        composing: false,
        goal_x: None,
        drag_anchor: None,
        pressed: None,
        tracking: false,
    })
}

impl Cap {
    pub(super) fn set_hosts_dark(&mut self) {
        self.host.set_dark(self.view.fpal.dark);
        self.host2.set_dark(self.view.pal.dark);
    }

    /// Opacity and scale of the open/close motion; true = it runs.
    fn alpha_scale(&self) -> (f32, f32, bool) {
        let still = crate::ui::appearance::reduce_motion();
        match self.fade {
            Fade::None => (1.0, 1.0, false),
            Fade::In(t0) => {
                let t = t0.elapsed().as_secs_f32() / FADE_IN;
                let e = ease_out(t);
                (e, if still { 1.0 } else { 0.97 + 0.03 * e }, t < 1.0)
            }
            Fade::Out(t0) => {
                let t = t0.elapsed().as_secs_f32() / FADE_OUT;
                let e = ease_out(t);
                (1.0 - e, if still { 1.0 } else { 1.0 - 0.02 * e }, t < 1.0)
            }
        }
    }

    // ------------------------------------------------------------ frames

    fn set_anim(&mut self, ms: u32) {
        if ms == self.anim_ms {
            return;
        }
        unsafe {
            if ms == 0 {
                let _ = KillTimer(Some(self.fg), TIMER_ANIM);
                self.anim_ms = 0;
            } else if SetTimer(Some(self.fg), TIMER_ANIM, ms, None) != 0 {
                self.clock.reset();
                self.anim_ms = ms;
            }
        }
    }

    /// Something changed: redraw, and keep drawing while it moves.
    pub(super) fn refresh(&mut self) {
        if !self.shown {
            return;
        }
        if self.anim_ms != 8 {
            self.draw();
        }
        self.set_anim(8);
    }

    /// Animation tick. true = the fade out is over: hide.
    fn frame(&mut self) -> bool {
        let more = self.view.step(self.clock.dt());
        let (_, _, fading) = self.alpha_scale();
        if !fading {
            if matches!(self.fade, Fade::Out(_)) {
                return true;
            }
            self.fade = Fade::None;
        }
        self.draw();
        // Only a spinner turns: frames at its steps. Nothing: no timer.
        self.set_anim(if more || fading {
            8
        } else if self.view.spinning() {
            spinner::STEP_MS as u32
        } else {
            0
        });
        false
    }

    pub(super) fn draw(&mut self) {
        let (a, k, _) = self.alpha_scale();
        let v = &mut self.view;
        let m = v.margin;
        let _ = v.surf.resize((v.w + 2.0 * m) as i32, (v.tall() + 2.0 * m).ceil() as i32);
        v.render(k, false);
        v.surf.present(self.fg, self.gx - m as i32, self.gy - m as i32, (a * 255.0).round() as u8);
        // The blur behind has the same shapes, scaled the same way.
        let (cx, cy) = (m + v.w / 2.0, m + v.shown_h() / 2.0);
        let (ox, oy) = (self.gx as f32 - m, self.gy as f32 - m);
        let map = |r: D2D_RECT_F| {
            let (x0, y0) = (cx + (r.left - cx) * k, cy + (r.top - cy) * k);
            let (x1, y1) = (cx + (r.right - cx) * k, cy + (r.bottom - cy) * k);
            ((ox + x0).round() as i32, (oy + y0).round() as i32, (x1 - x0).round() as i32, (y1 - y0).round() as i32)
        };
        let f = map(v.field());
        let fr = v.field_r() * k;
        if v.ph.x > 0.5 {
            // The panel comes out of the field as one liquid and pinches off (as in Spotlight).
            let p = map(v.panel_rect());
            let neck = 3.0 * GAP * (1.0 - (v.ph.x / (200.0 * v.s)).clamp(0.0, 1.0));
            let field = (f.0, f.1, f.2, f.3, fr);
            self.host2.place_merged((p.0, p.1, p.2, p.3, v.panel_r() * k), (neck > GAP).then_some(field), neck * k, true);
            if !self.panel_on {
                self.panel_on = true;
                unsafe {
                    let _ = ShowWindow(self.bg2, SW_SHOWNOACTIVATE);
                }
                self.host2.shown();
            }
        } else if std::mem::take(&mut self.panel_on) {
            unsafe {
                let _ = ShowWindow(self.bg2, SW_HIDE);
            }
        }
        self.host.place(f.0, f.1, f.2, f.3, fr, true);
        // `place` raises the glass to the top of the topmost band: the content goes back over it.
        unsafe {
            let _ = SetWindowPos(self.fg, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        }
        self.host.set_opacity(a);
        self.host2.set_opacity(a);
    }

    /// The caret shows again and blinks: the timer runs only while a caret is drawn.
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

    /// Put the EDIT where its own caret meets the drawn one: the IME opens its windows there.
    pub(super) fn align_edit(&self) {
        // (Not under a word the IME is writing.)
        if self.composing || !self.open {
            return;
        }
        let v = &self.view;
        let mut c = POINT::default();
        unsafe {
            if GetFocus() != self.edit || GetCaretPos(&mut c).is_err() {
                return;
            }
            let (x, y, h) = v.caret_at();
            let at = ((v.text_x() + x) as i32 - c.x, (v.text_top() + y) as i32 - c.y);
            let _ = SetWindowPos(self.edit, None, at.0, at.1, v.text_w() as i32, h.ceil() as i32, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    // ------------------------------------------------------------ open, close

    pub(super) fn prepare_open(&mut self, pal: &Palette, mon: RECT, s: f32) {
        self.view.set_palette(*pal);
        self.set_hosts_dark();
        self.view.live = false;
        self.view.targets = notes::targets();
        // A target chosen by hand holds for the note it was chosen for.
        if self.view.text.is_empty() {
            self.view.pick = None;
        }
        let _ = self.view.set_scale(s);
        self.view.settle();
        let p = match self.view.panel.clone() {
            _ if self.view.targets.is_empty() => Panel::Setup,
            // The note that could not be written while nothing was up.
            m @ Panel::Message(_) if !self.view.text.is_empty() => m,
            _ => Panel::None,
        };
        self.view.set_panel(p);
        if !self.sent.is_empty() {
            self.view.writing = Some(Instant::now());
        }
        self.gx = mon.left + (((mon.right - mon.left) as f32 - self.view.w) / 2.0).round() as i32;
        self.gy = mon.top + ((mon.bottom - mon.top) as f32 * TOP_SHARE).round() as i32;
        self.view.focused = true;
        self.pressed = None;
        self.goal_x = None;
        if (self.font_s - s).abs() > 0.001 {
            tf::set_font(&[self.edit], &mut self.font, TEXT_PX * s, w!("Segoe UI Variable Text"));
            self.font_s = s;
        }
        self.come_up();
        self.draw();
        self.view.live = true;
    }

    /// Up, or up again before it was gone.
    fn come_up(&mut self) {
        self.open = true;
        self.shown = true;
        self.done_close = false;
        self.fade = Fade::In(Instant::now());
        unsafe {
            set_click_through(self.fg, false);
        }
        self.restart_caret();
        self.set_anim(8);
    }

    pub(super) fn begin_close(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        self.pressed = None;
        self.drag_anchor = None;
        self.composing = false;
        unsafe {
            let _ = KillTimer(Some(self.fg), TIMER_CARET);
            let _ = KillTimer(Some(self.fg), TIMER_DONE);
            set_click_through(self.fg, true);
        }
        self.fade = Fade::Out(Instant::now());
        self.set_anim(8);
    }

    /// After the fade (or at once): nothing runs and the pixels go; the draft stays.
    pub(super) fn hidden(&mut self) {
        self.open = false;
        self.shown = false;
        self.done_close = false;
        self.fade = Fade::None;
        self.panel_on = false;
        self.drag_anchor = None;
        self.pressed = None;
        self.composing = false;
        self.tracking = false;
        self.view.live = false;
        self.view.settle();
        self.set_anim(0);
        unsafe {
            let _ = KillTimer(Some(self.fg), TIMER_CARET);
            let _ = KillTimer(Some(self.fg), TIMER_DONE);
        }
        self.view.surf.release();
    }

    /// Something is written: the check mark makes room, and the window stays (or comes back, if
    /// it was going by itself).
    pub(super) fn next_note(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.fg), TIMER_DONE);
        }
        if self.view.saved.is_some() || self.view.ghost.is_some() {
            self.view.begin();
        }
        if self.done_close && self.shown {
            self.come_up();
        }
    }

    // ------------------------------------------------------------ targets

    /// Choose target `i` by hand: the text is all text from then on. Returns the length (UTF-16)
    /// of the prefix that chose the target until now: it has done its work and goes.
    pub(super) fn choose(&mut self, i: usize) -> usize {
        let v = &mut self.view;
        let n = v.prefix().map_or(0, |(_, bytes)| v.text[..bytes].encode_utf16().count());
        v.pick = Some(i);
        v.sync();
        self.refresh();
        n
    }

    /// Tab / Shift+Tab, or Up and Down in the list: the list shows, the highlight moves.
    pub(super) fn step_target(&mut self, d: i32) -> usize {
        let n = self.view.targets.len() as i32;
        if n < 2 {
            return 0;
        }
        if *self.view.open_panel() != Panel::Targets {
            self.view.set_panel(Panel::Targets);
        }
        self.choose((self.view.current() as i32 + d).rem_euclid(n) as usize)
    }

    pub(super) fn show_panel(&mut self, p: Panel) {
        self.view.set_panel(p);
        self.refresh();
    }

    // ------------------------------------------------------------ saving

    /// Return. true = the note is on its way: the EDIT gets empty.
    pub(super) fn save(&mut self) -> bool {
        let v = &mut self.view;
        if v.targets.is_empty() {
            if *v.open_panel() == Panel::Setup {
                crate::features::settings::ensure_file();
                shell::open_async(&crate::features::settings::path().to_string_lossy(), None);
                self.begin_close();
            } else {
                self.show_panel(Panel::Setup);
            }
            return false;
        }
        let Some((t, body)) = v.entry().map(|(t, b)| (t.clone(), b.to_string())) else {
            v.refuse();
            self.refresh();
            return false;
        };
        self.seq += 1;
        self.sent.push(Sent { id: self.seq, text: v.text.clone(), pick: v.pick, to: t.name.clone() });
        v.begin();
        v.send();
        self.back.clear();
        v.set_panel(Panel::None);
        unsafe {
            let _ = KillTimer(Some(self.fg), TIMER_DONE);
        }
        notes::save(self.seq, t, body, self.fg, WM_CAP_SAVED);
        true
    }

    /// Notes were written, or not. Returns the text that must go back into the EDIT.
    fn take_saved(&mut self) -> Option<String> {
        let mut back: Option<String> = None;
        for (id, r) in notes::take_saved() {
            let Some(i) = self.sent.iter().position(|s| s.id == id) else { continue };
            let s = self.sent.remove(i);
            if self.sent.is_empty() {
                self.view.writing = None;
            }
            match r {
                Ok(()) => {
                    // (The next note may have been begun meanwhile: no check mark over it.)
                    let idle = self.sent.is_empty() && back.is_none() && self.view.text.is_empty() && !self.composing;
                    if self.open && idle {
                        self.view.done(&s.to);
                        unsafe {
                            SetTimer(Some(self.fg), TIMER_DONE, DONE_MS, None);
                        }
                    }
                }
                Err(why) => {
                    self.view.begin();
                    unsafe {
                        let _ = KillTimer(Some(self.fg), TIMER_DONE);
                    }
                    let now = back.take().unwrap_or_else(|| self.view.text.clone());
                    if now.is_empty() {
                        self.view.pick = s.pick;
                    }
                    let (front, text) = put_back(&self.back, s.text, &now);
                    self.back = front;
                    back = Some(text);
                    self.view.set_panel(Panel::Message(why));
                }
            }
        }
        self.refresh();
        back
    }

    /// The part under the pointer lights up.
    fn hover(&mut self, p: Part) {
        if p != self.view.hot {
            self.view.hot = p;
            self.refresh();
        }
    }
}

/// A note comes back into the field, where `now` stands: after those that came back before it
/// (`before`, if they are still at the start), before what was typed since. (All that came back,
/// the whole text.)
fn put_back(before: &str, note: String, now: &str) -> (String, String) {
    match now.strip_prefix(before).filter(|_| !before.is_empty()) {
        Some(typed) => {
            let front = join(before.to_string(), &note);
            let text = join(front.clone(), typed.trim_start_matches(['\r', '\n']));
            (front, text)
        }
        None => (note.clone(), join(note, now)),
    }
}

/// A note that comes back stands before what was typed since, on lines of its own.
fn join(back: String, now: &str) -> String {
    if now.is_empty() {
        back
    } else {
        format!("{back}\r\n{now}")
    }
}

/// Take the first `n` characters (UTF-16) out of the EDIT; the selection stays on its text.
pub(super) fn drop_front(edit: HWND, n: usize) {
    if n > 0 {
        let (_, a, b) = tf::edit_text(edit);
        tf::set_sel(edit, 0, n as isize);
        tf::replace_sel(edit, "");
        tf::set_sel(edit, (a as usize).saturating_sub(n), (b as isize - n as isize).max(0));
    }
    field::sync_from_edit();
}

/// Return, or a click on the round box.
pub(super) fn save(edit: HWND) {
    // What is in the EDIT counts, also if a key's sync is still on its way.
    field::sync_from_edit();
    if with(|c| c.save()) == Some(true) {
        tf::set_text_end(edit, "");
        field::sync_from_edit();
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
    let edit = || wins().map(|w| w.2).unwrap_or_default();
    match msg {
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                // A click elsewhere closes; the draft stays.
                close();
            } else {
                let _ = SetFocus(Some(edit()));
            }
            return LRESULT(0);
        }
        WM_SETFOCUS => {
            let _ = SetFocus(Some(edit()));
            return LRESULT(0);
        }
        WM_COMMAND if ((wp.0 >> 16) & 0xFFFF) as u32 == EN_CHANGE => {
            field::queue_sync();
            return LRESULT(0);
        }
        WM_CAP_SYNC => {
            field::sync_from_edit();
            return LRESULT(0);
        }
        WM_CAP_SAVED => {
            field::sync_from_edit();
            match with(|c| c.take_saved()) {
                Some(Some(text)) => {
                    tf::set_text_end(edit(), &text);
                    // (The message stays: this is not typing.)
                    let p = with(|c| c.view.open_panel().clone());
                    field::sync_from_edit();
                    with(|c| c.show_panel(p.unwrap_or(Panel::None)));
                }
                Some(None) => {}
                None => {
                    let _ = PostMessageW(Some(hwnd), msg, wp, lp);
                }
            }
            return LRESULT(0);
        }
        WM_CAP_HIDE => {
            with(|c| c.begin_close());
            return LRESULT(0);
        }
        WM_TIMER => {
            match wp.0 {
                TIMER_ANIM => {
                    if with(|c| c.frame()) == Some(true) {
                        hide_now();
                    }
                }
                TIMER_CARET => {
                    with(|c| {
                        c.view.caret_on = !c.view.caret_on;
                        if !c.view.caret_shown() {
                            let _ = KillTimer(Some(hwnd), TIMER_CARET);
                        } else if c.anim_ms != 8 {
                            c.draw();
                        }
                    });
                }
                TIMER_DONE => {
                    let _ = KillTimer(Some(hwnd), TIMER_DONE);
                    // Never under a note that has been begun.
                    let empty = GetWindowTextLengthW(edit()) == 0;
                    with(|c| {
                        if empty && !c.composing && c.sent.is_empty() && *c.view.open_panel() == Panel::None {
                            c.begin_close();
                            c.done_close = true;
                        }
                    });
                }
                _ => return DefWindowProcW(hwnd, msg, wp, lp),
            }
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let beam = with(|c| {
                let m = c.view.margin;
                c.drag_anchor.is_some() || c.view.part_at((p.x - c.gx) as f32 + m, (p.y - c.gy) as f32 + m) == Part::Text
            });
            SetCursor(LoadCursorW(None, if beam == Some(true) { IDC_IBEAM } else { IDC_ARROW }).ok());
            return LRESULT(1);
        }
        WM_MOUSEWHEEL => {
            let d = ((wp.0 >> 16) & 0xFFFF) as i16 as f32;
            with(|c| {
                let v = &mut c.view;
                v.scroll = (v.scroll - d / 120.0 * 60.0 * v.s).clamp(0.0, v.max_scroll());
                c.refresh();
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = xy(lp);
            let (x, y) = (x as f32, y as f32);
            let edit = edit();
            let part = with(|c| {
                let p = c.view.part_at(x, y);
                c.pressed = Some(p);
                p
            });
            match part {
                Some(Part::Outside) => close(),
                Some(Part::Chip) => {
                    with(|c| {
                        let on = *c.view.open_panel() == Panel::Targets;
                        c.show_panel(if on { Panel::None } else { Panel::Targets });
                    });
                }
                Some(Part::Text) => {
                    // The place clicked, and the end that stays for Shift and a click.
                    let Some((i, far)) = with(|c| {
                        c.goal_x = None;
                        (c.view.index_at(x, y), c.view.anchor())
                    }) else {
                        return LRESULT(0);
                    };
                    if msg == WM_LBUTTONDBLCLK {
                        let t: Vec<u16> = tf::edit_text(edit).0.encode_utf16().collect();
                        let (a, b) = tf::word_at(&t, i as usize);
                        tf::set_sel(edit, a, b as isize);
                        field::sync_from_edit();
                    } else {
                        let anchor = if field::key_down(VK_SHIFT) { far } else { i };
                        with(|c| c.drag_anchor = Some(anchor));
                        SetCapture(hwnd);
                        field::select(edit, anchor, i);
                    }
                }
                _ => {}
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lp);
            let (x, y) = (x as f32, y as f32);
            let drag = with(|c| {
                if !std::mem::replace(&mut c.tracking, true) {
                    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    let _ = TrackMouseEvent(&mut t);
                }
                if let Some(a) = c.drag_anchor {
                    return Some((a, c.view.index_at(x, y)));
                }
                c.hover(c.view.part_at(x, y));
                None
            });
            if let Some(Some((a, i))) = drag {
                field::select(edit(), a, i);
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with(|c| {
                c.tracking = false;
                c.hover(Part::Outside);
            });
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            with(|c| c.drag_anchor = None);
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            if with(|c| c.drag_anchor.take().is_some()) == Some(true) {
                let _ = ReleaseCapture();
                return LRESULT(0);
            }
            let (x, y) = xy(lp);
            let hit = with(|c| {
                let p = c.view.part_at(x as f32, y as f32);
                (c.pressed.take() == Some(p)).then_some((p, c.view.targets.is_empty()))
            });
            match hit.flatten() {
                Some((Part::Mark, _)) => save(edit()),
                Some((Part::Row(_), true)) => {
                    with(|c| c.save());
                }
                Some((Part::Row(i), false)) => {
                    let n = with(|c| {
                        let n = c.choose(i);
                        c.show_panel(Panel::None);
                        n
                    });
                    drop_front(edit(), n.unwrap_or(0));
                }
                _ => {}
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_that_comes_back_never_replaces_the_next_one() {
        assert_eq!(join("one".into(), ""), "one");
        assert_eq!(join("one\r\nmore".into(), "two"), "one\r\nmore\r\ntwo");
    }

    #[test]
    fn notes_come_back_in_the_order_they_were_written() {
        let (front, text) = put_back("", "one".into(), "typed since");
        assert_eq!((front.as_str(), text.as_str()), ("one", "one\r\ntyped since"));
        let (front, text) = put_back(&front, "two".into(), &text);
        assert_eq!((front.as_str(), text.as_str()), ("one\r\ntwo", "one\r\ntwo\r\ntyped since"));
        // The first one was changed meanwhile: it counts as typed.
        let (front, text) = put_back("one", "two".into(), "On");
        assert_eq!((front.as_str(), text.as_str()), ("two", "two\r\nOn"));
    }

    /// The hidden EDIT, its keys and a real save, with windows that are never shown.
    #[test]
    fn keys_and_saving_go_through_the_edit() {
        let dir = std::env::temp_dir().join(format!("aroot-capture-ui-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let note = |n: &str| dir.join(n).to_string_lossy().into_owned();
        let target = |p: &str, name: &str, file: String| CaptureTarget { prefix: p.into(), name: name.into(), file };
        // The third one can't be written: its "folder" is a file.
        std::fs::write(dir.join("file"), "x").unwrap();
        let targets = vec![target("i", "Inbox", note("inbox.md")), target("w", "Work", note("work.md")), target("b", "Bad", note("file\\bad.md"))];
        unsafe {
            let mut c = create(&Palette::new(true, 0.25, crate::config::Accent::Auto), None, 1.0).unwrap();
            c.view.targets = targets;
            c.view.settle();
            let edit = c.edit;
            ST.with(|st| *st.borrow_mut() = Some(c));
            let typed = |t: &str| {
                for u in t.encode_utf16() {
                    SendMessageW(edit, WM_CHAR, Some(WPARAM(u as usize)), None);
                }
                field::sync_from_edit();
            };
            let key = |k: VIRTUAL_KEY| {
                SendMessageW(edit, WM_KEYDOWN, Some(WPARAM(k.0 as usize)), None);
                field::sync_from_edit();
            };
            let get = |f: &dyn Fn(&View) -> (String, u32)| with(|c| f(&c.view)).unwrap();
            let state = || get(&|v| (v.text.clone(), v.caret));
            // Lines: as they are drawn, also the end of a wrapped one.
            typed("first");
            tf::replace_sel(edit, "\r\n");
            typed("second");
            assert_eq!(state(), ("first\r\nsecond".into(), 13));
            key(VK_UP);
            assert_eq!(state().1, 5, "the shorter line's end");
            key(VK_DOWN);
            assert_eq!(state().1, 13, "back to the column it came from");
            key(VK_HOME);
            assert_eq!(state().1, 7);
            key(VK_UP);
            key(VK_UP);
            assert_eq!(state().1, 0);
            key(VK_DOWN);
            key(VK_DOWN);
            assert_eq!(state().1, 13);
            // Esc clears, and the text can come back.
            key(VK_ESCAPE);
            assert_eq!(state().0, "");
            SendMessageW(edit, WM_UNDO, None, None);
            field::sync_from_edit();
            assert_eq!(state().0, "first\r\nsecond");
            key(VK_ESCAPE);
            // Tab after a typed prefix: the prefix goes, the next target is chosen, the list shows.
            typed("i note");
            key(VK_TAB);
            assert_eq!(state(), ("note".into(), 4));
            assert_eq!(with(|c| (c.view.pick, c.view.open_panel().clone())), Some((Some(1), Panel::Targets)));
            with(|c| c.open = true);
            typed("s");
            with(|c| c.open = false);
            assert_eq!(with(|c| c.view.open_panel().clone()), Some(Panel::None));
            // Return: written on the worker, the field is free at once.
            key(VK_RETURN);
            assert_eq!(state().0, "");
            typed("next");
            let pump = || {
                for _ in 0..400 {
                    let mut m = MSG::default();
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&m);
                    }
                    if with(|c| c.sent.is_empty()) == Some(true) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                panic!("the worker never answered");
            };
            pump();
            assert_eq!(std::fs::read_to_string(note("work.md")).unwrap(), "# Inbox\n\n- [ ] notes\n");
            assert_eq!(state().0, "next", "what was typed meanwhile stays");
            // A note that can't be written comes back, before the next one.
            tf::set_text_end(edit, "keep me");
            field::sync_from_edit();
            with(|c| c.choose(2));
            key(VK_RETURN);
            typed("later");
            pump();
            assert_eq!(state().0, "keep me\r\nlater");
            assert!(matches!(with(|c| c.view.open_panel().clone()), Some(Panel::Message(_))));
            let (bg, fg, _) = wins().unwrap();
            assert!(!IsWindowVisible(bg).as_bool() && !IsWindowVisible(fg).as_bool());
            let c = ST.with(|st| st.borrow_mut().take()).unwrap();
            let _ = DestroyWindow(c.fg);
            let _ = DestroyWindow(c.bg);
            let _ = DestroyWindow(c.bg2);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
