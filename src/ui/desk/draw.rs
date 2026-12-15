//! What each widget shows (vault: HIG Widgets). Everything is drawn in the widget's own space:
//! the body is (0, 0) .. (`SIZE`, `SIZE`) DIP, scaled by `s`.

use super::look::{Ink, Look};
use super::*;

/// 16 pt content margin (HIG Widgets), 11 pt for a graphic that fills the widget.
const PAD: f32 = 16.0;
const PAD_TIGHT: f32 = 11.0;

/// Text formats of one widget, made for its monitor's scale.
pub(super) struct Fonts {
    /// Weekday / month name in capitals.
    caps: IDWriteTextFormat,
    /// The big date number.
    date: IDWriteTextFormat,
    title: IDWriteTextFormat,
    sub: IDWriteTextFormat,
    /// Clock numerals.
    numeral: IDWriteTextFormat,
    /// Month grid: weekday initials, days, today.
    initial: IDWriteTextFormat,
    day: IDWriteTextFormat,
    today: IDWriteTextFormat,
    glyph: IDWriteTextFormat,
}

impl Fonts {
    pub(super) fn new(g: &Gfx, s: f32) -> Result<Fonts> {
        let f = |size: f32, weight: DWRITE_FONT_WEIGHT, align: DWRITE_TEXT_ALIGNMENT| -> Result<IDWriteTextFormat> {
            let t = g.text_format_scaled(size * s, s, weight)?;
            unsafe { t.SetTextAlignment(align)? };
            Ok(t)
        };
        let (l, c) = (DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_CENTER);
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
            glyph: g.icon_format((22.0 * s).round())?,
        })
    }
}

