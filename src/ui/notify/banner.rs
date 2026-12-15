//! One notification banner: a glass window and the layered window that draws it, its slide in
//! and out, the pointer resting on it, the swipe and the close button.
//!
//! Both windows are tool windows that never take the focus (`WS_EX_NOACTIVATE`, and
//! `MA_NOACTIVATE` on a click): a banner never pulls the front app's focus. The content window
//! is owned by the glass window, so it always stays just above it.

use windows::core::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};

use super::*;
use crate::system::shell;
use crate::ui::backdrop::{self, GlassHost};
use crate::ui::motion::{Curve, Spring};

const CLASS: PCWSTR = w!("arootBanner");
/// A macOS banner: 344 pt wide, at least 64 pt high, continuous corners.
pub(super) const WIDTH: f32 = 344.0;
pub(super) const RADIUS: f32 = crate::ui::radii::BANNER;
const MIN_H: f32 = 64.0;
const PAD: f32 = 14.0;
pub(super) const ICON: f32 = 32.0;
/// Icon to text.
const GAP: f32 = 10.0;
/// Room around the body for the glass shadow and the close button.
pub(super) const MARGIN: f32 = 30.0;
/// The close button (shown while the pointer rests on the banner): radius, and its centre's
/// inset from the body's top-left corner (on the corner's curve, overlapping the edge).
const CLOSE_R: f32 = 9.0;
const CLOSE_AT: f32 = 6.0;
/// Body lines shown (the rest ends in "…").
const BODY_LINES: u32 = 2;
const TIMER_DISMISS: usize = 1;
/// Reduce Motion: in and out by a fade this long (s).
const FADE_S: f32 = 0.15;
/// The entry spring (`Curve`): period and bounce. 0.30 s / 0.45 = damping ratio 0.55, ≈ 12 %
/// overshoot, one ≈ 1.4 % rebound, settled in ≈ 400 ms.
const ENTER_S: f32 = 0.30;
const ENTER_BOUNCE: f32 = 0.45;
/// A swipe further than this part of the width (or a quick flick) dismisses the banner.
const SWIPE_FRACTION: f32 = 0.3;
/// Pointer travel (DIP) before a press becomes a swipe.
const SLOP: f32 = 4.0;

/// The banner's type: title (Body semibold 13), body (13), time (Caption 12, secondary).
pub(super) struct Fonts {
    pub title: IDWriteTextFormat,
    pub body: IDWriteTextFormat,
    pub time: IDWriteTextFormat,
    pub glyph: Option<IDWriteTextFormat>,
}

