//! What each widget shows (vault: HIG Widgets). Everything is drawn in the widget's own space:
//! the body is (0, 0) .. (`SIZE`, `SIZE`) DIP (medium: `SIDE2` wide, large: high too), scaled by
//! `s`.

use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use super::look::{Ink, Look};
use super::*;
use crate::system::devices::{Art, BtKind};

/// 16 pt content margin (HIG Widgets), 11 pt for a graphic that fills the widget.
pub(super) const PAD: f32 = 16.0;
const PAD_TIGHT: f32 = 11.0;
/// A side that covers two cells and the gap between them.
pub(super) const SIDE2: f32 = 344.0;
/// Dates the large Calendar lists at most.
pub(super) const LIST_MAX: usize = 7;

/// Text formats of one widget, made for its monitor's scale.
pub(super) struct Fonts {
    /// Weekday / month name in capitals.
    pub(super) caps: IDWriteTextFormat,
    /// The big date number.
    pub(super) date: IDWriteTextFormat,
    pub(super) title: IDWriteTextFormat,
    pub(super) sub: IDWriteTextFormat,
    /// Clock numerals.
    pub(super) numeral: IDWriteTextFormat,
    /// Month grid: weekday initials, days, today.
    pub(super) initial: IDWriteTextFormat,
    pub(super) day: IDWriteTextFormat,
    pub(super) today: IDWriteTextFormat,
    /// The large month: its name, weekday initials, days, today.
    pub(super) caps_l: IDWriteTextFormat,
    pub(super) initial_l: IDWriteTextFormat,
    pub(super) day_l: IDWriteTextFormat,
    pub(super) today_l: IDWriteTextFormat,
    /// Right-aligned (a level in a list, the year).
    pub(super) value: IDWriteTextFormat,
    pub(super) glyph: IDWriteTextFormat,
    /// A list row's device; the note where there is no artwork.
    pub(super) glyph_row: IDWriteTextFormat,
    pub(super) note: IDWriteTextFormat,
    /// World clock: the city over the hub, the difference under it.
    pub(super) city: IDWriteTextFormat,
    /// Weather: the temperature, an hour's one.
    pub(super) temp: IDWriteTextFormat,
    pub(super) mid: IDWriteTextFormat,
    /// Right-aligned small text.
    pub(super) sub_r: IDWriteTextFormat,
}

impl Fonts {
    pub(super) fn new(g: &Gfx, s: f32) -> Result<Fonts> {
        let f = |size: f32, weight: DWRITE_FONT_WEIGHT, align: DWRITE_TEXT_ALIGNMENT| -> Result<IDWriteTextFormat> {
            let t = g.text_format_scaled(size * s, s, weight)?;
            unsafe { t.SetTextAlignment(align)? };
            Ok(t)
        };
        let (l, c, t) = (DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_TRAILING);
        let sub = f(11.0, DWRITE_FONT_WEIGHT_NORMAL, l)?;
        unsafe {
            // "No upcoming dates" may take two lines.
            sub.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            sub.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
        }
        Ok(Fonts {
            caps: f(11.0, DWRITE_FONT_WEIGHT_BOLD, l)?,
            date: f(34.0, DWRITE_FONT_WEIGHT_NORMAL, l)?,
            title: f(12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, l)?,
            sub,
            numeral: f(14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, c)?,
            initial: f(10.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, c)?,
            day: f(11.0, DWRITE_FONT_WEIGHT_MEDIUM, c)?,
            today: f(11.0, DWRITE_FONT_WEIGHT_BOLD, c)?,
            caps_l: f(13.0, DWRITE_FONT_WEIGHT_BOLD, l)?,
            initial_l: f(11.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, c)?,
            day_l: f(15.0, DWRITE_FONT_WEIGHT_MEDIUM, c)?,
            today_l: f(15.0, DWRITE_FONT_WEIGHT_BOLD, c)?,
            value: f(12.0, DWRITE_FONT_WEIGHT_NORMAL, t)?,
            glyph: g.icon_format((22.0 * s).round())?,
            glyph_row: g.icon_format((18.0 * s).round())?,
            note: g.icon_format((24.0 * s).round())?,
            city: f(10.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, c)?,
            temp: f(38.0, DWRITE_FONT_WEIGHT_LIGHT, l)?,
            mid: f(13.0, DWRITE_FONT_WEIGHT_MEDIUM, c)?,
            sub_r: f(11.0, DWRITE_FONT_WEIGHT_NORMAL, t)?,
        })
    }
}

