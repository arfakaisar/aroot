//! The Notification Center's own elements: a card, a fanned-out stack's header, a muted app, small
//! buttons. All of them can be partly there (`a`), so everything can fade while it moves.

use super::*;
use crate::ui::notify::Icon;

/// A notification card: its app icon's side, icon to text.
const ICON: f32 = 32.0;
const ICON_GAP: f32 = 10.0;
/// Body lines shown (the rest ends in "…").
const LINES: u32 = 2;
/// The app's icon in a header, and the bell on a muted app's row.
const HEAD_ICON: f32 = 16.0;
const MUTED_GLYPH: f32 = 17.0;
/// The bell with a line through it (Segoe Fluent RingerSilent).
const G_MUTED: char = '\u{E7ED}';

/// A card's text, laid out once.
pub(in crate::ui::panel) struct CardText {
    title: Option<IDWriteTextLayout>,
    body: Option<IDWriteTextLayout>,
    when: Option<IDWriteTextLayout>,
    /// "3 more from Backup", on the front card of a stack.
    more: Option<IDWriteTextLayout>,
    title_h: f32,
    body_h: f32,
    when_w: f32,
    /// The card's height, without its "more" line and its actions.
    pub h: f32,
}

/// `CardText` of a notification, as long as nothing it was made from changed.
pub(super) struct Cached {
    pub note: u64,
    when: String,
    more: usize,
    text: Rc<CardText>,
}

#[derive(Clone)]
pub(in crate::ui::panel) struct Card {
    pub r: D2D_RECT_F,
    /// What is above this belongs to the card in front.
    pub clip: f32,
    /// The element it is for the focus ring (0: an edge of a stack) and for the pointer.
    pub id: u32,
    pub hit: u32,
    pub a: f32,
    /// Opacity of what is on it, and of its "3 more" line.
    pub face: f32,
    pub more: f32,
    pub icon: Icon,
    pub text: Option<Rc<CardText>>,
}

#[derive(Clone)]
pub(in crate::ui::panel) enum NcEl {
    Card(Card),
    /// `end`: from there on a card still lies over it (fanning out, closing).
    Head { r: D2D_RECT_F, end: f32, app: Rc<str>, icon: Icon, a: f32 },
    Muted { r: D2D_RECT_F, app: Rc<str>, until: Rc<str>, a: f32 },
    /// A small capsule; without a label a round ×. `end` as in `Head`.
    Button { r: D2D_RECT_F, end: f32, t: Option<&'static str>, id: u32, a: f32 },
    Empty { r: D2D_RECT_F, a: f32 },
}

impl NcEl {
    pub fn rect(&self) -> D2D_RECT_F {
        match self {
            NcEl::Card(c) => rf(c.r.left, c.clip, c.r.right, c.r.bottom),
            NcEl::Head { r, .. } | NcEl::Muted { r, .. } | NcEl::Button { r, .. } | NcEl::Empty { r, .. } => *r,
        }
    }

