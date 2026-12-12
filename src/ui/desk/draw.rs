//! What each widget shows (vault: HIG Widgets). Everything is drawn in the widget's own space:
//! the body is (0, 0) .. (`SIZE`, `SIZE`) DIP, scaled by `s`.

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

fn lerp(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    let m = |x: f32, y: f32| x + (y - x) * t;
    col(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b), m(a.a, b.a))
}

/// The colours of a widget at `tone` (0 = the desktop is in front: full colour; 1 = an app is
/// in front: one colour, dimmed, like macOS fades its desktop widgets). Contrast themes have
/// no colour of their own: always the theme's text colours.
struct Ink {
    text: D2D1_COLOR_F,
    text2: D2D1_COLOR_F,
    text3: D2D1_COLOR_F,
    red: D2D1_COLOR_F,
    green: D2D1_COLOR_F,
    orange: D2D1_COLOR_F,
    accent: D2D1_COLOR_F,
    /// Text on a coloured mark (today's number on its disc).
    on_mark: D2D1_COLOR_F,
    track: D2D1_COLOR_F,
    tone: f32,
}

impl Ink {
    fn new(pal: &Palette, tone: f32) -> Ink {
        let tone = if pal.hc { 1.0 } else { tone.clamp(0.0, 1.0) };
        // Dimmed: everything a step back (never in a contrast theme).
        let k = if pal.hc { 1.0 } else { 1.0 - 0.22 * tone };
        let dim = |c: D2D1_COLOR_F| with_a(c, c.a * k);
        let to = |c: D2D1_COLOR_F, mono: D2D1_COLOR_F| dim(lerp(c, mono, tone));
        // The disc under today's number turns into the text colour: its number takes the
        // colour that reads on it.
        let knock = if pal.dark { col(0.0, 0.0, 0.0, 0.80) } else { col(1.0, 1.0, 1.0, 0.95) };
        Ink {
            text: dim(pal.text),
            text2: dim(pal.text2),
            text3: dim(pal.text3),
            red: to(pal.red, pal.text2),
            green: to(pal.green, pal.text),
            orange: to(pal.orange, pal.text),
            accent: to(pal.accent, pal.text2),
            on_mark: lerp(pal.on_accent, if pal.hc { pal.on_fill } else { knock }, tone),
            track: dim(with_a(pal.text, if pal.dark { 0.16 } else { 0.11 })),
            tone,
        }
    }
}

unsafe fn text(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, fmt: &IDWriteTextFormat, t: &str, r: D2D_RECT_F, c: D2D1_COLOR_F) {
    let v: Vec<u16> = t.encode_utf16().collect();
    brush.SetColor(&c);
    rt.DrawText(&v, fmt, &r, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
}

/// The plate and the content of one widget over its glass. `rect` = the body in `rt`.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn widget(g: &Gfx, rt: &ID2D1RenderTarget, f: &Fonts, pal: &Palette, s: f32, kind: DeskKind, data: &Data, tone: f32, rect: D2D_RECT_F) {
    let Ok(brush) = rt.CreateSolidColorBrush(&pal.text, None) else { return };
    // Full colour sits on a nearly solid plate (macOS widgets are opaque while the desktop is
    // in front); dimmed, only the glass is left and the wallpaper comes through.
    if pal.opaque.is_none() && tone < 1.0 {
        if let Some(shape) = g.glass_shape(rect, RADIUS * s) {
            let plate = if pal.dark { col(0.11, 0.11, 0.12, 0.62) } else { col(1.0, 1.0, 1.0, 0.62) };
            brush.SetColor(&with_a(plate, plate.a * (1.0 - tone)));
            rt.FillGeometry(&shape, &brush, None);
        }
    }
    let mut old = Matrix3x2::identity();
    rt.GetTransform(&mut old);
    rt.SetTransform(&(Matrix3x2::translation(rect.left, rect.top) * old));
    let ink = Ink::new(pal, tone);
    match kind {
        DeskKind::Clock => clock(g, rt, &brush, f, pal, &ink, s, data),
        DeskKind::Calendar => calendar(g, rt, &brush, f, &ink, s, data),
        DeskKind::Month => month(rt, &brush, f, &ink, s, data),
        DeskKind::Batteries => batteries(g, rt, &brush, f, &ink, s, data),
    }
    rt.SetTransform(&old);
}