pub(super) unsafe fn text(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, fmt: &IDWriteTextFormat, t: &str, r: D2D_RECT_F, c: D2D1_COLOR_F) {
    let v: Vec<u16> = t.encode_utf16().collect();
    brush.SetColor(&c);
    rt.DrawText(&v, fmt, &r, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
}

/// The plate over a widget's glass (a full-colour one, the wallpaper's colour, a veil). Drawn
/// before the glass chrome where the face is in the window behind (live Liquid Glass), so the
/// specular rim stays on top of it as on the bare glass; after it where the chrome draws the
/// face itself (an opaque surface, the flat simulation).
pub(super) unsafe fn plate(g: &Gfx, rt: &ID2D1RenderTarget, lk: &Look, s: f32, rect: D2D_RECT_F) {
    if lk.plate.a <= 0.002 {
        return;
    }
    let (Ok(brush), Some(shape)) = (rt.CreateSolidColorBrush(&lk.plate, None), g.glass_shape(rect, RADIUS * s)) else { return };
    rt.FillGeometry(&shape, &brush, None);
}

/// The content of one widget over its glass and plate (`plate`). `rect` = the body in `rt`;
/// `button` = a transport button held down (`Widget::button`).
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn widget(g: &Gfx, rt: &ID2D1RenderTarget, f: &Fonts, pal: &Palette, s: f32, kind: DeskKind, size: DeskSize, opt: &DeskOpt, data: &Data, button: Option<(usize, bool)>, lk: &Look, rect: D2D_RECT_F) {
    let Ok(brush) = rt.CreateSolidColorBrush(&pal.text, None) else { return };
    let mut old = Matrix3x2::identity();
    rt.GetTransform(&mut old);
    let content = |ink: &Ink, dx: f32, dy: f32| {
        rt.SetTransform(&(Matrix3x2::translation(rect.left + dx, rect.top + dy) * old));
        match (kind, size) {
            (DeskKind::Clock, _) => clock(g, rt, &brush, f, pal, ink, s, opt, data),
            (DeskKind::Calendar, DeskSize::Small) => calendar(g, rt, &brush, f, ink, s, opt, data),
            (DeskKind::Calendar, DeskSize::Medium) => calendar_medium(g, rt, &brush, f, ink, s, opt, data),
            (DeskKind::Calendar, DeskSize::Large) => calendar_large(g, rt, &brush, f, ink, s, opt, data, true),
            (DeskKind::Calendar, DeskSize::XLarge) => {
                // The month at the left, "Up Next" at the right of it.
                month_large(rt, &brush, f, ink, s, opt, data, &data.now, true);
                beside(rt, s, || calendar_large(g, rt, &brush, f, ink, s, opt, data, false));
            }
            (DeskKind::Month, DeskSize::Large) => month_large(rt, &brush, f, ink, s, opt, data, &data.now, true),
            (DeskKind::Month, DeskSize::XLarge) => {
                // This month and the next one.
                month_large(rt, &brush, f, ink, s, opt, data, &data.now, true);
                beside(rt, s, || month_large(rt, &brush, f, ink, s, opt, data, &next_month(&data.now), false));
            }
            (DeskKind::Month, _) => month(rt, &brush, f, ink, s, data),
            (DeskKind::Batteries, DeskSize::Small) => batteries(g, rt, &brush, f, ink, s, data),
            (DeskKind::Batteries, DeskSize::Medium) => batteries_medium(g, rt, &brush, f, ink, s, data),
            (DeskKind::Batteries, _) => batteries_large(g, rt, &brush, f, ink, s, data),
            (DeskKind::NowPlaying, _) => now_playing(g, rt, &brush, f, ink, s, size, data, button),
            (DeskKind::Weather, _) => sky::weather(g, rt, &brush, f, ink, s, size, opt, data),
            (DeskKind::Reminders, _) => reminders::reminders(g, rt, &brush, f, ink, s, size, opt, data, button),
        }
    };
    // White content over see-through glass gets a soft shadow (legible over light wallpapers):
    // the content in black, a few times, slightly down and around.
    if lk.shadow > 0.01 && !pal.hc {
        for (dx, dy, a) in SHADOW {
            content(&Ink::shadow(a * lk.shadow), dx * s, dy * s);
        }
    }
    content(&lk.ink, 0.0, 0.0);
    rt.SetTransform(&old);
}

/// Draw `f` in the right half of an extra large widget.
unsafe fn beside(rt: &ID2D1RenderTarget, s: f32, f: impl FnOnce()) {
    let mut old = Matrix3x2::identity();
    rt.GetTransform(&mut old);
    let (sz, gap) = unit(s);
    rt.SetTransform(&(Matrix3x2::translation((2 * (sz + gap)) as f32, 0.0) * old));
    f();
    rt.SetTransform(&old);
}

/// The content's soft shadow: (dx, dy, alpha) of each pass, DIP.
const SHADOW: [(f32, f32, f32); 5] = [(0.0, 1.0, 0.16), (0.0, 1.8, 0.08), (0.9, 1.2, 0.06), (-0.9, 1.2, 0.06), (0.0, 0.0, 0.10)];

// ---------------------------------------------------------------- Clock

/// Analog clock (macOS Clock, "City"): a round face with the twelve numerals, hour and minute
/// hands with a thin stem and a thick bar. No second hand: the picture changes once a minute. A
/// city somewhere else has its name over the hub and the difference to here under it.
#[allow(clippy::too_many_arguments)]
unsafe fn clock(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, pal: &Palette, ink: &Ink, s: f32, opt: &DeskOpt, data: &Data) {
    let c = SIZE * s / 2.0;
    let r = (SIZE / 2.0 - PAD_TIGHT) * s;
    // Day face white, night face black (the appearance decides); one-colour looks, a faint disc.
    if !pal.hc {
        if ink.face.a > 0.0 {
            brush.SetColor(&ink.face);
            rt.FillEllipse(&D2D1_ELLIPSE { point: pt(c, c), radiusX: r, radiusY: r }, brush);
        }
        if ink.face_edge.a > 0.0 {
            brush.SetColor(&ink.face_edge);
            rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(c, c), radiusX: r - 0.5 * s, radiusY: r - 0.5 * s }, brush, s.max(1.0), None);
        }
    } else {
        brush.SetColor(&ink.text);
        rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(c, c), radiusX: r - 0.5 * s, radiusY: r - 0.5 * s }, brush, s.max(1.0), None);
    }
    // Numerals, upright, on a circle inside the edge.
    let nr = r - 12.5 * s;
    for n in 1..=12 {
        let a = (n as f32) * std::f32::consts::PI / 6.0;
        let (x, y) = (c + nr * a.sin(), c - nr * a.cos());
        let h = 10.0 * s;
        text(rt, brush, &f.numeral, &n.to_string(), rf(x - 2.0 * h, y - h, x + 2.0 * h, y + h), ink.text);
    }
    let far = elsewhere(opt, data);
    if let Some((_, diff, day)) = &far {
        let w = 41.0 * s;
        let line = |t: &str, y: f32, ink: D2D1_COLOR_F| {
            let t = fit_text(g, &f.city, t, 2.0 * w);
            // (Room to spare: a line exactly as wide as its rect could lose its end.)
            text(rt, brush, &f.city, &t, rf(c - w - 8.0 * s, y, c + w + 8.0 * s, y + 14.0 * s), ink);
        };
        line(&opt.city, c - 34.0 * s, ink.text2);
        line(diff, c + 12.0 * s, ink.text2);
        line(day, c + 25.0 * s, ink.text2);
    }
    let now = far.as_ref().map(|x| &x.0).unwrap_or(&data.now);
    let minute = now.minute as f32 * 6.0;
    let hour = (now.hour % 12) as f32 * 30.0 + now.minute as f32 * 0.5;
    let hand = |deg: f32, len: f32| {
        let a = deg.to_radians();
        let (dx, dy) = (a.sin(), -a.cos());
        let p = |k: f32| pt(c + dx * k, c + dy * k);
        brush.SetColor(&ink.text);
        rt.DrawLine(p(0.0), p(11.0 * s), brush, 2.2 * s, &g.round);
        rt.DrawLine(p(11.0 * s), p(len), brush, 6.0 * s, &g.round);
    };
    hand(hour, r * 0.46);
    // Up to the numerals, not over them.
    hand(minute, r * 0.71);
    // The hub, with the orange pin macOS's second hand turns on.
    brush.SetColor(&ink.text);
    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(c, c), radiusX: 4.2 * s, radiusY: 4.2 * s }, brush);
    brush.SetColor(&ink.orange);
    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(c, c), radiusX: 2.4 * s, radiusY: 2.4 * s }, brush);
}

