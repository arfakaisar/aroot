//! One notification banner: a glass window and the layered window that draws it, its slide in
//! and out, the pointer resting on it, the swipe, the close button and the row of actions.
//!
//! Actions: what Aroot can do itself. A toast's own buttons and reply field can't be pressed from
//! here (Windows' listener only gives the texts), so nothing on a banner pretends to be one. The
//! same actions are on the cards of the Notification Center, for the keyboard: a banner never has
//! the focus.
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
use crate::ui::motion::{snappy, Curve, Spring};
use crate::ui::widgets::button;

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
/// The pointer rests on the banner: its actions open (a pointer only passing opens nothing).
const TIMER_ACTIONS: usize = 420;
const REST_MS: u32 = 140;
/// The row of actions: how much taller it makes the banner, a button's height, between buttons.
pub(super) const ACTS_H: f32 = 34.0;
const ACT_H: f32 = 24.0;
const ACT_GAP: f32 = 6.0;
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
    /// The actions' labels.
    pub act: IDWriteTextFormat,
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
        let act = make(12.0, DWRITE_FONT_WEIGHT_NORMAL, false)?;
        unsafe {
            let _ = act.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        }
        Ok(Fonts { act, title: make(13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?, body: make(13.0, DWRITE_FONT_WEIGHT_NORMAL, true)?, time, glyph })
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

/// What a banner offers while the pointer rests on it: (label, `NOTIFY_*`).
fn actions(n: &Note) -> Vec<(&'static str, usize)> {
    let mut v = vec![("Mute 1 Hour", NOTIFY_MUTE), ("Dismiss", NOTIFY_CLOSE)];
    if n.opens() {
        v.insert(0, ("Open", NOTIFY_OPEN));
    }
    v
}

/// Action `i` of `n` in a banner whose text ends at `body` (its size without the row).
fn action_rect(body: &D2D_RECT_F, i: usize, n: usize, s: f32) -> D2D_RECT_F {
    let (l, r, gap) = (body.left + PAD * s, body.right - PAD * s, ACT_GAP * s);
    let w = (r - l - (n - 1) as f32 * gap) / n as f32;
    let (x, y) = (l + i as f32 * (w + gap), body.bottom - 3.0 * s);
    rf(x, y, x + w, y + ACT_H * s)
}

/// How the pointer finds a banner: on it, on its close button, its actions open (0..1), the one
/// under the pointer and whether it is held.
#[derive(Clone, Copy, Default)]
pub(super) struct Touch {
    pub hover: bool,
    pub close_hot: bool,
    pub open: f32,
    pub act: Option<usize>,
    pub held: bool,
}

/// Draw one banner at `body` (glass, icon, title, time, body; the close button when hovered, the
/// row of actions below as far as it is open).
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn draw(g: &Gfx, rt: &ID2D1RenderTarget, fonts: &Fonts, pal: &Palette, n: &Note, body: D2D_RECT_F, s: f32, t: Touch) {
    let open = t.open.max(0.0);
    let glass = rf(body.left, body.top, body.right, body.bottom + (ACTS_H * s * open).round());
    draw_glass_as(Glass::Regular, g, rt, glass, RADIUS * s, s, pal, pal.menu_glass, true);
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
    // The actions fade in once there is room for them.
    let k = ((open - 0.35) / 0.65).clamp(0.0, 1.0);
    if k > 0.003 {
        rt.PushAxisAlignedClip(&glass, D2D1_ANTIALIAS_MODE_ALIASED);
        brush.SetOpacity(k);
        let acts = actions(n);
        for (i, (label, _)) in acts.iter().enumerate() {
            let r = action_rect(&body, i, acts.len(), s);
            let hot = t.act == Some(i);
            let c = button::draw_glass(rt, &brush, &r, button::Role::Plain, if hot && t.held { 2.0 } else { hot as u8 as f32 }, pal);
            button::contrast_edge(rt, &brush, &r, pal, s);
            if let Some(lay) = layout(g, &fonts.act, label, r.right - r.left, r.bottom - r.top) {
                // (A contrast theme's highlight takes its own text colour.)
                brush.SetColor(if pal.hc && hot { &pal.on_accent } else { &c });
                rt.DrawTextLayout(pt(r.left, r.top), &lay, &brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
            }
        }
        brush.SetOpacity(1.0);
        rt.PopAxisAlignedClip();
    }
    if t.hover {
        draw_close(rt, &brush, pal, close_center(body, s), CLOSE_R * s, s, t.close_hot, 1.0);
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
    let face = if pal.hc {
        with_a(pal.card, a)
    } else if pal.dark { col(0.24, 0.24, 0.26, a) } else { col(0.97, 0.97, 0.98, a) };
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
    /// The action it landed on.
    act: Option<usize>,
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
    /// The row of actions: 0 closed, 1 open; and the one under the pointer.
    open: Spring,
    act: Option<usize>,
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
            open: Spring::at(0.0),
            act: None,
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

    /// Its height in the stack: with the row of actions as soon as that opens.
    pub fn slot_h(&self) -> i32 {
        self.h + (ACTS_H * self.s * self.open.target).round() as i32
    }

    /// The row of actions is opening or closing.
    pub fn growing(&self) -> bool {
        self.open.x != self.open.target || self.open.v != 0.0
    }

    /// Its height on screen right now.
    fn shown_h(&self) -> i32 {
        self.h + (ACTS_H * self.s * self.open.x.max(0.0)).round() as i32
    }

    /// Open the row of actions, or close it. true = frames needed.
    fn set_open(&mut self, on: bool) -> bool {
        unsafe {
            let _ = KillTimer(Some(self.fg), TIMER_ACTIONS);
        }
        self.open.set(on as u8 as f32);
        self.growing()
    }

    pub fn destroy(self) {
        unsafe {
            let _ = KillTimer(Some(self.fg), TIMER_DISMISS);
            let _ = KillTimer(Some(self.fg), TIMER_ACTIONS);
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
    pub fn step(&mut self, g: Option<&Gfx>, pal: &Palette, dt: f32, place: &Place) -> (bool, bool) {
        let mut moving = false;
        if self.growing() {
            // (The banners below make room on nearly the same curve, `y`.)
            if crate::ui::appearance::reduce_motion() {
                self.open = Spring::at(self.open.target);
            } else {
                self.open.step(snappy(0.35), dt, 0.004);
            }
            if let Some(g) = g {
                self.paint(g, pal);
            }
            moving = true;
        }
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
        self.host.place(x, y, self.w, self.shown_h(), RADIUS * self.s, true);
        self.host.set_opacity(self.alpha);
        self.surf.present(self.fg, x - m, y - m, (self.alpha * 255.0).round() as u8);
    }

    pub fn redraw(&mut self, g: &Gfx, pal: &Palette, n: &Note) {
        self.data = n.clone();
        self.paint(g, pal);
    }

    fn paint(&mut self, g: &Gfx, pal: &Palette) {
        let m = (MARGIN * self.s).ceil();
        // (Its full height from the first frame of the row opening to the last: made once.)
        let row = if self.open.x > 0.0 || self.open.target > 0.0 { (ACTS_H * self.s * 1.1).ceil() as i32 } else { 0 };
        if self.surf.resize(self.w + 2 * m as i32, self.h + row + 2 * m as i32).is_err() {
            return;
        }
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        let held = self.press.as_ref().is_some_and(|p| p.act.is_some() && p.act == self.act && !p.moved);
        let t = Touch { hover: self.hover, close_hot: self.close_hot, open: self.open.x, act: self.act, held };
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            draw(g, &rt, &self.fonts, pal, &self.data, rf(m, m, m + self.w as f32, m + self.h as f32), self.s, t);
            let _ = rt.EndDraw(None, None);
        }
    }

    /// The action at this screen point (once the row is open far enough to be seen).
    fn act_at(&self, place: &Place, p: POINT) -> Option<usize> {
        if self.open.x < 0.6 {
            return None;
        }
        let (x, y) = self.origin(place);
        let body = rf(x as f32, y as f32, (x + self.w) as f32, (y + self.h) as f32);
        let n = actions(&self.data).len();
        (0..n).find(|i| crate::ui::widgets::inside(&action_rect(&body, *i, n, self.s), p.x as f32, p.y as f32))
    }

    /// The body and the close button on screen.
    fn hit(&self, place: &Place, p: POINT) -> (bool, bool) {
        let (x, y) = self.origin(place);
        let body = p.x >= x && p.x < x + self.w && p.y >= y && p.y < y + self.shown_h();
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
        let act = self.act_at(place, p).filter(|_| !close);
        if hover && !self.hover && self.open.target == 0.0 {
            unsafe {
                SetTimer(Some(self.fg), TIMER_ACTIONS, REST_MS, None);
            }
        }
        if hover != self.hover || close != self.close_hot || act != self.act {
            self.hover = hover;
            self.close_hot = close;
            self.act = act;
            self.paint(g, pal);
            self.place_now(place);
        }
        // Resting on it keeps it (macOS): the timer starts again once the pointer leaves.
        if hover {
            self.disarm();
        }
        false
    }

    /// true = frames needed (the actions close).
    fn on_leave(&mut self, g: &Gfx, pal: &Palette, place: &Place) -> bool {
        self.tracking = false;
        if self.press.is_some() {
            return false;
        }
        if self.hover || self.close_hot {
            self.hover = false;
            self.close_hot = false;
            self.act = None;
            self.paint(g, pal);
            self.place_now(place);
        }
        if !self.leaving && !self.timer {
            self.arm(LINGER_MS);
        }
        self.set_open(false)
    }

    /// The pointer still rests on it: its actions open. true = frames needed.
    fn on_rest(&mut self) -> bool {
        self.set_open(self.hover && !self.leaving)
    }

    fn on_down(&mut self, g: &Gfx, pal: &Palette, place: &Place, p: POINT) -> bool {
        let (body, close) = self.hit(place, p);
        if self.leaving || !(body || close) {
            return false;
        }
        self.disarm();
        let act = self.act_at(place, p).filter(|_| !close);
        self.press = Some(Press { act, px: p.x, x0: self.x.x, moved: false, last: (Instant::now(), self.x.x), v: 0.0 });
        if act.is_some() {
            self.act = act;
            self.paint(g, pal);
            self.place_now(place);
        }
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
        let act = self.act_at(place, p);
        if pr.act.is_some() || (act.is_some() && !close) {
            // An action only where the press landed on it too.
            if let Some(i) = act.filter(|_| act == pr.act) {
                return (actions(&self.data)[i].1, false);
            }
            self.act = None;
            self.arm(LINGER_MS);
            (0, false)
        } else if close {
            (NOTIFY_CLOSE, false)
        } else if body {
            (NOTIFY_OPEN, false)
        } else {
            self.arm(LINGER_MS);
            (0, false)
        }
    }

    /// After a press that did nothing: a pointer that went off the banner meanwhile no longer
    /// rests on it (no leave comes for that). true = frames needed.
    fn on_released(&mut self, g: &Gfx, pal: &Palette, place: &Place, p: POINT) -> bool {
        let (body, close) = self.hit(place, p);
        if body || close || self.leaving {
            self.act = self.act_at(place, p).filter(|_| !close);
            self.paint(g, pal);
            self.place_now(place);
            return false;
        }
        self.on_leave(g, pal, place)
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

/// A row of actions opens or closes: the banners below make room.
fn opened() {
    with(|st| st.restack(false));
    super::post(NOTIFY_ANIM, 0);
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
        WM_TIMER if wp.0 == TIMER_ACTIONS => {
            let _ = KillTimer(Some(hwnd), TIMER_ACTIONS);
            if on_banner(hwnd, |b, _, _, _| b.on_rest()) == Some(true) {
                opened();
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
            if on_banner(hwnd, |b, g, pal, place| b.on_leave(g, pal, place)) == Some(true) {
                opened();
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let p = cursor();
            if on_banner(hwnd, |b, g, pal, place| b.on_down(g, pal, place, p)) == Some(true) {
                SetCapture(hwnd);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let p = cursor();
            let out = on_banner(hwnd, |b, _, _, place| (b.note, b.on_up(place, p)));
            let _ = ReleaseCapture();
            if out.is_some_and(|(_, (what, _))| what == 0) && on_banner(hwnd, |b, g, pal, place| b.on_released(g, pal, place, p)) == Some(true) {
                opened();
            }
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
                let p = cursor();
                if on_banner(hwnd, |b, g, pal, place| b.on_released(g, pal, place, p)) == Some(true) {
                    opened();
                }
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

    fn note(origin: Origin) -> Note {
        Note { id: 1, group: "a".into(), app: "A".into(), title: "T".into(), body: String::new(), icon: Icon::Glyph(super::super::G_BELL, super::super::BLUE), origin, at: Instant::now(), clock: (9, 41), day: 0 }
    }

    #[test]
    fn a_banner_only_offers_what_works() {
        let what = |o| actions(&note(o)).iter().map(|a| a.1).collect::<Vec<_>>();
        assert_eq!(what(Origin::Toast(3)), [NOTIFY_OPEN, NOTIFY_MUTE, NOTIFY_CLOSE]);
        // A script's note opens nothing.
        assert_eq!(what(Origin::Aroot(Act::None)), [NOTIFY_MUTE, NOTIFY_CLOSE]);
    }

    #[test]
    fn the_actions_fit_the_row_they_open() {
        for s in [1.0, 1.25, 1.5, 3.0] {
            for n in [2, 3] {
                let body = rf(0.0, 0.0, 344.0 * s, 60.0 * s);
                let row: Vec<_> = (0..n).map(|i| action_rect(&body, i, n, s)).collect();
                assert!(row[0].left >= PAD * s - 0.01 && row[n - 1].right <= body.right - PAD * s + 0.01);
                assert!(row.windows(2).all(|r| r[1].left - r[0].right > ACT_GAP * s - 0.01));
                // Inside the grown glass, with room below.
                assert!(row[0].bottom < body.bottom + (ACTS_H - 6.0) * s);
            }
        }
    }
}
