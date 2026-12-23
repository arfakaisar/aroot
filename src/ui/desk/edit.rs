//! Edit Widget… (macOS: the card that opens for a widget's own options): a city for a Clock or a
//! Weather widget, one heading of the calendar note for Calendar and Month. A small window next
//! to the widget that closes with Done, Esc, or when anything else is clicked. A choice counts at
//! once: it goes to the app (`DESK_EDITED`, `take_edits`), which saves it and syncs the widgets.
//!
//! The window exists only while it is open; its timers are the fade in and the caret. Only a city
//! typed for the weather and confirmed with Return is sent anywhere (`weather::search`, on a
//! worker).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::DefSubclassProc;

use super::draw::text;
use super::*;
use crate::system::weather::Place;
use crate::system::zones::{self, City};
use crate::ui::dialog::shared_gfx;
use crate::ui::widgets::{self as wg, button, inside, segmented, text_field as tf, xy};
use crate::ui::{radii, textsize};

const CLASS_EDIT: PCWSTR = w!("arootDeskEdit");
/// The field's text or selection changed.
const WM_SYNC: u32 = WM_APP + 300;
/// The cities looked for are in `FOUND`.
const WM_FOUND: u32 = WM_APP + 301;
const WM_CLOSE_EDITOR: u32 = WM_APP + 302;
const TIMER_FADE: usize = 1;
const TIMER_CARET: usize = 2;

/// Measures, DIP.
const W: f32 = 300.0;
const PAD: f32 = 16.0;
const FIELD_H: f32 = 28.0;
const ROW_H: f32 = 28.0;
const BTN_W: f32 = 72.0;
const SEG_W: f32 = 176.0;
/// Room around the body for its shadow.
const SHADOW: f32 = 40.0;
/// Between the widget and the window.
const GAP: f32 = 10.0;
/// Longest city name taken.
const NAME_MAX: usize = 80;

// ---------------------------------------------------------------- choices on their way to the app

/// The options of the widget with this `DeskItem::id` were changed; they were `was`.
pub struct Edit {
    pub id: u32,
    pub was: DeskOpt,
    pub opt: DeskOpt,
}

static EDITS: Mutex<Vec<Edit>> = Mutex::new(Vec::new());
type Answer = std::result::Result<Vec<Place>, String>;
/// Answer to the search with this number.
static FOUND: Mutex<Option<(u32, Answer)>> = Mutex::new(None);
/// The newest search, of whichever window.
static SEARCH: AtomicU32 = AtomicU32::new(0);

/// A number for a new search (or for none: every answer still on its way is too old).
fn next_search() -> u32 {
    SEARCH.fetch_add(1, Ordering::SeqCst) + 1
}

/// The answer to search `n` is in; false = there is a newer search, it is dropped.
fn answered(n: u32, r: Answer) -> bool {
    let mut slot = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    let newest = SEARCH.load(Ordering::SeqCst) == n;
    if newest {
        *slot = Some((n, r));
    }
    newest
}

/// The answer to search `n`, once.
fn answer_to(n: u32) -> Option<Answer> {
    FOUND.lock().unwrap_or_else(|e| e.into_inner()).take_if(|(k, _)| *k == n).map(|(_, r)| r)
}

fn send(e: Edit) {
    EDITS.lock().unwrap_or_else(|e| e.into_inner()).push(e);
    post(DESK_EDITED, -1);
}