/// The time in a clock's city: it, the difference to this PC's time ("+9 h") and which day it is
/// there. None = this PC's own time (also for a zone Windows doesn't know).
pub(super) fn elsewhere(opt: &DeskOpt, data: &Data) -> Option<(Now, String, &'static str)> {
    use crate::features::today::days_from_civil;
    if opt.zone.is_empty() {
        return None;
    }
    let there = Now::from(&crate::system::zones::local(&opt.zone, &data.utc)?);
    let minutes = |n: &Now| days_from_civil(n.year, n.month, n.day) * 1440 + (n.hour * 60 + n.minute) as i64;
    let (a, b) = (minutes(&there), minutes(&data.now));
    let day = match a.div_euclid(1440) - b.div_euclid(1440) {
        0 => "Today",
        d if d > 0 => "Tomorrow",
        _ => "Yesterday",
    };
    Some((there, difference(a - b), day))
}

/// 540 minutes -> "+9 h", -210 -> "−3:30 h".
fn difference(m: i64) -> String {
    let sign = if m < 0 { '\u{2212}' } else { '+' };
    let (h, rest) = (m.abs() / 60, m.abs() % 60);
    match rest {
        0 => format!("{sign}{h} h"),
        r => format!("{sign}{h}:{r:02} h"),
    }
}

// ---------------------------------------------------------------- Calendar

/// The dates a widget shows: all of them, or those under the heading it was given.
pub(super) fn dates<'a>(opt: &'a DeskOpt, data: &'a Data) -> impl Iterator<Item = &'a CalEvent> + 'a {
    data.events.iter().enumerate().filter(|(i, _)| opt.list.is_empty() || data.under.get(*i).is_some_and(|h| *h == opt.list)).map(|(_, e)| e)
}

const WEEKDAYS: [&str; 7] = ["SUNDAY", "MONDAY", "TUESDAY", "WEDNESDAY", "THURSDAY", "FRIDAY", "SATURDAY"];
const MONTHS: [&str; 12] = ["JANUARY", "FEBRUARY", "MARCH", "APRIL", "MAY", "JUNE", "JULY", "AUGUST", "SEPTEMBER", "OCTOBER", "NOVEMBER", "DECEMBER"];

/// "today" / "tomorrow" / "in 5 days" for an event `days` away, with its date.
pub(super) fn when(e: &CalEvent) -> String {
    if e.approx {
        return e.label.clone();
    }
    match e.days {
        d if d <= 0 => "Today".into(),
        1 => "Tomorrow".into(),
        d => format!("In {d} days · {}", e.label),
    }
}

/// Calendar, "Up Next": the weekday in red capitals, the date, then the next dates from the
/// workflow's dates note (the Calendar panel's list), each with a coloured bar.
#[allow(clippy::too_many_arguments)]
unsafe fn calendar(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, opt: &DeskOpt, data: &Data) {
    let (p, w) = (PAD * s, SIZE * s);
    let now = &data.now;
    text(rt, brush, &f.caps, WEEKDAYS[(now.weekday % 7) as usize], rf(p, 13.0 * s, w - p, 27.0 * s), ink.red);
    // The digits' left bearing is taken out, so the number lines up with the capitals.
    text(rt, brush, &f.date, &now.day.to_string(), rf(p - 2.0 * s, 24.0 * s, w - p, 66.0 * s), ink.text);
    events(g, rt, brush, f, ink, s, opt, data, p, w - p, 74.0 * s, 2);
}

/// The next `n` dates as rows (a coloured bar, the title, when) between x0 and x1 from `top`.
#[allow(clippy::too_many_arguments)]
unsafe fn events(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, opt: &DeskOpt, data: &Data, x0: f32, x1: f32, top: f32, n: usize) {
    let events: Vec<&CalEvent> = dates(opt, data).filter(|e| e.days >= 0 || e.approx).take(n).collect();
    if events.is_empty() {
        text(rt, brush, &f.sub, "No upcoming dates", rf(x0, top + 2.0 * s, x1, SIZE * s - PAD * s), ink.text2);
        return;
    }
    let (row, gap) = (31.0 * s, 5.0 * s);
    for (i, e) in events.iter().enumerate() {
        let y = top + i as f32 * (row + gap);
        // Within two days: the colour that asks for attention (as the clock's dot in the bar).
        let bar = if !e.approx && e.days <= 2 { ink.orange } else { ink.accent };
        brush.SetColor(&bar);
        rt.FillRoundedRectangle(&rr(x0, y + 1.0 * s, x0 + 3.0 * s, y + row - 1.0 * s, 1.5 * s), brush);
        let tx = x0 + 9.0 * s;
        let title = fit_text(g, &f.title, &e.what, x1 - tx);
        text(rt, brush, &f.title, &title, rf(tx, y, x1, y + 16.0 * s), ink.text);
        let sub = fit_text(g, &f.sub, &when(e), x1 - tx);
        text(rt, brush, &f.sub, &sub, rf(tx, y + 16.0 * s, x1 + 20.0 * s, y + row), ink.text2);
    }
}