unsafe fn text(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, fmt: &IDWriteTextFormat, t: &str, r: D2D_RECT_F, c: D2D1_COLOR_F) {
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

/// The content of one widget over its glass and plate (`plate`). `rect` = the body in `rt`.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn widget(g: &Gfx, rt: &ID2D1RenderTarget, f: &Fonts, pal: &Palette, s: f32, kind: DeskKind, size: DeskSize, data: &Data, lk: &Look, rect: D2D_RECT_F) {
    let Ok(brush) = rt.CreateSolidColorBrush(&pal.text, None) else { return };
    let mut old = Matrix3x2::identity();
    rt.GetTransform(&mut old);
    let content = |ink: &Ink, dx: f32, dy: f32| {
        rt.SetTransform(&(Matrix3x2::translation(rect.left + dx, rect.top + dy) * old));
        let medium = size == DeskSize::Medium;
        match kind {
            DeskKind::Clock => clock(g, rt, &brush, f, pal, ink, s, data),
            DeskKind::Calendar if medium => calendar_medium(g, rt, &brush, f, ink, s, data),
            DeskKind::Calendar => calendar(g, rt, &brush, f, ink, s, data),
            DeskKind::Month => month(rt, &brush, f, ink, s, data),
            DeskKind::Batteries if medium => batteries_medium(g, rt, &brush, f, ink, s, data),
            DeskKind::Batteries => batteries(g, rt, &brush, f, ink, s, data),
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

/// The content's soft shadow: (dx, dy, alpha) of each pass, DIP.
const SHADOW: [(f32, f32, f32); 5] = [(0.0, 1.0, 0.16), (0.0, 1.8, 0.08), (0.9, 1.2, 0.06), (-0.9, 1.2, 0.06), (0.0, 0.0, 0.10)];

// ---------------------------------------------------------------- Clock

/// Analog clock (macOS Clock, "City"): a round face with the twelve numerals, hour and minute
/// hands with a thin stem and a thick bar. No second hand: the picture changes once a minute.
#[allow(clippy::too_many_arguments)]
unsafe fn clock(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, pal: &Palette, ink: &Ink, s: f32, data: &Data) {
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
    let now = &data.now;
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

// ---------------------------------------------------------------- Calendar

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
unsafe fn calendar(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, data: &Data) {
    let (p, w) = (PAD * s, SIZE * s);
    let now = &data.now;
    text(rt, brush, &f.caps, WEEKDAYS[(now.weekday % 7) as usize], rf(p, 13.0 * s, w - p, 27.0 * s), ink.red);
    // The digits' left bearing is taken out, so the number lines up with the capitals.
    text(rt, brush, &f.date, &now.day.to_string(), rf(p - 2.0 * s, 24.0 * s, w - p, 66.0 * s), ink.text);
    events(g, rt, brush, f, ink, s, data, p, w - p, 74.0 * s, 2);
}

/// The next `n` dates as rows (a coloured bar, the title, when) between x0 and x1 from `top`.
#[allow(clippy::too_many_arguments)]
unsafe fn events(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, data: &Data, x0: f32, x1: f32, top: f32, n: usize) {
    let events: Vec<&CalEvent> = data.events.iter().filter(|e| e.days >= 0 || e.approx).take(n).collect();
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
unsafe fn calendar_medium(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, data: &Data) {
    let p = PAD * s;
    let w = super::width(1.0, 2) as f32 * s;
    let left = 128.0 * s;
    let now = &data.now;
    text(rt, brush, &f.caps, WEEKDAYS[(now.weekday % 7) as usize], rf(p, 13.0 * s, left, 27.0 * s), ink.red);
    text(rt, brush, &f.date, &now.day.to_string(), rf(p - 2.0 * s, 24.0 * s, left, 66.0 * s), ink.text);
    let m = now.month.clamp(1, 12) as usize;
    let month = format!("{}{} {}", &MONTHS[m - 1][..1], MONTHS[m - 1][1..].to_lowercase(), now.year);
    text(rt, brush, &f.sub, &month, rf(p, 68.0 * s, left, 84.0 * s), ink.text2);
    events(g, rt, brush, f, ink, s, data, left + 8.0 * s, w - p, 14.0 * s, 3);
}

// ---------------------------------------------------------------- Month

/// Calendar, "Month": the month in red capitals and its days, Monday first like the Calendar
/// panel, today on a red disc.
unsafe fn month(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, data: &Data) {
    use crate::features::today::days_from_civil;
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
    let first = days_from_civil(now.year, m, 1);
    let lead = (first + 3).rem_euclid(7); // 0 = Monday
    let (ny, nm) = if m == 12 { (now.year + 1, 1) } else { (now.year, m + 1) };
    let len = days_from_civil(ny, nm, 1) - first;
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

/// One battery ring of diameter `d` centred on (cx, cy): the level as a green arc from 12
/// o'clock (red at 20 % and below), a bolt in a gap at the top while it charges, the device in
/// the middle; `dev` None = an empty track (`pc` = this PC without a battery: its glyph).
#[allow(clippy::too_many_arguments)]
unsafe fn ring(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, cx: f32, cy: f32, d: f32, dev: Option<(u8, Power)>, pc: bool) {
    let stroke = 5.5 * s;
    let r = (d - stroke) / 2.0;
    // While it charges the ring opens at the top for the bolt.
    let gap = if dev.is_some_and(|(_, pw)| pw != Power::Battery) { 24.0 } else { 0.0 };
    brush.SetColor(&ink.track);
    if gap > 0.0 {
        if let Some(a) = arc(g, cx, cy, r, gap, 360.0 - gap) {
            rt.DrawGeometry(&a, brush, stroke, &g.round);
        }
    } else {
        rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r, radiusY: r }, brush, stroke, None);
    }
    if !pc {
        return;
    }
    let Some((pct, power)) = dev else {
        // A PC without a battery: the device alone.
        text(rt, brush, &f.glyph, "\u{E7F4}", rf(cx - d / 2.0, cy - d / 2.0, cx + d / 2.0, cy + d / 2.0), ink.text3);
        return;
    };
    let level = (pct as f32 / 100.0).clamp(0.0, 1.0);
    let fill = if pct <= 20 && power != Power::Charging { ink.red } else { ink.green };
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
            brush.SetColor(&if power == Power::Charging { fill } else { ink.text });
            rt.FillGeometry(&b, brush, None);
        }
    }
    text(rt, brush, &f.glyph, "\u{E7F8}", rf(cx - d / 2.0, cy - d / 2.0, cx + d / 2.0, cy + d / 2.0), ink.text);
}

/// Batteries: four rings like macOS (2 x 2). The first is this PC; the others stay empty
/// tracks: Aroot knows no other device's battery.
unsafe fn batteries(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, data: &Data) {
    let (p, w) = (PAD * s, SIZE * s);
    let d = 57.0 * s;
    for i in 0..4 {
        let cx = if i % 2 == 0 { p + d / 2.0 } else { w - p - d / 2.0 };
        let cy = if i < 2 { p + d / 2.0 } else { w - p - d / 2.0 };
        ring(g, rt, brush, f, ink, s, cx, cy, d, if i == 0 { data.battery } else { None }, i == 0);
    }
}

/// Batteries, medium: the four rings in a row, the level under this PC's.
unsafe fn batteries_medium(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, data: &Data) {
    let p = PAD * s;
    let w = super::width(1.0, 2) as f32 * s;
    let d = 62.0 * s;
    let cy = 74.0 * s;
    let step = (w - 2.0 * p - d) / 3.0;
    for i in 0..4 {
        let cx = p + d / 2.0 + step * i as f32;
        ring(g, rt, brush, f, ink, s, cx, cy, d, if i == 0 { data.battery } else { None }, i == 0);
        if let (0, Some((pct, _))) = (i, data.battery) {
            let y = cy + d / 2.0 + 9.0 * s;
            text(rt, brush, &f.numeral, &format!("{pct}%"), rf(cx - d, y, cx + d, y + 20.0 * s), ink.text);
        }
    }
}