/// The choices made since the last call, in order.
pub fn take_edits() -> Vec<Edit> {
    std::mem::take(&mut *EDITS.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Let the user choose the note of the Reminders widget `id` (its only option: Windows' Open
/// dialog).
pub fn choose_note(id: u32, was: &DeskOpt) {
    let was = was.clone();
    let file = was.file.clone();
    crate::system::pick::note(&file, move |file| {
        let opt = DeskOpt { file, ..was.clone() };
        send(Edit { id, was, opt });
    });
}

// ---------------------------------------------------------------- what it shows

#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// This PC's own time.
    Pc,
    City(City),
    /// The weather's city now, then what a search found.
    Here,
    Place(Place),
    /// Every date of the note, or those under one heading.
    All,
    Heading(String),
}

/// What Return does.
#[derive(Debug, PartialEq)]
enum Return {
    Search(String),
    Stay,
    Take(DeskOpt),
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Field,
    Row(usize),
    Unit(usize),
    Link,
    Done,
}

/// Where the keyboard is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stop {
    /// The field and the list under it, or the list.
    Main,
    Unit,
    Link,
    Done,
}

struct EditFonts {
    title: IDWriteTextFormat,
    body: IDWriteTextFormat,
    center: IDWriteTextFormat,
    note: IDWriteTextFormat,
    wrap: IDWriteTextFormat,
}

impl EditFonts {
    fn new(g: &Gfx, s: f32) -> Result<EditFonts> {
        let f = |size: f32, weight, align| -> Result<IDWriteTextFormat> {
            let t = g.text_format_scaled(size * s, s, weight)?;
            unsafe { t.SetTextAlignment(align)? };
            Ok(t)
        };
        let (l, c) = (DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_CENTER);
        let wrap = f(11.0, DWRITE_FONT_WEIGHT_NORMAL, l)?;
        unsafe {
            wrap.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            wrap.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
        }
        Ok(EditFonts {
            title: f(15.0, DWRITE_FONT_WEIGHT_BOLD, l)?,
            body: f(13.0, DWRITE_FONT_WEIGHT_NORMAL, l)?,
            center: f(13.0, DWRITE_FONT_WEIGHT_NORMAL, c)?,
            note: f(11.0, DWRITE_FONT_WEIGHT_NORMAL, l)?,
            wrap,
        })
    }
}

/// Everything of the window but the window (the off-screen renders draw it too).
pub(super) struct View {
    g: Gfx,
    f: EditFonts,
    pal: Palette,
    s: f32,
    kind: DeskKind,
    opt: DeskOpt,
    query: String,
    /// The field's selection (UTF-16) and the end of it that is the caret.
    sel: (u32, u32),
    caret: u32,
    caret_on: bool,
    scroll_x: f32,
    rows: Vec<Row>,
    /// The first row shown, and the one the arrow keys are on.
    top: usize,
    hl: Option<usize>,
    /// In the list's place while it is empty.
    status: &'static str,
    stop: Stop,
    /// Tab was used: the focus shows.
    ring: bool,
    hover: Option<Hit>,
    press: Option<Hit>,
}

/// The parts' rects, pixels from the body's top left.
struct Parts {
    w: f32,
    h: f32,
    field: Option<D2D_RECT_F>,
    list: D2D_RECT_F,
    unit: Option<D2D_RECT_F>,
    note: Option<D2D_RECT_F>,
    link: Option<D2D_RECT_F>,
    done: D2D_RECT_F,
}

/// Rows the list shows at once.
fn visible(kind: DeskKind) -> usize {
    match kind {
        DeskKind::Weather => 4,
        _ => 6,
    }
}

fn parts(kind: DeskKind, s: f32) -> Parts {
    let r = |x0: f32, y0: f32, x1: f32, y1: f32| rf((x0 * s).round(), (y0 * s).round(), (x1 * s).round(), (y1 * s).round());
    let right = W - PAD;
    let mut y = 56.0;
    let field = matches!(kind, DeskKind::Clock | DeskKind::Weather).then(|| {
        let f = r(PAD, y, right, y + FIELD_H);
        y += FIELD_H + 8.0;
        f
    });
    let h = visible(kind) as f32 * ROW_H + 8.0;
    let list = r(PAD, y, right, y + h);
    y += h + 12.0;
    let (mut unit, mut note, mut link) = (None, None, None);
    if kind == DeskKind::Weather {
        unit = Some(r(right - SEG_W, y, right, y + 24.0));
        y += 24.0 + 12.0;
        note = Some(r(PAD, y, right, y + 30.0));
        y += 30.0 + 4.0;
        link = Some(r(PAD, y, right - BTN_W - 8.0, y + 28.0));
    }
    let done = r(right - BTN_W, y, right, y + 28.0);
    Parts { w: (W * s).round(), h: ((y + 28.0 + PAD) * s).round(), field, list, unit, note, link, done }
}

const LINK: &str = "Weather data by Open-Meteo.com";
/// The attribution's page (the licence asks for a link).
pub const OPEN_METEO: &str = "https://open-meteo.com/";

impl View {
    pub(super) fn new(g: Gfx, pal: &Palette, s: f32, kind: DeskKind, opt: &DeskOpt) -> Result<View> {
        let f = EditFonts::new(&g, s)?;
        let mut v = View {
            g,
            f,
            pal: *pal,
            s,
            kind,
            opt: opt.clone(),
            query: String::new(),
            sel: (0, 0),
            caret: 0,
            caret_on: true,
            scroll_x: 0.0,
            rows: Vec::new(),
            top: 0,
            hl: None,
            status: "",
            stop: Stop::Main,
            ring: false,
            hover: None,
            press: None,
        };
        v.fill(None);
        // The choice now is in view.
        if let Some(i) = v.rows.iter().position(|r| v.checked(r)) {
            v.top = i.saturating_sub(visible(kind) / 2).min(v.rows.len().saturating_sub(visible(kind)));
        }
        Ok(v)
    }

    /// The list for what is typed; `found` = the cities of a weather search.
    fn fill(&mut self, found: Option<Vec<Place>>) {
        (self.top, self.hl) = (0, None);
        let typed = !self.query.trim().is_empty();
        self.rows = match self.kind {
            DeskKind::Clock => {
                let pc = (!typed).then_some(Row::Pc);
                pc.into_iter().chain(zones::search(&self.query).into_iter().map(Row::City)).collect()
            }
            DeskKind::Weather => match found {
                Some(v) => v.into_iter().map(Row::Place).collect(),
                None => self.opt.at.map(|_| Row::Here).into_iter().collect(),
            },
            _ => std::iter::once(Row::All).chain(self.headings().into_iter().map(Row::Heading)).collect(),
        };
        if self.kind == DeskKind::Clock {
            self.hl = (typed && !self.rows.is_empty()).then_some(0);
            self.status = "No city found";
        } else {
            self.status = "Type a city and press Return";
        }
    }

    /// The note's headings (and the chosen one, if the note lost it).
    fn headings(&self) -> Vec<String> {
        let mut v = crate::features::today::headings();
        if !self.opt.list.is_empty() && !v.contains(&self.opt.list) {
            v.push(self.opt.list.clone());
        }
        v
    }

    fn checked(&self, r: &Row) -> bool {
        match r {
            Row::Pc => self.opt.zone.is_empty(),
            Row::City(c) => self.opt.zone == c.zone && self.opt.city == c.name,
            Row::Here => true,
            Row::Place(p) => self.opt.at == Some(p.at) && self.opt.city == p.name,
            Row::All => self.opt.list.is_empty(),
            Row::Heading(h) => self.opt.list == *h,
        }
    }

    /// A row's name and what else it says.
    fn label(&self, r: &Row) -> (String, String) {
        match r {
            Row::Pc => ("This PC’s time".into(), String::new()),
            Row::City(c) => (c.name.clone(), String::new()),
            Row::Here => (self.opt.city.clone(), String::new()),
            Row::Place(p) => (p.name.clone(), p.region.clone()),
            Row::All => ("All dates".into(), String::new()),
            Row::Heading(h) => (h.clone(), String::new()),
        }
    }

    /// The options with row `i` chosen.
    fn choose(&self, i: usize) -> Option<DeskOpt> {
        let mut o = self.opt.clone();
        match self.rows.get(i)? {
            Row::Pc => (o.zone, o.city) = (String::new(), String::new()),
            Row::City(c) => (o.zone, o.city) = (c.zone.clone(), c.name.clone()),
            Row::Here => {}
            Row::Place(p) => (o.at, o.city) = (Some(p.at), p.name.clone()),
            Row::All => o.list = String::new(),
            Row::Heading(h) => o.list = h.clone(),
        }
        Some(o)
    }

    /// Return in the field or the list; `searched` = the city that was last looked for.
    fn on_return(&self, searched: &str) -> Return {
        let q = self.query.trim();
        if self.kind == DeskKind::Weather && !q.is_empty() {
            if q != searched {
                return Return::Search(q.to_string());
            }
            // Still searching, or there is no such city.
            if self.rows.is_empty() {
                return Return::Stay;
            }
        }
        match self.hl.and_then(|i| self.choose(i)) {
            Some(o) if o != self.opt => Return::Take(o),
            _ => Return::Close,
        }
    }

    fn row_rect(&self, p: &Parts, i: usize) -> Option<D2D_RECT_F> {
        let k = i.checked_sub(self.top).filter(|k| *k < visible(self.kind) && i < self.rows.len())?;
        let (m, h) = (4.0 * self.s, ROW_H * self.s);
        let y = p.list.top + m + k as f32 * h;
        Some(rf(p.list.left + m, y, p.list.right - m, y + h))
    }

    /// What is at (x, y) of the body.
    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        let p = parts(self.kind, self.s);
        let on = |r: &Option<D2D_RECT_F>| r.as_ref().is_some_and(|r| inside(r, x, y));
        if on(&p.field) {
            Some(Hit::Field)
        } else if inside(&p.list, x, y) {
            (self.top..self.rows.len()).map_while(|i| self.row_rect(&p, i).map(|r| (i, r))).find(|(_, r)| y >= r.top && y < r.bottom).map(|(i, _)| Hit::Row(i))
        } else if on(&p.unit) {
            p.unit.map(|r| Hit::Unit(segmented::segment_at(&r, TempUnit::ALL.len(), x)))
        } else if inside(&p.done, x, y) {
            Some(Hit::Done)
        } else {
            (on(&p.link) && x <= p.note.map_or(0.0, |r| r.left) + self.g.measure(&self.f.note, LINK)).then_some(Hit::Link)
        }
    }

    /// The arrow keys: the next row, kept in view.
    fn step(&mut self, down: bool) {
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        let from = self.hl.or_else(|| self.rows.iter().position(|r| self.checked(r)));
        let i = match from {
            None => 0,
            Some(i) if down => (i + 1).min(n - 1),
            Some(i) => i.saturating_sub(1),
        };
        self.hl = Some(i);
        self.top = in_view(self.top, i, visible(self.kind));
    }

    /// The wheel: `up` rows towards the top.
    fn wheel(&mut self, up: i32) -> bool {
        let max = self.rows.len().saturating_sub(visible(self.kind)) as i32;
        let top = (self.top as i32 - up).clamp(0, max) as usize;
        std::mem::replace(&mut self.top, top) != top
    }

    /// The controls Tab goes through.
    fn next_stop(&self, back: bool) -> Stop {
        let all: &[Stop] = if self.kind == DeskKind::Weather { &[Stop::Main, Stop::Unit, Stop::Link, Stop::Done] } else { &[Stop::Main, Stop::Done] };
        let i = all.iter().position(|x| *x == self.stop).unwrap_or(0);
        all[if back { i + all.len() - 1 } else { i + 1 } % all.len()]
    }

    fn layout(&self) -> Option<IDWriteTextLayout> {
        let v: Vec<u16> = self.query.encode_utf16().collect();
        unsafe { self.g.dw.CreateTextLayout(&v, &self.f.body, 100_000.0, FIELD_H * self.s).ok() }
    }

    /// Where the text's left end is drawn.
    fn text_x(&self, field: &D2D_RECT_F) -> f32 {
        field.left + 9.0 * self.s - self.scroll_x
    }

    /// The text position under x of the body.
    fn index_at(&self, x: f32) -> Option<u32> {
        let field = parts(self.kind, self.s).field?;
        Some(tf::index_at(&self.layout()?, x - self.text_x(&field), FIELD_H * self.s / 2.0))
    }

    /// Keep the caret in view.
    fn fit(&mut self) {
        if let (Some(l), Some(r)) = (self.layout(), parts(self.kind, self.s).field) {
            let w = self.g.measure(&self.f.body, &self.query);
            self.scroll_x = tf::fit_scroll(tf::caret_pos(&l, self.caret).0, w, r.right - r.left - 18.0 * self.s, self.scroll_x);
        }
    }

    pub(super) fn size(&self) -> (f32, f32) {
        let p = parts(self.kind, self.s);
        (p.w, p.h)
    }

    /// Draw the body with its top left at the target's origin.
    pub(super) unsafe fn draw(&self, rt: &ID2D1RenderTarget) {
        let Ok(brush) = rt.CreateSolidColorBrush(&self.pal.text, None) else { return };
        let (pal, s, f) = (&self.pal, self.s, &self.f);
        let p = parts(self.kind, s);
        self.body(rt, &brush, &p);
        let sub = match self.kind {
            DeskKind::Clock => "The time in a city",
            DeskKind::Weather => "The weather in a city",
            _ => "Dates under one heading of your calendar note",
        };
        let pad = PAD * s;
        text(rt, &brush, &f.title, self.kind.title(), rf(pad, 11.0 * s, p.w - pad, 31.0 * s), pal.text);
        text(rt, &brush, &f.note, &fit_text(&self.g, &f.note, sub, p.w - 2.0 * pad), rf(pad, 31.0 * s, p.w, 47.0 * s), pal.text2);
        if let Some(r) = &p.field {
            self.draw_field(rt, &brush, r);
        }
        self.draw_list(rt, &brush, &p);
        if let Some(r) = &p.unit {
            text(rt, &brush, &f.body, "Temperature", rf(pad, r.top, r.left, r.bottom), pal.text);
            let sel = TempUnit::ALL.iter().position(|u| *u == self.opt.unit).unwrap_or(0);
            let (control, raised, line) = if pal.dark {
                (col(1.0, 1.0, 1.0, 0.10), col(1.0, 1.0, 1.0, 0.24), col(1.0, 1.0, 1.0, 0.14))
            } else {
                (col(0.0, 0.0, 0.0, 0.07), col(1.0, 1.0, 1.0, 1.0), col(0.0, 0.0, 0.0, 0.12))
            };
            // (A contrast theme: the chosen one in the selection's colours.)
            let colors = if pal.hc { (pal.control, pal.accent, pal.text) } else { (control, raised, line) };
            let labels = ["Auto", "°C", "°F"];
            let label = |t: &str, r: &D2D_RECT_F| text(rt, &brush, &f.center, t, *r, if pal.hc && t == labels[sel] { pal.on_accent } else { pal.text });
            segmented::draw_inset(rt, &brush, r, &labels, sel, colors, &label, s);
            if self.ring && self.stop == Stop::Unit {
                wg::focus_ring(rt, &brush, r, segmented::inset_radius(r), pal, s);
            }
        }
        if let Some(r) = &p.note {
            text(rt, &brush, &f.wrap, "The name you search for and the city’s rounded position are sent to Open-Meteo, nothing else.", *r, pal.text2);
        }
        if let Some(r) = &p.link {
            let w = self.g.measure(&f.note, LINK);
            let line = rf(r.left, r.top, r.left + w + 1.0, r.bottom);
            text(rt, &brush, &f.note, LINK, rf(r.left, r.top, p.w, r.bottom), pal.accent);
            let y = ((r.top + r.bottom) / 2.0 + 7.0 * s).round();
            if self.hover == Some(Hit::Link) || pal.hc {
                rt.FillRectangle(&rf(line.left, y, line.right, y + s.max(1.0)), &brush);
            }
            if self.ring && self.stop == Stop::Link {
                wg::focus_ring(rt, &brush, &rf(line.left - 2.0 * s, r.top + 5.0 * s, line.right + 2.0 * s, r.bottom - 5.0 * s), 4.0 * s, pal, s);
            }
        }
        let held = self.press == Some(Hit::Done) && self.hover == Some(Hit::Done);
        let c = button::draw_capsule(rt, &brush, &p.done, true, true, held, pal, s);
        text(rt, &brush, &f.center, "Done", p.done, c);
        if self.ring && self.stop == Stop::Done {
            wg::focus_ring(rt, &brush, &p.done, (p.done.bottom - p.done.top) / 2.0, pal, s);
        }
    }

    /// The opaque body, its shadow and edge (as the dialogs' windows).
    unsafe fn body(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, p: &Parts) {
        let (pal, s) = (&self.pal, self.s);
        let r = rf(0.0, 0.0, p.w, p.h);
        let rad = radii::POPOVER * s;
        if !pal.hc {
            glass_shadow(rt, brush, r, rad, if pal.dark { 0.45 } else { 0.22 }, 8.0 * s, 13.0 * s, (SHADOW - 2.0) * s);
        }
        brush.SetColor(&if pal.hc {
            pal.opaque.unwrap_or(pal.glass)
        } else if pal.dark {
            col(0.157, 0.157, 0.165, 1.0)
        } else {
            col(0.937, 0.937, 0.945, 1.0)
        });
        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
        brush.SetColor(&if pal.hc {
            pal.text
        } else if pal.dark {
            col(1.0, 1.0, 1.0, 0.13)
        } else {
            col(0.0, 0.0, 0.0, 0.10)
        });
        rt.DrawRoundedRectangle(&rr(0.5, 0.5, p.w - 0.5, p.h - 0.5, rad - 0.5), brush, 1.0, None);
    }

    /// The fill and edge of the field and of the list.
    unsafe fn well(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, rad: f32) {
        let pal = &self.pal;
        if !pal.hc {
            brush.SetColor(&if pal.dark { col(1.0, 1.0, 1.0, 0.07) } else { col(1.0, 1.0, 1.0, 1.0) });
            rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
        }
        brush.SetColor(&if pal.hc { pal.text } else { pal.hairline });
        rt.DrawRoundedRectangle(&rr(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5, rad - 0.5), brush, 1.0, None);
    }

    unsafe fn draw_field(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F) {
        let (pal, s) = (&self.pal, self.s);
        let rad = radii::FIELD * s;
        self.well(rt, brush, r, rad);
        let focused = self.stop == Stop::Main;
        if focused {
            wg::focus_ring(rt, brush, r, rad, pal, s);
        }
        let area = rf(r.left + 8.0 * s, r.top, r.right - 8.0 * s, r.bottom);
        if self.query.is_empty() {
            let t = if self.kind == DeskKind::Clock { "Search cities" } else { "City" };
            text(rt, brush, &self.f.body, t, rf(self.text_x(r), r.top, r.right, r.bottom), pal.text3);
        }
        let Some(l) = self.layout() else { return };
        rt.PushAxisAlignedClip(&area, D2D1_ANTIALIAS_MODE_ALIASED);
        let caret = (focused && self.caret_on).then_some(self.caret);
        let look = tf::Look { sel: self.sel, caret, focused, caret_w: (1.5 * s).round().max(1.0), empty_line: (6.0 * s, 16.0 * s) };
        tf::draw(rt, brush, &l, self.text_x(r), r.top, &look, pal.text, pal);
        rt.PopAxisAlignedClip();
    }

    unsafe fn draw_list(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, p: &Parts) {
        let (pal, s, f) = (&self.pal, self.s, &self.f);
        self.well(rt, brush, &p.list, radii::SETTINGS_GROUP * s);
        if self.ring && self.stop == Stop::Main && p.field.is_none() {
            wg::focus_ring(rt, brush, &p.list, radii::SETTINGS_GROUP * s, pal, s);
        }
        if self.rows.is_empty() {
            text(rt, brush, &f.center, self.status, p.list, pal.text2);
        }
        let n = visible(self.kind);
        let more = self.rows.len() > n;
        for (i, row) in self.rows.iter().enumerate().skip(self.top).take(n) {
            let Some(r) = self.row_rect(p, i) else { break };
            let r = rf(r.left, r.top, if more { r.right - 8.0 * s } else { r.right }, r.bottom);
            let chosen = self.hl == Some(i);
            if chosen || self.hover == Some(Hit::Row(i)) {
                brush.SetColor(if chosen { &pal.accent } else { &pal.hover });
                rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, radii::FIELD * s), brush);
            }
            let (c, c2) = if chosen { (pal.on_accent, pal.on_accent) } else { (pal.text, pal.text2) };
            if self.checked(row) {
                let (x, y) = (r.left + 13.0 * s, (r.top + r.bottom) / 2.0);
                brush.SetColor(&c);
                rt.DrawLine(pt(x - 4.0 * s, y + 0.3 * s), pt(x - 1.2 * s, y + 3.3 * s), brush, 1.6 * s, &self.g.round);
                rt.DrawLine(pt(x - 1.2 * s, y + 3.3 * s), pt(x + 4.2 * s, y - 3.6 * s), brush, 1.6 * s, &self.g.round);
            }
            let (name, more) = self.label(row);
            let x = r.left + 26.0 * s;
            let room = r.right - x - 8.0 * s;
            let name = fit_text(&self.g, &f.body, &name, room);
            text(rt, brush, &f.body, &name, rf(x, r.top, r.right, r.bottom), c);
            let used = self.g.measure(&f.body, &name) + 8.0 * s;
            if !more.is_empty() && room - used > 30.0 * s {
                text(rt, brush, &f.note, &fit_text(&self.g, &f.note, &more, room - used), rf(x + used, r.top + s, r.right, r.bottom + s), c2);
            }
        }
        if more {
            // How far the list is scrolled.
            let (t, b) = (p.list.top + 8.0 * s, p.list.bottom - 8.0 * s);
            let len = ((b - t) * n as f32 / self.rows.len() as f32).max(20.0 * s);
            let y = t + (b - t - len) * self.top as f32 / (self.rows.len() - n) as f32;
            brush.SetColor(&with_a(pal.text, if pal.hc { 1.0 } else { 0.28 }));
            let x = p.list.right - 8.0 * s;
            rt.FillRoundedRectangle(&rr(x, y, x + 4.0 * s, y + len, 2.0 * s), brush);
        }
    }

    /// States for the off-screen renders: typed text, what a search found, its status.
    #[cfg(aroot_dev)]
    pub(super) fn pose(&mut self, query: &str, found: Option<Vec<Place>>, status: &'static str, tab: usize) {
        self.query = query.into();
        self.caret = query.encode_utf16().count() as u32;
        self.sel = (self.caret, self.caret);
        self.fill(found);
        if !status.is_empty() {
            self.rows.clear();
            self.status = status;
        }
        for _ in 0..tab {
            (self.stop, self.ring) = (self.next_stop(false), true);
        }
    }
}