/// Calendar, medium "Up Next": the weekday, the date and the month on the left, the next three
/// dates on the right.
#[allow(clippy::too_many_arguments)]
unsafe fn calendar_medium(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, opt: &DeskOpt, data: &Data) {
    let p = PAD * s;
    let w = SIDE2 * s;
    let left = 128.0 * s;
    let now = &data.now;
    text(rt, brush, &f.caps, WEEKDAYS[(now.weekday % 7) as usize], rf(p, 13.0 * s, left, 27.0 * s), ink.red);
    text(rt, brush, &f.date, &now.day.to_string(), rf(p - 2.0 * s, 24.0 * s, left, 66.0 * s), ink.text);
    let m = now.month.clamp(1, 12) as usize;
    let month = format!("{}{} {}", &MONTHS[m - 1][..1], MONTHS[m - 1][1..].to_lowercase(), now.year);
    text(rt, brush, &f.sub, &month, rf(p, 68.0 * s, left, 84.0 * s), ink.text2);
    events(g, rt, brush, f, ink, s, opt, data, left + 8.0 * s, w - p, 14.0 * s, 3);
}

/// Calendar, large "Up Next": the day as in the small one, the month at the right, then the next
/// dates over the whole width; what doesn't fit is counted. `month` = with the month's name (not
/// beside the month itself).
#[allow(clippy::too_many_arguments)]
unsafe fn calendar_large(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, opt: &DeskOpt, data: &Data, month: bool) {
    let (p, w) = (PAD * s, SIDE2 * s);
    let now = &data.now;
    text(rt, brush, &f.caps, WEEKDAYS[(now.weekday % 7) as usize], rf(p, 13.0 * s, w / 2.0, 27.0 * s), ink.red);
    text(rt, brush, &f.date, &now.day.to_string(), rf(p - 2.0 * s, 24.0 * s, w / 2.0, 66.0 * s), ink.text);
    if month {
        let m = MONTHS[(now.month.clamp(1, 12) - 1) as usize];
        text(rt, brush, &f.value, &format!("{}{} {}", &m[..1], m[1..].to_lowercase(), now.year), rf(w / 2.0, 12.0 * s, w - p, 28.0 * s), ink.text2);
    }
    let top = 78.0 * s;
    let total = dates(opt, data).filter(|e| e.days >= 0 || e.approx).count();
    let rows = if total > LIST_MAX { LIST_MAX - 1 } else { LIST_MAX };
    events(g, rt, brush, f, ink, s, opt, data, p, w - p, top, rows);
    if total > rows {
        let y = top + rows as f32 * 36.0 * s;
        text(rt, brush, &f.sub, &format!("{} more", total - rows), rf(p + 9.0 * s, y + 2.0 * s, w - p, y + 18.0 * s), ink.text2);
    }
}

// ---------------------------------------------------------------- Month

/// The month `now` is in: its first day (days since 1970), the empty cells before it (Monday
/// first) and its length.
fn month_shape(now: &Now) -> (i64, i64, i64) {
    use crate::features::today::days_from_civil;
    let m = now.month.clamp(1, 12);
    let first = days_from_civil(now.year, m, 1);
    let (ny, nm) = if m == 12 { (now.year + 1, 1) } else { (now.year, m + 1) };
    (first, (first + 3).rem_euclid(7), days_from_civil(ny, nm, 1) - first)
}

/// The first of the month after `now`'s.
fn next_month(now: &Now) -> Now {
    let (year, month) = if now.month >= 12 { (now.year + 1, 1) } else { (now.year, now.month + 1) };
    Now { year, month, day: 1, ..*now }
}

/// Calendar, "Month", large: the month with its year, the days in a grid, today on a red disc, a
/// dot under the days with a date (as in the Calendar panel). `now` = a day of the month to show,
/// `current` = it is today.
#[allow(clippy::too_many_arguments)]
unsafe fn month_large(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, opt: &DeskOpt, data: &Data, now: &Now, current: bool) {
    let (p, w) = (PAD * s, SIDE2 * s);
    let marked: Vec<i64> = dates(opt, data).filter(|e| !e.approx).map(|e| e.day).collect();
    text(rt, brush, &f.caps_l, MONTHS[(now.month.clamp(1, 12) - 1) as usize], rf(p, 14.0 * s, w - p, 32.0 * s), ink.red);
    text(rt, brush, &f.value, &now.year.to_string(), rf(p, 14.0 * s, w - p, 32.0 * s), ink.text2);
    // A digit sits in the middle of its column: the first one lines up with the month's name.
    let (x0, cw) = (p - 14.0 * s, (w - 2.0 * p + 28.0 * s) / 7.0);
    let y0 = 40.0 * s;
    for (k, d) in ["M", "T", "W", "T", "F", "S", "S"].iter().enumerate() {
        let x = x0 + cw * k as f32;
        text(rt, brush, &f.initial_l, d, rf(x, y0, x + cw, y0 + 16.0 * s), if k >= 5 { ink.text3 } else { ink.text2 });
    }
    let (first, lead, len) = month_shape(now);
    let gy = y0 + 18.0 * s;
    let weeks = ((lead + len) as f32 / 7.0).ceil().max(1.0);
    let rh = ((w - 10.0 * s - gy) / weeks).min(54.0 * s);
    for d in 1..=len {
        let k = lead + d - 1;
        // The digit a little above the cell's middle: the dot goes under it.
        let (cx, cy) = (x0 + cw * ((k % 7) as f32 + 0.5), gy + rh * ((k / 7) as f32 + 0.5) - 2.0 * s);
        let r = rf(cx - cw / 2.0, cy - 12.0 * s, cx + cw / 2.0, cy + 12.0 * s);
        let today = current && d as u32 == now.day;
        if today {
            let rad = 15.0 * s;
            brush.SetColor(&ink.red);
            rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: rad, radiusY: rad }, brush);
            text(rt, brush, &f.today_l, &d.to_string(), r, ink.on_mark);
        } else {
            text(rt, brush, &f.day_l, &d.to_string(), r, if k % 7 >= 5 { ink.text2 } else { ink.text });
        }
        if marked.contains(&(first + d - 1)) {
            let rad = 2.0 * s;
            let y = cy + if today { 19.0 } else { 14.5 } * s;
            brush.SetColor(&ink.accent);
            rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, y), radiusX: rad, radiusY: rad }, brush);
        }
    }
}