impl Fonts {
    pub fn new(g: &Gfx, s: f32) -> Result<Fonts> {
        let make = |size: f32, weight: DWRITE_FONT_WEIGHT, wrap: bool| -> Result<IDWriteTextFormat> {
            let f = g.text_format_scaled(size * s, s, weight).or_else(|_| g.text_format(size * s, weight))?;
            unsafe {
                let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                let sign = g.dw.CreateEllipsisTrimmingSign(&f).ok();
                let _ = f.SetTrimming(&trim, sign.as_ref());
                let _ = f.SetWordWrapping(if wrap { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP });
            }
            Ok(f)
        };
        let glyph = g.icon_format(ICON * s * 0.55).ok();
        if let Some(f) = &glyph {
            unsafe {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            }
        }
        let time = make(12.0, DWRITE_FONT_WEIGHT_NORMAL, false)?;
        unsafe {
            let _ = time.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
        }
        Ok(Fonts { title: make(13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?, body: make(13.0, DWRITE_FONT_WEIGHT_NORMAL, true)?, time, glyph })
    }
}

/// What a banner says: the title (the app's name when the notification has none) and the body.
fn texts(n: &Note) -> (&str, &str) {
    let title = if n.title.trim().is_empty() { n.app.as_str() } else { n.title.as_str() };
    (title, n.body.trim())
}

fn layout(g: &Gfx, f: &IDWriteTextFormat, t: &str, w: f32, h: f32) -> Option<IDWriteTextLayout> {
    let w16: Vec<u16> = t.encode_utf16().collect();
    unsafe { g.dw.CreateTextLayout(&w16, f, w.max(1.0), h.max(1.0)) }.ok()
}

/// (height, line count) of `t` laid out `w` wide.
fn text_size(g: &Gfx, f: &IDWriteTextFormat, t: &str, w: f32) -> (f32, u32) {
    let Some(l) = layout(g, f, t, w, 1e5) else { return (0.0, 0) };
    let mut m = DWRITE_TEXT_METRICS::default();
    if unsafe { l.GetMetrics(&mut m) }.is_err() {
        return (0.0, 0);
    }
    (m.height, m.lineCount)
}

/// Where the text goes in a body `w` px wide: (left, right).
fn text_x(s: f32, w: f32) -> (f32, f32) {
    ((PAD + ICON + GAP) * s, w - PAD * s)
}

/// The body's height (px) for note `n` at scale `s`: the title line, up to two body lines.
pub(super) fn body_height(g: &Gfx, fonts: &Fonts, n: &Note, s: f32) -> f32 {
    let w = (WIDTH * s).round();
    let (l, r) = text_x(s, w);
    let (title, body) = texts(n);
    let (th, _) = text_size(g, &fonts.title, if title.is_empty() { "A" } else { title }, 1e5);
    let bh = if body.is_empty() {
        0.0
    } else {
        let (h, lines) = text_size(g, &fonts.body, body, r - l);
        if lines == 0 {
            0.0
        } else {
            h / lines as f32 * lines.min(BODY_LINES) as f32 + 1.0 * s
        }
    };
    (2.0 * PAD * s + th + bh).max(MIN_H * s).round()
}

/// Draw one banner at `body` (glass, icon, title, time, body; the close button when hovered).
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn draw(g: &Gfx, rt: &ID2D1RenderTarget, fonts: &Fonts, pal: &Palette, n: &Note, body: D2D_RECT_F, s: f32, hover: bool, close_hot: bool) {
    draw_glass_as(Glass::Regular, g, rt, body, RADIUS * s, s, pal, pal.menu_glass, true);
    let Ok(brush) = rt.CreateSolidColorBrush(&pal.text, None) else { return };
    let h = body.bottom - body.top;
    let w = body.right - body.left;
    // The icon, centred vertically (macOS).
    let ic = ICON * s;
    let iy = body.top + (h - ic) / 2.0;
    draw_icon_tiled(g, rt, &brush, pal, &n.icon, rf(body.left + PAD * s, iy, body.left + PAD * s + ic, iy + ic), fonts.glyph.as_ref());
    let (l, r) = text_x(s, w);
    let (l, r) = (body.left + l, body.left + r);
    let (title, text) = texts(n);
    let (th, _) = text_size(g, &fonts.title, if title.is_empty() { "A" } else { title }, 1e5);
    let (bh_all, lines) = if text.is_empty() { (0.0, 0) } else { text_size(g, &fonts.body, text, r - l) };
    let bh = if lines == 0 { 0.0 } else { bh_all / lines as f32 * lines.min(BODY_LINES) as f32 };
    // Title and body as one block, centred in the body.
    let block = th + if bh > 0.0 { 1.0 * s + bh } else { 0.0 };
    let top = body.top + ((h - block) / 2.0).max(PAD * s * 0.5);
    let when = super::when(n.at.elapsed().as_secs(), n.clock);
    let tw = g.measure(&fonts.time, &when) + 2.0 * s;
    if let Some(lay) = layout(g, &fonts.time, &when, tw, th) {
        brush.SetColor(&pal.text2);
        rt.DrawTextLayout(pt(r - tw, top + 0.5 * s), &lay, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
    }
    if let Some(lay) = layout(g, &fonts.title, title, (r - tw - 8.0 * s - l).max(1.0), th) {
        brush.SetColor(&pal.text);
        rt.DrawTextLayout(pt(l, top), &lay, &brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
    }
    if bh > 0.0 {
        if let Some(lay) = layout(g, &fonts.body, text, r - l, bh + 0.5 * s) {
            brush.SetColor(&pal.text);
            rt.DrawTextLayout(pt(l, top + th + 1.0 * s), &lay, &brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
    }
    if hover {
        draw_close(rt, &brush, pal, close_center(body, s), CLOSE_R * s, s, close_hot, 1.0);
    }
}

fn close_center(body: D2D_RECT_F, s: f32) -> (f32, f32) {
    (body.left + CLOSE_AT * s, body.top + CLOSE_AT * s)
}

/// The close button: a small disc with a hairline and an × (`a`: its opacity; the
/// Notification Center fades it in over a hovered card).
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_close(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, (cx, cy): (f32, f32), r: f32, s: f32, hot: bool, a: f32) {
    let e = D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r, radiusY: r };
    let face = if pal.dark { col(0.24, 0.24, 0.26, a) } else { col(0.97, 0.97, 0.98, a) };
    brush.SetColor(&face);
    rt.FillEllipse(&e, brush);
    if hot {
        brush.SetColor(&with_a(pal.hover, pal.hover.a * a));
        rt.FillEllipse(&e, brush);
    }
    brush.SetColor(&with_a(pal.hairline, pal.hairline.a * a));
    rt.DrawEllipse(&e, brush, 1.0 * s, None);
    let k = r * 0.36;
    brush.SetColor(&with_a(pal.text2, pal.text2.a * a));
    rt.DrawLine(pt(cx - k, cy - k), pt(cx + k, cy + k), brush, 1.4 * s, None);
    rt.DrawLine(pt(cx + k, cy - k), pt(cx - k, cy + k), brush, 1.4 * s, None);
}

struct Press {
    /// Pointer x and the banner's offset at the press; when it last moved (for a flick).
    px: i32,
    x0: f32,
    moved: bool,
    last: (Instant, f32),
    v: f32,
}

pub(super) struct Banner {
    pub note: u64,
    /// The notification it shows (its own copy: drawn again on hover without the list).
    data: Note,
    host: GlassHost,
    fg: HWND,
    surf: Surface,
    fonts: Fonts,
    s: f32,
    pub w: i32,
    pub h: i32,
    /// Offset to the right of its place (px): from off screen to 0 on the way in.
    x: Spring,
    /// The body's top on screen (px).
    y: Spring,
    /// Set into its slot once without a slide (a new banner appears where it belongs).
    fresh: bool,
    alpha: f32,
    /// Reduce Motion: (start, from, to) of the fade.
    fade: Option<(Instant, f32, f32)>,
    leaving: bool,
    /// The offset at which it is off screen.
    gone_x: f32,
    hover: bool,
    close_hot: bool,
    tracking: bool,
    press: Option<Press>,
    /// The dismiss timer runs (only while it is on screen).
    timer: bool,
}

impl Banner {
    pub fn new(g: &Gfx, pal: &Palette, bd: Option<&Backdrop>, n: &Note, place: &Place) -> Result<Banner> {
        let s = place.s;
        let fonts = Fonts::new(g, s)?;
        let w = (WIDTH * s).round() as i32;
        let h = body_height(g, &fonts, n, s) as i32;
        let (bg, fg) = unsafe { create()? };
        let host = GlassHost::new(bd, bg, pal.dark);
        let surf = match Surface::new(g, 1, 1) {
            Ok(x) => x,
            Err(e) => {
                unsafe {
                    let _ = DestroyWindow(fg);
                    let _ = DestroyWindow(bg);
                }
                return Err(e);
            }
        };
        let still = crate::ui::appearance::reduce_motion();
        let gone_x = w as f32 + (16.0 + MARGIN) * s;
        let mut b = Banner {
            note: n.id,
            data: n.clone(),
            host,
            fg,
            surf,
            fonts,
            s,
            w,
            h,
            x: Spring::at(if still { 0.0 } else { gone_x }),
            y: Spring::at(place.top as f32),
            fresh: true,
            alpha: if still { 0.0 } else { 1.0 },
            fade: still.then(|| (Instant::now(), 0.0, 1.0)),
            leaving: false,
            gone_x,
            hover: false,
            close_hot: false,
            tracking: false,
            press: None,
            timer: false,
        };
        b.x.set(0.0);
        b.paint(g, pal);
        b.place_now(place);
        unsafe {
            let _ = ShowWindow(bg, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(fg, SW_SHOWNOACTIVATE);
        }
        b.host.shown();
        b.arm(SHOW_MS);
        Ok(b)
    }

    pub fn owns(&self, h: HWND) -> bool {
        h == self.fg || h == self.host.hwnd
    }

    pub fn leaving(&self) -> bool {
        self.leaving
    }

    pub fn destroy(self) {
        unsafe {
            let _ = KillTimer(Some(self.fg), TIMER_DISMISS);
            if windows::Win32::UI::Input::KeyboardAndMouse::GetCapture() == self.fg {
                let _ = ReleaseCapture();
            }
            let _ = DestroyWindow(self.fg);
            let bg = self.host.hwnd;
            drop(self.host);
            let _ = DestroyWindow(bg);
        }
    }

    pub fn set_dark(&mut self, dark: bool) {
        self.host.set_dark(dark);
    }

    pub fn recover(&mut self, bd: Option<&Backdrop>) {
        self.host.recover(bd);
    }

    /// Its slot in the stack (`jump` = no slide).
    pub fn slot(&mut self, y: i32, jump: bool, place: &Place) {
        self.y.set(y as f32);
        if jump || std::mem::take(&mut self.fresh) {
            self.y = Spring::at(y as f32);
        }
        if jump {
            self.place_now(place);
        }
    }

    /// Leave: slide out to the right (Reduce Motion: fade). `swiped` = it already moves.
    pub fn leave(&mut self, swiped: bool) {
        if self.leaving {
            return;
        }
        self.leaving = true;
        self.disarm();
        self.press = None;
        if crate::ui::appearance::reduce_motion() && !swiped {
            self.fade = Some((Instant::now(), self.alpha, 0.0));
        } else {
            self.x.set(self.gone_x);
        }
    }

    fn arm(&mut self, ms: u32) {
        unsafe {
            SetTimer(Some(self.fg), TIMER_DISMISS, ms, None);
        }
        self.timer = true;
    }

    fn disarm(&mut self) {
        if std::mem::take(&mut self.timer) {
            unsafe {
                let _ = KillTimer(Some(self.fg), TIMER_DISMISS);
            }
        }
    }

    /// One frame: (still moving, off screen for good).
    pub fn step(&mut self, dt: f32, place: &Place) -> (bool, bool) {
        let mut moving = false;
        if self.press.as_ref().is_none_or(|p| !p.moved) {
            // In: an underdamped spring from the right edge (damping ≈ 0.55: ≈ 12 % overshoot past
            // its place, one small rebound, settled in ≈ 400 ms, as measured); out: smooth.
            let curve = if self.leaving { crate::ui::motion::smooth(0.32) } else { Curve::new(ENTER_S, ENTER_BOUNCE).tamed() };
            moving |= self.x.step(curve, dt, 0.3);
        }
        moving |= self.y.step(crate::ui::motion::smooth(0.35), dt, 0.3);
        if let Some((t0, from, to)) = self.fade {
            let t = t0.elapsed().as_secs_f32() / FADE_S;
            self.alpha = from + (to - from) * crate::ui::motion::ease_out(t.min(1.0));
            if t >= 1.0 {
                self.alpha = to;
                self.fade = None;
            } else {
                moving = true;
            }
        }
        self.place_now(place);
        let gone = self.leaving && !moving && (self.alpha <= 0.001 || self.x.x >= self.gone_x - 0.5);
        (moving, gone)
    }

    /// The body's top-left on screen right now.
    fn origin(&self, place: &Place) -> (i32, i32) {
        (place.right - self.w + self.x.x.round() as i32, self.y.x.round() as i32)
    }

    fn place_now(&mut self, place: &Place) {
        let (x, y) = self.origin(place);
        let m = (MARGIN * self.s).ceil() as i32;
        self.host.place(x, y, self.w, self.h, RADIUS * self.s, true);
        self.host.set_opacity(self.alpha);
        self.surf.present(self.fg, x - m, y - m, (self.alpha * 255.0).round() as u8);
    }

    pub fn redraw(&mut self, g: &Gfx, pal: &Palette, n: &Note) {
        self.data = n.clone();
        self.paint(g, pal);
    }

    fn paint(&mut self, g: &Gfx, pal: &Palette) {
        let m = (MARGIN * self.s).ceil();
        if self.surf.resize(self.w + 2 * m as i32, self.h + 2 * m as i32).is_err() {
            return;
        }
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            draw(g, &rt, &self.fonts, pal, &self.data, rf(m, m, m + self.w as f32, m + self.h as f32), self.s, self.hover, self.close_hot);
            let _ = rt.EndDraw(None, None);
        }
    }

    /// The body and the close button on screen.
    fn hit(&self, place: &Place, p: POINT) -> (bool, bool) {
        let (x, y) = self.origin(place);
        let body = p.x >= x && p.x < x + self.w && p.y >= y && p.y < y + self.h;
        let (cx, cy) = close_center(rf(x as f32, y as f32, (x + self.w) as f32, (y + self.h) as f32), self.s);
        let r = (CLOSE_R + 2.0) * self.s;
        let close = self.hover && ((p.x as f32 - cx).powi(2) + (p.y as f32 - cy).powi(2)) <= r * r;
        (body, close)
    }
}

// ---------------------------------------------------------------- windows and input

unsafe fn create() -> Result<(HWND, HWND)> {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst.into(),
        hCursor: arrow_cursor(),
        lpszClassName: CLASS,
        ..Default::default()
    };
    // Fails once the class exists: fine.
    RegisterClassExW(&wc);
    let base = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
    let bg = CreateWindowExW(backdrop::EX_STYLE | base, CLASS, w!("aroot banner glass"), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None)?;
    match CreateWindowExW(WS_EX_LAYERED | base, CLASS, w!("aroot banner"), WS_POPUP, 0, 0, 1, 1, Some(bg), None, Some(hinst.into()), None) {
        Ok(fg) => {
            // Still there while Windows peeks at the desktop.
            shell::exclude_from_peek(bg);
            shell::exclude_from_peek(fg);
            Ok((bg, fg))
        }
        Err(e) => {
            let _ = DestroyWindow(bg);
            Err(e)
        }
    }
}

fn cursor() -> POINT {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    p
}

/// Run `f` on the banner whose content window is `hwnd` (with the drawing resources).
fn on_banner<R>(hwnd: HWND, f: impl FnOnce(&mut Banner, &Gfx, &Palette, &Place) -> R) -> Option<R> {
    with(|st| {
        let g = st.gfx()?;
        let (pal, place) = (st.pal, st.place);
        let b = st.banners.iter_mut().find(|b| b.fg == hwnd)?;
        Some(f(b, &g, &pal, &place))
    })
    .flatten()
}

impl Banner {
    fn on_move(&mut self, g: &Gfx, pal: &Palette, place: &Place, p: POINT) -> bool {
        if !self.tracking {
            self.tracking = true;
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.fg, dwHoverTime: 0 };
            unsafe {
                let _ = TrackMouseEvent(&mut t);
            }
        }
        if let Some(pr) = &mut self.press {
            let dx = (p.x - pr.px) as f32;
            if !pr.moved && dx.abs() > SLOP * self.s {
                pr.moved = true;
            }
            if pr.moved {
                // Right freely; to the left only a little, with resistance.
                let x = pr.x0 + if dx >= 0.0 { dx } else { dx / 4.0 };
                let (t, x_last) = pr.last;
                let dt = t.elapsed().as_secs_f32().max(0.001);
                pr.v = (x - x_last) / dt;
                pr.last = (Instant::now(), x);
                self.x = Spring::at(x);
                self.place_now(place);
            }
            return false;
        }
        if self.leaving {
            return false;
        }
        let (body, close) = self.hit(place, p);
        let hover = body || close;
        if hover != self.hover || close != self.close_hot {
            self.hover = hover;
            self.close_hot = close;
            self.paint(g, pal);
            self.place_now(place);
        }
        // Resting on it keeps it (macOS): the timer starts again once the pointer leaves.
        if hover {
            self.disarm();
        }
        false
    }

    fn on_leave(&mut self, g: &Gfx, pal: &Palette, place: &Place) {
        self.tracking = false;
        if self.press.is_some() {
            return;
        }
        if self.hover || self.close_hot {
            self.hover = false;
            self.close_hot = false;
            self.paint(g, pal);
            self.place_now(place);
        }
        if !self.leaving && !self.timer {
            self.arm(LINGER_MS);
        }
    }

    fn on_down(&mut self, place: &Place, p: POINT) -> bool {
        let (body, close) = self.hit(place, p);
        if self.leaving || !(body || close) {
            return false;
        }
        self.disarm();
        self.press = Some(Press { px: p.x, x0: self.x.x, moved: false, last: (Instant::now(), self.x.x), v: 0.0 });
        true
    }

    /// The button came up: what it means for the app (`NOTIFY_*`, 0 = nothing) and whether
    /// frames are needed.
    fn on_up(&mut self, place: &Place, p: POINT) -> (usize, bool) {
        let Some(pr) = self.press.take() else { return (0, false) };
        if pr.moved {
            let flick = pr.v > 900.0 * self.s;
            if self.x.x > self.w as f32 * SWIPE_FRACTION || flick {
                // Swiped away: it leaves the screen, the notification stays in the list.
                self.x.v = pr.v.max(0.0);
                self.leave(true);
            } else {
                self.x.v = pr.v;
                self.x.set(0.0);
                self.arm(LINGER_MS);
            }
            return (0, true);
        }
        let (body, close) = self.hit(place, p);
        if close {
            (NOTIFY_CLOSE, false)
        } else if body {
            (NOTIFY_OPEN, false)
        } else {
            self.arm(LINGER_MS);
            (0, false)
        }
    }

    /// The mouse was taken away mid-swipe: back into place.
    fn on_capture_lost(&mut self) -> bool {
        match self.press.take() {
            Some(pr) if pr.moved && !self.leaving => {
                self.x.set(0.0);
                self.arm(LINGER_MS);
                true
            }
            _ => false,
        }
    }

    fn on_timer(&mut self) -> bool {
        self.disarm();
        if self.hover || self.press.is_some() || self.leaving {
            return false;
        }
        self.leave(false);
        true
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Never the active window: a click leaves the front app where it is.
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            SetCursor(Some(arrow_cursor()));
            return LRESULT(1);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_CLOSE => return LRESULT(0),
        WM_TIMER if wp.0 == TIMER_DISMISS => {
            let _ = KillTimer(Some(hwnd), TIMER_DISMISS);
            if on_banner(hwnd, |b, _, _, _| b.on_timer()) == Some(true) {
                super::post(NOTIFY_ANIM, 0);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let p = cursor();
            on_banner(hwnd, |b, g, pal, place| b.on_move(g, pal, place, p));
            return LRESULT(0);
        }
        0x02A3 => {
            // WM_MOUSELEAVE
            on_banner(hwnd, |b, g, pal, place| b.on_leave(g, pal, place));
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let p = cursor();
            if on_banner(hwnd, |b, _, _, place| b.on_down(place, p)) == Some(true) {
                SetCapture(hwnd);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let p = cursor();
            let out = on_banner(hwnd, |b, _, _, place| (b.note, b.on_up(place, p)));
            let _ = ReleaseCapture();
            if let Some((id, (what, anim))) = out {
                if anim {
                    super::post(NOTIFY_ANIM, 0);
                }
                if what != 0 {
                    super::post(what, id);
                }
            }
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            if lp.0 != hwnd.0 as isize && on_banner(hwnd, |b, _, _, _| b.on_capture_lost()) == Some(true) {
                super::post(NOTIFY_ANIM, 0);
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}