/// `top` moved as little as possible so that row `i` is one of the `n` shown.
fn in_view(top: usize, i: usize, n: usize) -> usize {
    top.min(i).max((i + 1).saturating_sub(n))
}

/// Where the window goes: beside the widget (`by`), where there is more room, inside `mon`.
fn beside(by: RECT, mon: RECT, w: i32, h: i32, gap: i32) -> (i32, i32) {
    let right = mon.right - by.right >= w + 2 * gap || mon.right - by.right >= by.left - mon.left;
    let x = if right { by.right + gap } else { by.left - gap - w };
    let fit = |v: i32, lo: i32, hi: i32| v.min(hi - gap).max(lo + gap);
    (fit(x, mon.left, mon.right - w), fit(by.top, mon.top, mon.bottom - h))
}

// ---------------------------------------------------------------- the window

struct Editor {
    v: View,
    /// The widget's `DeskItem::id`.
    id: u32,
    fg: HWND,
    /// The native field behind ours (text, keys, clipboard, IME); none without a field.
    edit: Option<HWND>,
    font: windows::Win32::Graphics::Gdi::HFONT,
    surf: Surface,
    x: i32,
    y: i32,
    fade: Option<Instant>,
    tracking: bool,
    /// The wheel's part of a row so far (`wheel_rows`).
    wheel: i32,
    /// A press in the field selects from here.
    anchor: Option<u32>,
    sync_queued: bool,
    /// What was last looked for, and the number of that search.
    searched: String,
    search: u32,
}