/// Calendar, "Month": the month in red capitals and its days, Monday first like the Calendar
/// panel, today on a red disc.
unsafe fn month(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, data: &Data) {
    let (p, w) = (PAD * s, SIZE * s);
    let now = &data.now;
    let m = now.month.clamp(1, 12);
    text(rt, brush, &f.caps, MONTHS[(m - 1) as usize], rf(p, 13.0 * s, w - p, 27.0 * s), ink.red);
    // The columns reach a little past the margin: a digit sits in the middle of its column,
    // so the first one lines up with the month's name.
    let (x0, cw) = (p - 5.0 * s, (w - 2.0 * p + 10.0 * s) / 7.0);
    let y0 = 31.0 * s;
    for (k, d) in ["M", "T", "W", "T", "F", "S", "S"].iter().enumerate() {
        let x = x0 + cw * k as f32;
        text(rt, brush, &f.initial, d, rf(x, y0, x + cw, y0 + 14.0 * s), if k >= 5 { ink.text3 } else { ink.text2 });
    }
    let (_, lead, len) = month_shape(now);
    let weeks = ((lead + len) as f32 / 7.0).ceil().max(1.0);
    let gy = y0 + 15.0 * s;
    let rh = ((SIZE * s - 13.0 * s - gy) / weeks).min(18.0 * s);
    for d in 1..=len {
        let k = lead + d - 1;
        let (x, y) = (x0 + cw * (k % 7) as f32, gy + rh * (k / 7) as f32);
        let r = rf(x, y, x + cw, y + rh);
        if d as u32 == now.day {
            let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
            let rad = (rh.min(cw) / 2.0 - 0.25 * s).min(8.5 * s);
            brush.SetColor(&ink.red);
            rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: rad, radiusY: rad }, brush);
            text(rt, brush, &f.today, &d.to_string(), r, ink.on_mark);
        } else {
            text(rt, brush, &f.day, &d.to_string(), r, if k % 7 >= 5 { ink.text2 } else { ink.text });
        }
    }
}

// ---------------------------------------------------------------- Batteries

/// An arc of the circle (cx, cy, r) from `a0` to `a1` degrees, clockwise from 12 o'clock.
unsafe fn arc(g: &Gfx, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) -> Option<ID2D1PathGeometry> {
    let at = |deg: f32| {
        let a = deg.to_radians();
        pt(cx + r * a.sin(), cy - r * a.cos())
    };
    let path = g.d2d.CreatePathGeometry().ok()?;
    let sink = path.Open().ok()?;
    sink.BeginFigure(at(a0), D2D1_FIGURE_BEGIN_HOLLOW);
    // Two halves at most: an arc segment can't describe a full circle.
    let mid = (a0 + a1) / 2.0;
    for end in [mid, a1] {
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: at(end),
            size: D2D_SIZE_F { width: r, height: r },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
    }
    sink.EndFigure(D2D1_FIGURE_END_OPEN);
    sink.Close().ok()?;
    Some(path)
}

/// The charging bolt, `h` tall, centred on (cx, cy).
unsafe fn bolt(g: &Gfx, cx: f32, cy: f32, h: f32) -> Option<ID2D1PathGeometry> {
    let k = h / 8.0;
    let pts = [(0.6, -4.0), (-2.4, 0.6), (-0.2, 0.6), (-0.8, 4.0), (2.4, -0.8), (0.2, -0.8)];
    path_from_points(&g.d2d, &[pts.iter().map(|&(x, y)| (cx + x * k, cy + y * k)).collect()])
}

/// One device of the Batteries widget.
struct Device<'a> {
    glyph: char,
    name: &'a str,
    level: u8,
    power: Power,
}

fn device_glyph(k: BtKind) -> char {
    match k {
        BtKind::Headphones => '\u{E7F6}',
        BtKind::Speaker => '\u{E7F5}',
        BtKind::Keyboard => '\u{E765}',
        BtKind::Mouse => '\u{E962}',
        BtKind::Gamepad => '\u{E7FC}',
        BtKind::Phone => '\u{E8EA}',
        BtKind::Computer => '\u{E7F8}',
        BtKind::Watch => '\u{E916}',
        BtKind::Other => '\u{E702}',
    }
}

/// What has a battery: this PC first (if it has one), then the connected Bluetooth devices.
/// Windows doesn't say whether those are charging.
fn devices(data: &Data) -> Vec<Device<'_>> {
    let pc = data.battery.map(|(level, power)| Device { glyph: '\u{E7F8}', name: "This PC", level, power });
    pc.into_iter().chain(data.bt.iter().map(|b| Device { glyph: device_glyph(b.kind), name: &b.name, level: b.level, power: Power::Battery })).collect()
}

impl Device<'_> {
    fn colour(&self, ink: &Ink) -> D2D1_COLOR_F {
        if self.level <= 20 && self.power != Power::Charging {
            ink.red
        } else {
            ink.green
        }
    }
}