    /// What Tab reaches and the focus ring goes around.
    pub fn rect_id(&self) -> Option<(D2D_RECT_F, u32)> {
        let id = match self {
            NcEl::Card(c) => c.id,
            NcEl::Button { id, .. } => *id,
            _ => 0,
        };
        (id != 0).then(|| (self.rect(), id))
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<u32> {
        let id = match self {
            NcEl::Card(c) => c.hit,
            NcEl::Button { id, .. } => *id,
            _ => 0,
        };
        (id != 0 && wg::inside(&self.rect(), x, y)).then_some(id)
    }

    pub fn shift(&mut self, d: f32) {
        let r = match self {
            NcEl::Card(c) => {
                c.clip += d;
                &mut c.r
            }
            NcEl::Head { r, end, .. } | NcEl::Button { r, end, .. } => {
                *end += d;
                r
            }
            NcEl::Muted { r, .. } | NcEl::Empty { r, .. } => r,
        };
        r.top += d;
        r.bottom += d;
    }

    /// The icon-font size it draws with at scale `s`.
    pub fn glyph_size(&self, s: f32) -> Option<f32> {
        match self {
            NcEl::Card(_) => Some(ICON * s * 0.55),
            NcEl::Head { .. } => Some(HEAD_ICON * s * 0.55),
            NcEl::Muted { .. } => Some(MUTED_GLYPH * s),
            _ => None,
        }
    }
}

impl Panel {
    /// The text of card `i` of `grp`, from the cache when nothing in it changed.
    pub(super) fn nc_text(&mut self, g: &Gfx, grp: &Group, i: usize) -> Rc<CardText> {
        let n = &grp.notes[i];
        let more = if i == 0 { grp.notes.len() - 1 } else { 0 };
        if let Some(c) = self.nc.texts.iter().find(|c| c.note == n.id && c.when == n.when && c.more == more) {
            return c.text.clone();
        }
        let text = Rc::new(self.nc_lay(g, grp, n, more));
        self.nc.texts.retain(|c| c.note != n.id);
        self.nc.texts.push(Cached { note: n.id, when: n.when.clone(), more, text: text.clone() });
        text
    }

    fn nc_lay(&self, g: &Gfx, grp: &Group, n: &NoteView, more: usize) -> CardText {
        let s = self.s;
        let w = (NC_W - 2.0 * PAD - 2.0 * INNER - ICON - ICON_GAP) * s;
        // (width, height, lines) of a layout as it wraps.
        let size = |l: &IDWriteTextLayout| {
            let mut m = DWRITE_TEXT_METRICS::default();
            unsafe { l.GetMetrics(&mut m) }.ok().map(|_| (m.widthIncludingTrailingWhitespace, m.height, m.lineCount.max(1)))
        };
        let lay = |t: &str, f: Font, a: Align, w: f32, h: f32| {
            let v: Vec<u16> = t.encode_utf16().collect();
            unsafe { g.dw.CreateTextLayout(&v, self.font(f, a)?, w.max(1.0), h.max(1.0)) }.ok()
        };
        let title_h = 17.0 * s;
        let when_w = lay(&n.when, Font::Tiny, Align::Left, 1e4, title_h).and_then(|l| size(&l)).map_or(64.0 * s, |m| m.0.ceil() + 1.0);
        let when = lay(&n.when, Font::Tiny, Align::Right, when_w, title_h);
        let title = if n.title.trim().is_empty() { grp.app.as_str() } else { n.title.as_str() };
        let title = lay(title, Font::BodyBold, Align::Left, w - when_w - 8.0 * s, title_h);
        let (mut body, mut body_h) = (None, 0.0);
        let t = n.body.trim();
        if !t.is_empty() {
            body = lay(t, Font::Small, Align::Left, w, 1e5);
            if let Some(l) = &body {
                unsafe {
                    let _ = l.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                }
                // Its real lines, at most two.
                body_h = size(l).map_or(16.0 * s, |m| (m.1 / m.2 as f32 * m.2.min(LINES) as f32).ceil());
                unsafe {
                    let _ = l.SetMaxHeight(body_h);
                }
            }
        }
        let more = (more > 0).then(|| lay(&format!("{more} more from {}", grp.app), Font::Tiny, Align::Left, w, MORE_H * s)).flatten();
        CardText { title, body, when, more, title_h, body_h, when_w, h: (title_h + body_h + 22.0 * s).max(56.0 * s).round() }
    }