thread_local! {
    static EDITOR: RefCell<Option<Editor>> = const { RefCell::new(None) };
}

fn ed<R>(f: impl FnOnce(&mut Editor) -> R) -> Option<R> {
    EDITOR.with(|c| c.try_borrow_mut().ok().and_then(|mut e| e.as_mut().map(f)))
}

/// One of its windows.
pub(super) fn owns(h: HWND) -> bool {
    EDITOR.with(|c| c.try_borrow().map(|e| e.as_ref().is_some_and(|e| e.fg == h || e.edit == Some(h))).unwrap_or(false))
}

/// Open the options of widget `w`, next to it on monitor `mon` (scale `s`).
pub fn open_editor(w: &DeskItem, pal: &Palette, mon: RECT, s: f32) {
    close_editor();
    let kind = w.kind;
    if !kind.has_options() || kind == DeskKind::Reminders {
        return;
    }
    let need = (W + 2.0 * GAP, parts(kind, 1.0).h + 2.0 * GAP);
    let s = s * textsize::zoom(s, textsize::size(&mon), need);
    match unsafe { create_editor(w, pal, s) } {
        Ok(mut e) => {
            let (w, h) = e.v.size();
            let by = body_of(e.id).unwrap_or(RECT { left: (mon.left + mon.right) / 2, right: (mon.left + mon.right) / 2, top: mon.top + (mon.bottom - mon.top) / 4, bottom: mon.bottom });
            (e.x, e.y) = beside(by, mon, w as i32, h as i32, (GAP * s) as i32);
            e.fade = Some(Instant::now());
            e.redraw();
            let (fg, edit) = (e.fg, e.edit);
            EDITOR.with(|c| *c.borrow_mut() = Some(e));
            // (Outside the borrow: these send messages to the window.)
            unsafe {
                SetTimer(Some(fg), TIMER_FADE, 8, None);
                if edit.is_some() {
                    SetTimer(Some(fg), TIMER_CARET, tf::blink_ms(), None);
                }
                let _ = ShowWindow(fg, SW_SHOW);
                if !(SetForegroundWindow(fg).as_bool() && GetForegroundWindow() == fg) {
                    shell::activate_window(fg);
                }
                let _ = SetFocus(Some(edit.unwrap_or(fg)));
            }
        }
        Err(e) => log(&format!("widget options: cannot create the window: {e}")),
    }
}