/// One battery ring of diameter `d` centred on (cx, cy): the level as a green arc from 12
/// o'clock (red at 20 % and below), a bolt in a gap at the top while it charges, the device in
/// the middle; `dev` None = an empty track, `lone` = with this PC in it (nothing has a battery).
#[allow(clippy::too_many_arguments)]
unsafe fn ring(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, cx: f32, cy: f32, d: f32, dev: Option<&Device>, lone: bool) {
    let stroke = 5.5 * s;
    let r = (d - stroke) / 2.0;
    // While it charges the ring opens at the top for the bolt.
    let gap = if dev.is_some_and(|d| d.power != Power::Battery) { 24.0 } else { 0.0 };
    brush.SetColor(&ink.track);
    if gap > 0.0 {
        if let Some(a) = arc(g, cx, cy, r, gap, 360.0 - gap) {
            rt.DrawGeometry(&a, brush, stroke, &g.round);
        }
    } else {
        rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r, radiusY: r }, brush, stroke, None);
    }
    let middle = rf(cx - d / 2.0, cy - d / 2.0, cx + d / 2.0, cy + d / 2.0);
    let Some(dev) = dev else {
        if lone {
            text(rt, brush, &f.glyph, "\u{E7F4}", middle, ink.text3);
        }
        return;
    };
    let level = (dev.level as f32 / 100.0).clamp(0.0, 1.0);
    let fill = dev.colour(ink);
    if level > 0.0 {
        let end = gap + (360.0 - 2.0 * gap) * level;
        if let Some(a) = arc(g, cx, cy, r, gap, end.max(gap + 0.5)) {
            brush.SetColor(&fill);
            rt.DrawGeometry(&a, brush, stroke, &g.round);
        }
    }
    if gap > 0.0 {
        // Charging = the level's colour; on the adapter but not charging = the text colour
        // (never colour alone: the bolt is the sign, HIG).
        if let Some(b) = bolt(g, cx, cy - r, 13.0 * s) {
            brush.SetColor(&if dev.power == Power::Charging { fill } else { ink.text });
            rt.FillGeometry(&b, brush, None);
        }
    }
    text(rt, brush, &f.glyph, dev.glyph.encode_utf8(&mut [0; 4]), middle, ink.text);
}

/// Batteries: four rings like macOS (2 x 2), a device each; the rest are empty tracks.
unsafe fn batteries(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, data: &Data) {
    let (p, w) = (PAD * s, SIZE * s);
    let d = 57.0 * s;
    let list = devices(data);
    for i in 0..4 {
        let cx = if i % 2 == 0 { p + d / 2.0 } else { w - p - d / 2.0 };
        let cy = if i < 2 { p + d / 2.0 } else { w - p - d / 2.0 };
        ring(g, rt, brush, f, ink, s, cx, cy, d, list.get(i), i == 0 && list.is_empty());
    }
}

/// Batteries, medium: the four rings in a row, each device's level under it.
unsafe fn batteries_medium(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, data: &Data) {
    let (p, w) = (PAD * s, SIDE2 * s);
    let d = 62.0 * s;
    let cy = 74.0 * s;
    let step = (w - 2.0 * p - d) / 3.0;
    let list = devices(data);
    for i in 0..4 {
        let cx = p + d / 2.0 + step * i as f32;
        ring(g, rt, brush, f, ink, s, cx, cy, d, list.get(i), i == 0 && list.is_empty());
        if let Some(dev) = list.get(i) {
            let y = cy + d / 2.0 + 9.0 * s;
            text(rt, brush, &f.numeral, &format!("{}%", dev.level), rf(cx - d, y, cx + d, y + 20.0 * s), ink.text);
        }
    }
}

/// Rows of the large Batteries widget.
const BATTERY_ROWS: usize = 7;

/// Batteries, large: a list, each device with its name, level and a small battery.
unsafe fn batteries_large(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, data: &Data) {
    let (p, w) = (PAD * s, SIDE2 * s);
    let (row, top) = (44.0 * s, 8.0 * s);
    let list = devices(data);
    let tx = p + 34.0 * s;
    for (i, dev) in list.iter().take(BATTERY_ROWS).enumerate() {
        let y = top + i as f32 * row;
        let cy = y + row / 2.0;
        if i > 0 {
            let line = s.max(1.0) / 2.0;
            brush.SetColor(&ink.track);
            rt.FillRectangle(&rf(tx, y - line, w - p, y + line), brush);
        }
        text(rt, brush, &f.glyph_row, dev.glyph.encode_utf8(&mut [0; 4]), rf(p, y, p + 24.0 * s, y + row), ink.text);
        // The battery: an outline with its cap, filled to the level.
        let (bw, bh) = (25.0 * s, 12.0 * s);
        let b = rf(w - p - bw - 3.0 * s, cy - bh / 2.0, w - p - 3.0 * s, cy + bh / 2.0);
        brush.SetColor(&ink.text3);
        rt.DrawRoundedRectangle(&rr(b.left + 0.5 * s, b.top + 0.5 * s, b.right - 0.5 * s, b.bottom - 0.5 * s, 3.5 * s), brush, 1.0 * s, None);
        rt.FillRoundedRectangle(&rr(b.right + 1.0 * s, cy - 2.2 * s, b.right + 2.6 * s, cy + 2.2 * s, 0.8 * s), brush);
        let fill = ((bw - 4.0 * s) * dev.level.min(100) as f32 / 100.0).max(2.0 * s);
        brush.SetColor(&dev.colour(ink));
        rt.FillRoundedRectangle(&rr(b.left + 2.0 * s, b.top + 2.0 * s, b.left + 2.0 * s + fill, b.bottom - 2.0 * s, (2.0 * s).min(fill / 2.0)), brush);
        // While it charges: the bolt in front of it.
        let mut right = b.left - 8.0 * s;
        if dev.power != Power::Battery {
            if let Some(z) = bolt(g, right - 4.0 * s, cy, 12.0 * s) {
                brush.SetColor(&if dev.power == Power::Charging { dev.colour(ink) } else { ink.text });
                rt.FillGeometry(&z, brush, None);
            }
            right -= 13.0 * s;
        }
        let pct = format!("{}%", dev.level);
        text(rt, brush, &f.value, &pct, rf(right - 50.0 * s, y, right, y + row), ink.text2);
        let name = fit_text(g, &f.title, dev.name, right - g.measure(&f.value, &pct) - 10.0 * s - tx);
        text(rt, brush, &f.title, &name, rf(tx, y, right, y + row), ink.text);
    }
    if data.bt.is_empty() {
        let y = top + list.len() as f32 * row + 8.0 * s;
        let x = if list.is_empty() { p } else { tx };
        text(rt, brush, &f.sub, "Connected Bluetooth devices that report their battery appear here.", rf(x, y, w - p, y + 32.0 * s), ink.text2);
    }
}