    /// Draw one element. `live` = the current view (hover, press).
    pub(in crate::ui::panel) unsafe fn draw_nc(&self, g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, e: &NcEl, live: bool) {
        let s = self.s;
        let fx = |id: u32| if live { self.fx(id).copied() } else { None };
        let on = |id: u32, at: Option<u32>| if live && id != 0 && at == Some(id) { 1.0 } else { 0.0 };
        let hov = |id: u32| fx(id).map_or(on(id, self.hover), |f| f.hover.max(f.press).clamp(0.0, 1.0));
        let held = |id: u32| fx(id).map_or(on(id, self.pressed), |f| f.press.clamp(0.0, 1.0));
        let glyphs = |size: f32| {
            let key = (size * 10.0) as u32;
            self.glyphs.iter().find(|(k, _)| *k == key).map(|(_, f)| f)
        };
        let label = |t: &str, f: Font, a: Align, r: &D2D_RECT_F| {
            if let Some(fmt) = self.font(f, a) {
                draw_str(rt, t, fmt, r, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
            }
        };
        // Only down to the card that lies over it. true = clipped.
        let under = |end: f32, r: &D2D_RECT_F| {
            let cut = end < r.bottom;
            if cut {
                rt.PushAxisAlignedClip(&rf(r.left, r.top, r.right, end.max(r.top)), D2D1_ANTIALIAS_MODE_ALIASED);
            }
            cut
        };
        match e {
            NcEl::Card(c) => {
                let r = c.r;
                // Only what the card in front leaves free (the 2 px are the contour around it).
                let cut = c.clip > r.top + 0.01;
                if cut {
                    rt.PushAxisAlignedClip(&rf(r.left - 2.0, c.clip, r.right + 2.0, r.bottom + 2.0), D2D1_ANTIALIAS_MODE_ALIASED);
                }
                let rad = crate::ui::radii::CARD * s;
                brush.SetOpacity(c.a);
                platter(g, rt, brush, r, rad, s, pal);
                let h = hov(c.id);
                if h > 0.003 {
                    if pal.hc {
                        // A contrast theme's highlight would hide the text: a border instead.
                        brush.SetColor(&with_a(pal.accent, h));
                        let i = 1.0 * s;
                        rt.DrawRoundedRectangle(&rr(r.left + i, r.top + i, r.right - i, r.bottom - i, rad - i), brush, 2.0 * s, None);
                    } else {
                        // Held: about twice the hover. (The shape `platter` gives the card.)
                        brush.SetColor(&with_a(pal.hover, pal.hover.a * (h + held(c.id))));
                        match g.glass_shape(r, rad).filter(|_| pal.opaque.is_none()) {
                            Some(shape) => rt.FillGeometry(&shape, brush, None),
                            None => rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush),
                        }
                    }
                }
                if let Some(t) = c.text.as_ref().filter(|_| c.face > 0.003) {
                    // A card still growing (or closing) shows as much as it has room for.
                    let short = r.bottom - r.top < t.h + if c.more > 0.003 { MORE_H * s } else { 0.0 } - 0.5;
                    if short {
                        rt.PushAxisAlignedClip(&r, D2D1_ANTIALIAS_MODE_ALIASED);
                    }
                    let a = c.a * c.face;
                    brush.SetOpacity(a);
                    let ic = ICON * s;
                    let (l, right) = (r.left + INNER * s, r.right - INNER * s);
                    let iy = r.top + (t.h - ic) / 2.0;
                    crate::ui::notify::draw_icon_cached(&self.nc_icons, g, rt, brush, pal, &c.icon, rf(l, iy, l + ic, iy + ic), glyphs(ic * 0.55));
                    let l = l + ic + ICON_GAP * s;
                    let y = r.top + (t.h - t.title_h - t.body_h) / 2.0;
                    let text = |lay: &Option<IDWriteTextLayout>, x: f32, y: f32, c: &D2D1_COLOR_F| {
                        if let Some(lay) = lay {
                            brush.SetColor(c);
                            rt.DrawTextLayout(pt(x, y), lay, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
                        }
                    };
                    text(&t.when, right - t.when_w, y + 0.5 * s, &pal.text2);
                    text(&t.title, l, y, &pal.text);
                    text(&t.body, l, y + t.title_h, &pal.text);
                    if c.more > 0.003 {
                        brush.SetOpacity(a * c.more * c.more);
                        text(&t.more, l, r.top + t.h - 7.0 * s, &pal.text2);
                    }
                    if short {
                        rt.PopAxisAlignedClip();
                    }
                }
                if cut {
                    rt.PopAxisAlignedClip();
                }
            }
            NcEl::Head { r, end, app, icon, a } => {
                let cut = under(*end, r);
                brush.SetOpacity(*a);
                let ic = HEAD_ICON * s;
                let (x, y) = (r.left + 6.0 * s, r.top + 5.0 * s);
                crate::ui::notify::draw_icon_cached(&self.nc_icons, g, rt, brush, pal, icon, rf(x, y, x + ic, y + ic), glyphs(ic * 0.55));
                brush.SetColor(&pal.text);
                label(app, Font::BodyBold, Align::Left, &rf(x + ic + 7.0 * s, r.top + 2.0 * s, r.right - 114.0 * s, r.top + 24.0 * s));
                if cut {
                    rt.PopAxisAlignedClip();
                }
            }
            NcEl::Muted { r, app, until, a } => {
                brush.SetOpacity(*a);
                platter(g, rt, brush, *r, crate::ui::radii::CARD * s, s, pal);
                let (l, right) = (r.left + INNER * s, r.right - (INNER + 76.0) * s);
                if let Some(f) = glyphs(MUTED_GLYPH * s) {
                    brush.SetColor(&pal.text2);
                    let mut buf = [0u16; 2];
                    rt.DrawText(G_MUTED.encode_utf16(&mut buf), f, &rf(l, r.top, l + 20.0 * s, r.bottom), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
                let l = l + 30.0 * s;
                brush.SetColor(&pal.text);
                label(app, Font::BodyBold, Align::Left, &rf(l, r.top + 6.0 * s, right, r.top + 23.0 * s));
                brush.SetColor(&pal.text2);
                label(until, Font::Tiny, Align::Left, &rf(l, r.top + 22.0 * s, right, r.top + 37.0 * s));
            }
            NcEl::Button { r, end, t, id, a } => {
                let cut = under(*end, r);
                brush.SetOpacity(*a);
                let mut tf = Matrix3x2::default();
                rt.GetTransform(&mut tf);
                let k = fx(*id).map_or(0.0, |f| f.press.clamp(-0.3, 1.0)) * 0.04;
                let (cx, cy) = wg::center(r);
                if k.abs() > 0.0005 {
                    rt.SetTransform(&wg::scaled_at(&tf, 1.0 - k, cx, cy));
                }
                let h = hov(*id);
                // A contrast theme's highlight takes its own text colour.
                let ink = if pal.hc && h > 0.5 { &pal.on_accent } else { &pal.text };
                match t {
                    Some(t) => {
                        wg::button::draw_glass(rt, brush, r, wg::button::Role::Plain, h, pal);
                        wg::button::contrast_edge(rt, brush, r, pal, s);
                        brush.SetColor(ink);
                        label(t, Font::Small, Align::Center, r);
                    }
                    None => {
                        let rad = (r.bottom - r.top) / 2.0;
                        let ell = D2D1_ELLIPSE { point: pt(cx, cy), radiusX: rad, radiusY: rad };
                        brush.SetColor(&pal.control);
                        rt.FillEllipse(&ell, brush);
                        if h > 0.003 {
                            brush.SetColor(&with_a(pal.hover, pal.hover.a * h));
                            rt.FillEllipse(&ell, brush);
                        }
                        wg::button::contrast_edge(rt, brush, r, pal, s);
                        brush.SetColor(ink);
                        let d = rad * 0.34;
                        rt.DrawLine(pt(cx - d, cy - d), pt(cx + d, cy + d), brush, 1.4 * s, None);
                        rt.DrawLine(pt(cx + d, cy - d), pt(cx - d, cy + d), brush, 1.4 * s, None);
                    }
                }
                rt.SetTransform(&tf);
                if cut {
                    rt.PopAxisAlignedClip();
                }
            }
            NcEl::Empty { r, a } => {
                brush.SetOpacity(*a);
                brush.SetColor(&pal.text2);
                label("No Notifications", Font::Body, Align::Center, r);
            }
        }
        brush.SetOpacity(1.0);
    }
}