unsafe fn create_editor(w: &DeskItem, pal: &Palette, s: f32) -> Result<Editor> {
    let kind = w.kind;
    let v = View::new(shared_gfx()?, pal, s, kind, &w.opt)?;
    let surf = Surface::new(&v.g, 1, 1)?;
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_DBLCLKS,
        lpfnWndProc: Some(editor_proc),
        hInstance: hinst.into(),
        hCursor: arrow_cursor(),
        lpszClassName: CLASS_EDIT,
        ..Default::default()
    };
    RegisterClassExW(&wc);
    let title = HSTRING::from(format!("Edit {}", kind.title()));
    let fg = CreateWindowExW(WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST, CLASS_EDIT, &title, WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None)?;
    shell::exclude_from_peek(fg);
    let mut e = Editor {
        v,
        id: w.id(),
        fg,
        edit: None,
        font: Default::default(),
        surf,
        x: 0,
        y: 0,
        fade: None,
        tracking: false,
        wheel: 0,
        anchor: None,
        sync_queued: false,
        searched: String::new(),
        search: next_search(),
    };
    if let Some(r) = parts(kind, s).field {
        let edit = match tf::create_edit(fg, true, Some(edit_proc)) {
            Ok(h) => h,
            Err(why) => {
                let _ = DestroyWindow(fg);
                return Err(why);
            }
        };
        SendMessageW(edit, tf::EM_LIMITTEXT, Some(WPARAM(NAME_MAX)), None);
        tf::set_font(&[edit], &mut e.font, 13.0 * s, w!("Segoe UI Variable Text"));
        // Where its IME windows open.
        let m = (SHADOW * s).ceil();
        let _ = SetWindowPos(edit, None, (m + r.left) as i32, (m + r.top) as i32, (r.right - r.left) as i32, (r.bottom - r.top) as i32, SWP_NOZORDER | SWP_NOACTIVATE);
        e.edit = Some(edit);
    }
    Ok(e)
}