// ---------------------------------------------------------------- Now Playing

/// The transport buttons (previous, play / pause, next) in a widget of `size`: their middles
/// and the height of each symbol, DIP.
fn transport(size: DeskSize) -> [(f32, f32, f32); 3] {
    let (cx, cy, step, play, skip) = if size == DeskSize::Small { (SIZE / 2.0, 133.0, 42.0, 18.0, 12.0) } else { (246.0, 122.0, 48.0, 23.0, 15.0) };
    [(cx - step, cy, skip), (cx, cy, play), (cx + step, cy, skip)]
}

/// The transport button at (x, y) DIP of the body.
pub(super) fn button_at(size: DeskSize, x: f32, y: f32) -> Option<usize> {
    // Targets that meet in the middle, 34 pt high (HIG: at least 28 on a Mac).
    let b = transport(size);
    let half = (b[1].0 - b[0].0) / 2.0;
    b.iter().position(|(cx, cy, _)| (x - cx).abs() < half && (y - cy).abs() <= 17.0)
}

/// What a held button adds to a picture's key.
pub(super) fn held(b: Option<(usize, bool)>) -> u64 {
    match b {
        Some((k, true)) => k as u64 + 1,
        _ => 0,
    }
}

/// A solid transport symbol, `h` high, centred on (cx, cy): 0 = back, 1 = play or (`playing`)
/// pause, 2 = forward.
#[allow(clippy::too_many_arguments)]
unsafe fn symbol(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, k: usize, playing: bool, cx: f32, cy: f32, h: f32) {
    // Corners rounded by a round-joined outline of the same colour (see-through colours: both as
    // one shape, else the outline shows where it overlaps).
    let soft = h * 0.12;
    if k == 1 && playing {
        for x in [cx - h * 0.40, cx + h * 0.10] {
            rt.FillRoundedRectangle(&rr(x, cy - h / 2.0, x + h * 0.30, cy + h / 2.0, soft), brush);
        }
        return;
    }
    let i = h / 2.0 - soft / 2.0;
    let tri = |x0: f32, x1: f32| vec![(x0, cy - i), (x1, cy), (x0, cy + i)];
    let figures = match k {
        // A triangle's weight sits left of its middle: a little to the right looks centred.
        1 => vec![tri(cx - h * 0.36, cx + h * 0.50)],
        0 => vec![tri(cx - h * 0.04, cx - h * 0.80), tri(cx + h * 0.80, cx + h * 0.04)],
        _ => vec![tri(cx - h * 0.80, cx - h * 0.04), tri(cx + h * 0.04, cx + h * 0.80)],
    };
    if let Some(p) = path_from_points(&g.d2d, &figures) {
        let c = brush.GetColor();
        let params = D2D1_LAYER_PARAMETERS {
            contentBounds: rf(cx - h, cy - h, cx + h, cy + h),
            geometricMask: std::mem::ManuallyDrop::new(None),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::identity(),
            opacity: c.a,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS_NONE,
        };
        brush.SetColor(&with_a(c, 1.0));
        rt.PushLayer(&params, None);
        rt.FillGeometry(&p, brush, None);
        rt.DrawGeometry(&p, brush, soft, &g.round);
        rt.PopLayer();
    }
}

/// The artwork's pixels as grey as the look wants them (premultiplied BGRA); None = as they are.
fn greyed(a: &Art, grey: f32) -> Option<Vec<u8>> {
    if grey <= 0.01 {
        return None;
    }
    let mut px = a.px.as_ref().clone();
    for p in px.as_chunks_mut::<4>().0 {
        let l = 0.0722 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.2126 * p[2] as f32;
        for c in &mut p[..3] {
            *c = (*c as f32 + (l - *c as f32) * grey).round() as u8;
        }
    }
    Some(px)
}

/// `greyed`, kept for as long as the artwork is this one: the widget is drawn again (its buttons,
/// its text) without going through every pixel.
fn greyed_once(a: Option<&Art>, grey: f32) -> Option<Rc<Vec<u8>>> {
    /// The artwork it was made from, how grey, the pixels.
    type Last = (Weak<Vec<u8>>, u32, Rc<Vec<u8>>);
    thread_local! {
        static LAST: RefCell<Option<Last>> = const { RefCell::new(None) };
    }
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if let (Some(a), Some((of, k, px))) = (a, &*last) {
            if *k == grey.to_bits() && of.upgrade().is_some_and(|of| Arc::ptr_eq(&of, &a.px)) {
                return Some(px.clone());
            }
        }
        *last = a.and_then(|a| Some((Arc::downgrade(&a.px), grey.to_bits(), Rc::new(greyed(a, grey)?))));
        last.as_ref().map(|l| l.2.clone())
    })
}

/// The artwork in `r`, or a quiet tile with a note.
#[allow(clippy::too_many_arguments)]
unsafe fn artwork(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, r: D2D_RECT_F, art: Option<&Art>) {
    let rad = 8.0 * s;
    // (Also without an artwork: the last one's goes.)
    let grey = if ink.art > 0.0 || art.is_none() { greyed_once(art, ink.art_grey) } else { None };
    if ink.art > 0.0 {
        if let (Some(a), Some(shape)) = (art, g.rounded(r, rad)) {
            let px: &Vec<u8> = grey.as_deref().unwrap_or(&a.px);
            let props = D2D1_BITMAP_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0 };
            if let Ok(bmp) = rt.CreateBitmap(D2D_SIZE_U { width: a.size, height: a.size }, Some(px.as_ptr() as *const _), a.size * 4, &props) {
                with_clip(rt, &shape, || rt.DrawBitmap(&bmp, Some(&r), ink.art, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None));
                return;
            }
        }
    }
    brush.SetColor(&ink.track);
    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
    if art.is_none() {
        text(rt, brush, &f.note, "\u{E8D6}", r, ink.text2);
    }
}