// ---------------------------------------------------------------- Clock

/// Analog clock (macOS Clock, "City"): a round face with the twelve numerals, hour and minute
/// hands with a thin stem and a thick bar. No second hand: the picture changes once a minute.
#[allow(clippy::too_many_arguments)]
unsafe fn clock(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, pal: &Palette, ink: &Ink, s: f32, data: &Data) {
    let c = SIZE * s / 2.0;
    let r = (SIZE / 2.0 - PAD_TIGHT) * s;
    // Day face white, night face black (the appearance decides); dimmed, a faint disc.
    if !pal.hc {
        let solid = if pal.dark { col(0.0, 0.0, 0.0, 0.78) } else { col(1.0, 1.0, 1.0, 1.0) };
        let faint = if pal.dark { col(0.0, 0.0, 0.0, 0.22) } else { col(1.0, 1.0, 1.0, 0.30) };
        brush.SetColor(&lerp(solid, faint, ink.tone));
        rt.FillEllipse(&D2D1_ELLIPSE { point: pt(c, c), radiusX: r, radiusY: r }, brush);
        if !pal.dark {
            // White on the nearly white plate: a hairline keeps the face's edge.
            brush.SetColor(&col(0.0, 0.0, 0.0, 0.09 * (1.0 - ink.tone)));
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
    let top = 74.0 * s;
    let events: Vec<&CalEvent> = data.events.iter().filter(|e| e.days >= 0 || e.approx).take(2).collect();
    if events.is_empty() {
        text(rt, brush, &f.sub, "No upcoming dates", rf(p, top + 2.0 * s, w - p, SIZE * s - p), ink.text2);
        return;
    }
    let (row, gap) = (31.0 * s, 5.0 * s);
    for (i, e) in events.iter().enumerate() {
        let y = top + i as f32 * (row + gap);
        // Within two days: the colour that asks for attention (as the clock's dot in the bar).
        let bar = if !e.approx && e.days <= 2 { ink.orange } else { ink.accent };
        brush.SetColor(&bar);
        rt.FillRoundedRectangle(&rr(p, y + 1.0 * s, p + 3.0 * s, y + row - 1.0 * s, 1.5 * s), brush);
        let tx = p + 9.0 * s;
        let title = fit_text(g, &f.title, &e.what, w - p - tx);
        text(rt, brush, &f.title, &title, rf(tx, y, w - p, y + 16.0 * s), ink.text);
        let sub = fit_text(g, &f.sub, &when(e), w - p - tx);
        text(rt, brush, &f.sub, &sub, rf(tx, y + 16.0 * s, w - p + 20.0 * s, y + row), ink.text2);
    }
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

/// Batteries: four rings like macOS (2 x 2). The first is this PC: level as a green arc from
/// 12 o'clock (red at 20 % and below), a bolt in a gap at the top while it charges, the device
/// in the middle. The others stay empty tracks: Aroot knows no other device's battery.
unsafe fn batteries(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, data: &Data) {
    let (p, w) = (PAD * s, SIZE * s);
    let stroke = 5.5 * s;
    let d = 57.0 * s;
    let r = (d - stroke) / 2.0;
    for i in 0..4 {
        let cx = if i % 2 == 0 { p + d / 2.0 } else { w - p - d / 2.0 };
        let cy = if i < 2 { p + d / 2.0 } else { w - p - d / 2.0 };
        let dev = if i == 0 { data.battery } else { None };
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
        if i > 0 {
            continue;
        }
        let Some((pct, power)) = dev else {
            // A PC without a battery: the device alone.
            text(rt, brush, &f.glyph, "\u{E7F4}", rf(cx - d / 2.0, cy - d / 2.0, cx + d / 2.0, cy + d / 2.0), ink.text3);
            continue;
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
}