/// Close it (nothing stays behind). Also in game mode and when the widgets hide.
pub fn close_editor() {
    let taken = EDITOR.with(|c| match c.try_borrow_mut() {
        Ok(mut e) => e.take(),
        Err(_) => {
            // Busy with one of its own messages: right after it.
            if let Ok(Some(fg)) = c.try_borrow().map(|e| e.as_ref().map(|e| e.fg)) {
                post_close(fg);
            }
            None
        }
    });
    let Some(e) = taken else { return };
    let (fg, font) = (e.fg, e.font);
    drop(e);
    unsafe {
        let _ = DestroyWindow(fg);
        if !font.is_invalid() {
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(font.into());
        }
    }
}

fn post_close(fg: HWND) {
    unsafe {
        let _ = PostMessageW(Some(fg), WM_CLOSE_EDITOR, WPARAM(0), LPARAM(0));
    }
}

/// The widgets are synced with `items`: an editor whose widget is gone or was changed elsewhere
/// closes.
pub(super) fn check(items: &[DeskItem], visible: bool) {
    let pending = !EDITS.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
    let stale = ed(|e| !visible || !items.iter().any(|w| w.id() == e.id && (pending || w.opt == e.v.opt))).unwrap_or(false);
    if stale {
        close_editor();
    }
}

pub(super) fn set_palette(pal: &Palette) {
    ed(|e| {
        e.v.pal = *pal;
        e.redraw();
    });
}

/// What an input asks for outside the borrow.
enum Out {
    Nothing,
    Close,
    /// Open the attribution's page.
    Link,
}

impl Editor {
    fn redraw(&mut self) {
        let (w, h) = self.v.size();
        let m = (SHADOW * self.v.s).ceil();
        if self.surf.resize((w + 2.0 * m) as i32, (h + 2.0 * m) as i32).is_err() {
            return;
        }
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            rt.SetTransform(&Matrix3x2::translation(m, m));
            self.v.draw(&rt);
            rt.SetTransform(&Matrix3x2::identity());
            let _ = rt.EndDraw(None, None);
        }
        let (a, _) = fade_alpha(self.fade);
        self.surf.present(self.fg, self.x - m as i32, self.y - m as i32, (a * 255.0).round() as u8);
    }

    /// Take over new options: shown at once, and sent to the app.
    fn set(&mut self, opt: DeskOpt) {
        if opt != self.v.opt {
            let was = std::mem::replace(&mut self.v.opt, opt.clone());
            send(Edit { id: self.id, was, opt });
        }
    }

    fn unit(&mut self, k: usize) {
        let opt = DeskOpt { unit: TempUnit::ALL[k.min(2)], ..self.v.opt.clone() };
        self.set(opt);
    }

    /// Return: look for the city typed, take the row the arrows are on, or be done.
    fn confirm(&mut self) -> Out {
        match self.v.on_return(&self.searched) {
            Return::Search(q) => self.look_for(q),
            Return::Take(o) => self.set(o),
            Return::Stay => {}
            Return::Close => return Out::Close,
        }
        Out::Nothing
    }

    /// The one request that has the typed name in it: on a worker, its answer comes as `WM_FOUND`.
    fn look_for(&mut self, q: String) {
        self.search = next_search();
        self.searched = q.clone();
        self.v.rows.clear();
        self.v.hl = None;
        self.v.status = "Searching…";
        let (me, number) = (self.fg.0 as isize, self.search);
        let started = std::thread::Builder::new().name("aroot-city".into()).spawn(move || {
            let r = weather::search(&q);
            if let Err(why) = &r {
                log(&format!("weather: cities: {why}"));
            }
            if answered(number, r) {
                unsafe {
                    let _ = PostMessageW(Some(HWND(me as *mut _)), WM_FOUND, WPARAM(0), LPARAM(0));
                }
            }
        });
        if started.is_err() {
            self.v.status = "Couldn’t search right now";
            self.searched.clear();
        }
    }

    fn found(&mut self) {
        // (None: an older search's answer, or one for a window closed since.)
        let Some(r) = answer_to(self.search) else { return };
        match r {
            Ok(v) => {
                self.v.fill(Some(v));
                self.v.hl = (!self.v.rows.is_empty()).then_some(0);
                self.v.status = "No city found";
            }
            Err(_) => {
                self.v.status = "Can’t reach Open-Meteo";
                // Return tries again.
                self.searched.clear();
            }
        }
        self.redraw();
    }

    /// A key; None = not ours (the field's).
    fn key(&mut self, vk: VIRTUAL_KEY, repeat: bool) -> Option<Out> {
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        let main = self.v.stop == Stop::Main;
        let out = match vk {
            VK_ESCAPE => Out::Close,
            VK_W if ctrl => Out::Close,
            VK_RETURN | VK_SPACE if repeat && !(main && vk == VK_SPACE) => Out::Nothing,
            VK_TAB => {
                (self.v.stop, self.v.ring) = (self.v.next_stop(shift), true);
                Out::Nothing
            }
            VK_UP | VK_DOWN if main => {
                self.v.step(vk == VK_DOWN);
                Out::Nothing
            }
            VK_LEFT | VK_RIGHT if self.v.stop == Stop::Unit => {
                let now = TempUnit::ALL.iter().position(|u| *u == self.v.opt.unit).unwrap_or(0);
                if let Some(k) = segmented::step(now, TempUnit::ALL.len(), if vk == VK_LEFT { -1 } else { 1 }) {
                    self.unit(k);
                }
                Out::Nothing
            }
            VK_RETURN if main => self.confirm(),
            VK_SPACE if main && self.edit.is_none() => self.confirm(),
            VK_RETURN | VK_SPACE if self.v.stop == Stop::Link => Out::Link,
            VK_RETURN | VK_SPACE if self.v.stop == Stop::Done || vk == VK_RETURN => Out::Close,
            // (Away from the field its keys do nothing.)
            _ if main && self.edit.is_some() => return None,
            _ => return Some(Out::Nothing),
        };
        self.redraw();
        Some(out)
    }

    fn press(&mut self, x: f32, y: f32, double: bool) {
        let h = self.v.hit(x, y);
        (self.v.press, self.v.hover, self.v.ring) = (h, h, false);
        if h == Some(Hit::Field) {
            self.v.stop = Stop::Main;
            if let (Some(i), Some(edit)) = (self.v.index_at(x), self.edit) {
                if double {
                    let t: Vec<u16> = self.v.query.encode_utf16().collect();
                    let (a, b) = tf::word_at(&t, i as usize);
                    self.select(edit, a as u32, b as u32);
                } else {
                    self.anchor = Some(i);
                    self.select(edit, i, i);
                }
            }
        }
        self.redraw();
    }

    fn select(&mut self, edit: HWND, from: u32, to: u32) {
        tf::set_sel(edit, from.min(to) as usize, from.max(to) as isize);
        (self.v.sel, self.v.caret) = ((from, to), to);
        self.v.fit();
        self.caret_shown();
    }

    fn caret_shown(&mut self) {
        self.v.caret_on = true;
        unsafe {
            SetTimer(Some(self.fg), TIMER_CARET, tf::blink_ms(), None);
        }
    }

    fn moved(&mut self, x: f32, y: f32) {
        if let (Some(a), Some(i), Some(edit)) = (self.anchor, self.v.index_at(x), self.edit) {
            if i != self.v.caret {
                self.select(edit, a, i);
                self.redraw();
            }
            return;
        }
        let h = self.v.hit(x, y);
        if h != self.v.hover {
            self.v.hover = h;
            self.redraw();
        }
    }

    fn release(&mut self, x: f32, y: f32) -> Out {
        self.anchor = None;
        let p = self.v.press.take();
        let out = match p.filter(|p| Some(*p) == self.v.hit(x, y)) {
            Some(Hit::Row(i)) => {
                if let Some(o) = self.v.choose(i) {
                    self.v.hl = None;
                    self.set(o);
                }
                Out::Nothing
            }
            Some(Hit::Unit(k)) => {
                self.unit(k);
                Out::Nothing
            }
            Some(Hit::Link) => Out::Link,
            Some(Hit::Done) => Out::Close,
            _ => Out::Nothing,
        };
        self.redraw();
        out
    }

    /// The field's text and selection as the native one has them now.
    fn sync(&mut self) {
        self.sync_queued = false;
        let Some(edit) = self.edit else { return };
        let (t, a, b) = tf::edit_text(edit);
        // The caret is the end that moved.
        let caret = if a == b || a == self.v.sel.0.min(self.v.sel.1) { b } else { a };
        if t == self.v.query && (a, b) == (self.v.sel.0.min(self.v.sel.1), self.v.sel.0.max(self.v.sel.1)) {
            return;
        }
        (self.v.sel, self.v.caret) = ((a, b), caret);
        if t != self.v.query {
            self.v.query = t;
            if self.v.kind == DeskKind::Clock {
                self.v.fill(None);
            } else if !self.searched.is_empty() && self.v.query.trim() != self.searched {
                // Another name: what was found for the last one goes (a search still on its way too).
                self.search = next_search();
                self.searched.clear();
                self.v.fill(None);
            }
        }
        self.v.fit();
        self.caret_shown();
        self.redraw();
    }
}