/// Now Playing (macOS Music): artwork, title, artist and the transport buttons; medium: a large
/// artwork at the left, the app's name over the title.
#[allow(clippy::too_many_arguments)]
unsafe fn now_playing(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, size: DeskSize, data: &Data, button: Option<(usize, bool)>) {
    let p = PAD * s;
    let small = size == DeskSize::Small;
    let m = data.media.as_ref();
    let side = if small { 56.0 * s } else { SIZE * s - 2.0 * p };
    artwork(g, rt, brush, f, ink, s, rf(p, p, p + side, p + side), m.and_then(|m| m.art.as_ref()));
    let (x0, x1, y) = if small { (p, SIZE * s - p, 78.0 * s) } else { (2.0 * p + side, SIDE2 * s - p, 41.0 * s) };
    let line = |fmt: &IDWriteTextFormat, t: &str, y: f32, c: D2D1_COLOR_F| {
        let t = fit_text(g, fmt, t, x1 - x0);
        text(rt, brush, fmt, &t, rf(x0, y, x1 + 20.0 * s, y + 16.0 * s), c);
    };
    match m {
        Some(m) => {
            if !small {
                line(&f.sub, &m.app, 18.0 * s, ink.text2);
            }
            line(&f.title, if m.title.is_empty() { &m.app } else { &m.title }, y, ink.text);
            line(&f.sub, &m.artist, y + 17.0 * s, ink.text2);
        }
        None => line(&f.title, "Not Playing", y, ink.text2),
    }
    for (k, (cx, cy, h)) in transport(size).into_iter().enumerate() {
        let down = button == Some((k, true));
        let c = if m.is_some() { ink.text } else { ink.text3 };
        brush.SetColor(&with_a(c, c.a * if down { 0.55 } else { 1.0 }));
        symbol(g, rt, brush, k, m.is_some_and(|m| m.playing), cx * s, cy * s, h * s * if down { 0.92 } else { 1.0 });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_buttons_are_where_they_are_drawn() {
        for size in [DeskSize::Small, DeskSize::Medium] {
            let (w, h) = extent(1.0, size.span());
            for (k, (cx, cy, d)) in transport(size).into_iter().enumerate() {
                assert_eq!(button_at(size, cx, cy), Some(k));
                assert!(cx - d > 0.0 && cx + d < w as f32 && cy + d / 2.0 < h as f32);
            }
            // The artwork and the title aren't buttons.
            assert_eq!(button_at(size, 30.0, 30.0), None);
            assert_eq!(button_at(size, 100.0, 85.0), None);
        }
    }

    #[test]
    fn another_citys_time() {
        // 12 December 2026, 18:00 UTC; this PC is at UTC+7 (one o'clock on the 13th).
        let utc = SYSTEMTIME { wYear: 2026, wMonth: 12, wDay: 12, wHour: 18, ..Default::default() };
        let d = Data { now: Now { year: 2026, month: 12, day: 13, weekday: 0, hour: 1, minute: 0 }, utc, ..Default::default() };
        let at = |zone: &str| elsewhere(&DeskOpt { zone: zone.into(), ..Default::default() }, &d).map(|(n, diff, day)| (n.hour, diff, day));
        assert_eq!(at("Tokyo Standard Time"), Some((3, "+2 h".into(), "Today")));
        assert_eq!(at("Pacific Standard Time"), Some((10, "\u{2212}15 h".into(), "Yesterday")));
        assert_eq!(at("India Standard Time"), Some((23, "\u{2212}1:30 h".into(), "Yesterday")));
        assert!(at("").is_none() && at("No Such Time").is_none());
        assert_eq!((difference(0), difference(345)), ("+0 h".into(), "+5:45 h".into()));
    }

    #[test]
    fn only_the_dates_of_a_list() {
        let e = |what: &str| CalEvent { day: 1, label: "1 Jan".into(), what: what.into(), days: 1, approx: false };
        let d = Data { events: vec![e("a"), e("b"), e("c")], under: vec!["Work".into(), "Home".into(), "Work".into()], ..Default::default() };
        let names = |l: &str| dates(&DeskOpt { list: l.into(), ..Default::default() }, &d).map(|e| e.what.clone()).collect::<String>();
        assert_eq!((names("").as_str(), names("Work").as_str(), names("Gone").as_str()), ("abc", "ac", ""));
        assert_eq!((next_month(&Now { year: 2026, month: 12, ..d.now }).year, next_month(&Now { year: 2026, month: 11, ..d.now }).month), (2027, 12));
    }

    #[test]
    fn this_pc_first_then_bluetooth() {
        let bt = |name: &str, level| BtBattery { name: name.into(), kind: BtKind::Mouse, level };
        let mut d = Data { battery: Some((50, Power::Charging)), bt: vec![bt("Mouse", 20), bt("Pen", 90)], ..Default::default() };
        assert_eq!(devices(&d).iter().map(|d| (d.name, d.level)).collect::<Vec<_>>(), vec![("This PC", 50), ("Mouse", 20), ("Pen", 90)]);
        // A desktop PC: only what has a battery.
        d.battery = None;
        assert_eq!(devices(&d).len(), 2);
    }

    #[test]
    fn artwork_goes_grey() {
        let a = Art { size: 1, px: std::sync::Arc::new(vec![0, 0, 255, 255]) };
        assert!(greyed(&a, 0.0).is_none());
        let g = greyed(&a, 1.0).unwrap();
        assert!(g[0] == g[1] && g[1] == g[2] && g[3] == 255 && g[0] == 54);
        // Kept for this artwork and look; another one is worked out anew, none is forgotten.
        let once = greyed_once(Some(&a), 1.0).unwrap();
        assert!(*once == g && std::rc::Rc::ptr_eq(&once, &greyed_once(Some(&a), 1.0).unwrap()));
        let b = Art { size: 1, px: std::sync::Arc::new(vec![255, 0, 0, 255]) };
        assert_eq!(greyed_once(Some(&b), 1.0).unwrap()[0], 18);
        assert!(greyed_once(Some(&b), 0.0).is_none() && greyed_once(None, 1.0).is_none());
    }
}