fn run(out: Option<Out>) {
    match out {
        Some(Out::Close) => close_editor(),
        Some(Out::Link) => shell::open_async(OPEN_METEO, None),
        _ => {}
    }
}

fn editor_key(wp: WPARAM, lp: LPARAM) -> bool {
    // (lParam bit 30: the key was already down.)
    let r = ed(|e| e.key(VIRTUAL_KEY(wp.0 as u16), lp.0 & (1 << 30) != 0)).flatten();
    let ours = r.is_some();
    run(r);
    ours
}

unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    match msg {
        // The mouse belongs to the window (it maps clicks with DirectWrite, which drew the text).
        WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
        WM_KEYDOWN => {
            if editor_key(wp, lp) {
                return LRESULT(0);
            }
            if wp.0 == VK_A.0 as usize && GetKeyState(VK_CONTROL.0 as i32) < 0 {
                tf::set_sel(hwnd, 0, -1);
                queue_sync();
                return LRESULT(0);
            }
        }
        // Keys that were handled above (and the beep for them); typing away from the field.
        WM_CHAR if matches!(wp.0, 0x01 | 0x09 | 0x0A | 0x0D | 0x17 | 0x1B | 0x7F) || ed(|e| e.v.stop != Stop::Main).unwrap_or(false) => return LRESULT(0),
        _ => {}
    }
    let r = DefSubclassProc(hwnd, msg, wp, lp);
    if tf::changes(msg) || msg == WM_KEYDOWN {
        queue_sync();
    }
    r
}

fn queue_sync() {
    let fg = ed(|e| (!std::mem::replace(&mut e.sync_queued, true)).then_some(e.fg)).flatten();
    if let Some(fg) = fg {
        unsafe {
            let _ = PostMessageW(Some(fg), WM_SYNC, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn editor_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // A pointer position in the body.
    let at = |e: &Editor| {
        let ((x, y), m) = (xy(lp), (SHADOW * e.v.s).ceil());
        (x as f32 - m, y as f32 - m)
    };
    match msg {
        WM_SETCURSOR => {
            let field = ed(|e| e.v.hover == Some(Hit::Field)).unwrap_or(false);
            SetCursor(Some(if field { LoadCursorW(None, IDC_IBEAM).unwrap_or_default() } else { arrow_cursor() }));
            return LRESULT(1);
        }
        WM_ACTIVATE => {
            // Anything else clicked: done. (Posted: the new window is being activated.)
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                post_close(hwnd);
            }
            return LRESULT(0);
        }
        WM_SETFOCUS => {
            if let Some(edit) = ed(|e| e.edit).flatten() {
                let _ = SetFocus(Some(edit));
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            editor_key(wp, lp);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            ed(|e| {
                if !e.tracking {
                    e.tracking = wg::track_leave(hwnd);
                }
                let (x, y) = at(e);
                e.moved(x, y);
            });
            return LRESULT(0);
        }
        wg::WM_MOUSELEAVE => {
            ed(|e| {
                e.tracking = false;
                if e.v.hover.take().is_some() {
                    e.redraw();
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            SetCapture(hwnd);
            ed(|e| {
                let (x, y) = at(e);
                e.press(x, y, msg == WM_LBUTTONDBLCLK);
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            run(ed(|e| {
                let (x, y) = at(e);
                e.release(x, y)
            }));
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            ed(|e| e.anchor = None);
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let d = ((wp.0 >> 16) & 0xFFFF) as i16 as i32;
            ed(|e| {
                let up = crate::ui::widgets::wheel_rows(&mut e.wheel, d, 2);
                if e.v.wheel(up) {
                    e.redraw();
                }
            });
            return LRESULT(0);
        }
        WM_TIMER => {
            ed(|e| match wp.0 {
                TIMER_FADE => {
                    let (a, running) = fade_alpha(e.fade);
                    if !running {
                        e.fade = None;
                        let _ = KillTimer(Some(hwnd), TIMER_FADE);
                    }
                    Surface::set_alpha(hwnd, (a * 255.0).round() as u8);
                }
                TIMER_CARET => {
                    e.v.caret_on = !e.v.caret_on;
                    if e.v.stop == Stop::Main {
                        e.redraw();
                    }
                }
                _ => {}
            });
            return LRESULT(0);
        }
        WM_SYNC => {
            ed(|e| e.sync());
            return LRESULT(0);
        }
        WM_FOUND => {
            ed(|e| e.found());
            return LRESULT(0);
        }
        // The displays changed: its widget is moving.
        WM_CLOSE | WM_CLOSE_EDITOR | WM_DISPLAYCHANGE => {
            if owns(hwnd) {
                close_editor();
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
    fn it_opens_beside_the_widget_and_inside_the_display() {
        let mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let by = |l, t| RECT { left: l, top: t, right: l + 164, bottom: t + 164 };
        // Widgets start at the right edge: to their left; on the left half, to their right.
        assert_eq!(beside(by(1740, 60), mon, 300, 400, 10), (1430, 60));
        assert_eq!(beside(by(20, 60), mon, 300, 400, 10), (194, 60));
        // Low on the display: moved up. On a display to the left of the main one: there.
        assert_eq!(beside(by(1740, 900), mon, 300, 400, 10).1, 670);
        let left = RECT { left: -1280, top: 0, right: 0, bottom: 1024 };
        assert_eq!(beside(by(-170, 60), left, 300, 400, 10), (-480, 60));
        // A wide widget on a narrow display: inside it, over the widget.
        let small = RECT { left: 0, top: 0, right: 800, bottom: 600 };
        let (x, _) = beside(RECT { left: 48, top: 60, right: 752, bottom: 404 }, small, 300, 400, 10);
        assert!((10..=490).contains(&x));
    }

    #[test]
    fn rows_scroll_as_little_as_needed() {
        assert_eq!(in_view(0, 5, 6), 0);
        assert_eq!(in_view(0, 6, 6), 1);
        assert_eq!(in_view(4, 2, 6), 2);
        assert_eq!(in_view(4, 6, 6), 4);
    }

    #[test]
    fn parts_do_not_overlap() {
        for k in [DeskKind::Clock, DeskKind::Calendar, DeskKind::Month, DeskKind::Weather] {
            for s in [1.0, 1.25, 1.5, 2.0] {
                let p = parts(k, s);
                let mut y = 48.0 * s;
                for r in [p.field, Some(p.list), p.unit, p.note, Some(p.done)].into_iter().flatten() {
                    assert!(r.top >= y, "{k:?} {s}");
                    y = r.bottom;
                }
                assert!(y < p.h && p.link.is_none_or(|l| l.right < p.done.left));
            }
        }
    }

    #[test]
    fn a_choice_changes_only_its_own_option() {
        let opt = DeskOpt { at: Some((1, 2)), city: "Old".into(), unit: TempUnit::Celsius, ..Default::default() };
        let mut v = View::new(Gfx::new().unwrap(), &Palette::new(true, 0.25, crate::config::Accent::Auto), 1.0, DeskKind::Weather, &opt).unwrap();
        // The city there is now, until another is looked for.
        assert_eq!(v.rows, [Row::Here]);
        assert_eq!(v.choose(0), Some(opt.clone()));
        let place = Place { name: "Cupertino".into(), region: "California".into(), at: (3732, -12203) };
        v.fill(Some(vec![place]));
        assert!(!v.checked(&v.rows[0]));
        assert_eq!(v.choose(0), Some(DeskOpt { at: Some((3732, -12203)), city: "Cupertino".into(), ..opt }));
        assert_eq!(v.choose(1), None);
        // Tab goes round both ways.
        for (back, want) in [(false, Stop::Unit), (true, Stop::Done)] {
            assert_eq!(v.next_stop(back), want);
        }
    }

    #[test]
    fn return_waits_for_the_search() {
        let opt = DeskOpt { at: Some((1, 2)), city: "Old".into(), ..Default::default() };
        let mut v = View::new(Gfx::new().unwrap(), &Palette::new(true, 0.25, crate::config::Accent::Auto), 1.0, DeskKind::Weather, &opt).unwrap();
        // Nothing typed: done.
        assert_eq!(v.on_return(""), Return::Close);
        v.query = " Cupertino ".into();
        assert_eq!(v.on_return(""), Return::Search("Cupertino".into()));
        // Looking for it, and no such city: the window stays.
        v.rows.clear();
        assert_eq!(v.on_return("Cupertino"), Return::Stay);
        v.fill(Some(vec![Place { name: "Cupertino".into(), region: String::new(), at: (3732, -12203) }]));
        v.hl = Some(0);
        assert!(matches!(v.on_return("Cupertino"), Return::Take(o) if o.at == Some((3732, -12203))));
    }

    #[test]
    fn only_the_newest_search_is_answered() {
        let city = |n: &str| Ok(vec![Place { name: n.into(), region: String::new(), at: (0, 0) }]);
        let (old, new) = (next_search(), next_search());
        // The slow old one comes last, or first.
        assert!(!answered(old, city("old")) && answered(new, city("new")) && !answered(old, city("old")));
        assert_eq!(answer_to(old), None);
        assert_eq!((answer_to(new), answer_to(new)), (Some(city("new")), None));
        // Answered but not taken yet when the next window looks for something: not its answer.
        assert!(answered(new, city("new")));
        assert_eq!(answer_to(next_search()), None);
    }

    #[test]
    fn arrows_start_at_the_choice() {
        let opt = DeskOpt::default();
        let mut v = View::new(Gfx::new().unwrap(), &Palette::new(false, 0.25, crate::config::Accent::Auto), 1.0, DeskKind::Clock, &opt).unwrap();
        assert_eq!(v.rows[0], Row::Pc);
        assert!(v.checked(&v.rows[0]) && v.rows.len() > 60);
        v.step(true);
        assert_eq!(v.hl, Some(1));
        (0..10).for_each(|_| v.step(true));
        assert_eq!((v.hl, v.top), (Some(11), 6));
        assert!(v.wheel(2) && v.top == 4);
        v.query = "tok".into();
        v.fill(None);
        assert_eq!(v.label(&v.rows[0]).0, "Tokyo");
        assert_eq!((v.hl, v.top), (Some(0), 0));
    }
}
