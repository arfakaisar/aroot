//! The Weather widget (vault: HIG Widgets) and its symbols, drawn here like every other icon of
//! ours: solid shapes in one or two of the widget's colours.

use super::draw::{text, Fonts, PAD, SIDE2};
use super::look::Ink;
use super::*;
use crate::system::weather::{degrees, Forecast, Shown, Sky};

/// Older than this, the last weather says how old it is (two refreshes were missed).
pub(super) const OLD_MIN: u64 = 65;
/// Hours under the medium and the large one, days in the large one.
const HOURS: usize = 6;
const DAYS: usize = 5;

type Points = Vec<(f32, f32)>;

/// The figures as one shape (they may overlap: each is wound the same way).
unsafe fn shape(g: &Gfx, figures: &[Points]) -> Option<ID2D1PathGeometry> {
    let path = g.d2d.CreatePathGeometry().ok()?;
    let sink = path.Open().ok()?;
    sink.SetFillMode(D2D1_FILL_MODE_WINDING);
    for p in figures {
        let v: Vec<_> = p.iter().map(|p| pt(p.0, p.1)).collect();
        sink.BeginFigure(v[0], D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLines(&v[1..]);
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
    }
    sink.Close().ok()?;
    Some(path)
}

/// `a` without what `b` covers.
unsafe fn without(g: &Gfx, a: &ID2D1PathGeometry, b: &ID2D1PathGeometry) -> Option<ID2D1PathGeometry> {
    let path = g.d2d.CreatePathGeometry().ok()?;
    let sink = path.Open().ok()?;
    a.CombineWithGeometry(b, D2D1_COMBINE_MODE_EXCLUDE, None, 0.05, &sink).ok()?;
    sink.Close().ok()?;
    Some(path)
}

/// A line from a to b, `w` thick, with round ends (a = b: a disc).
fn pill(a: (f32, f32), b: (f32, f32), w: f32) -> Points {
    use std::f32::consts::{FRAC_PI_2, PI};
    let dir = (b.1 - a.1).atan2(b.0 - a.0);
    let mut v = Vec::with_capacity(42);
    for (c, from) in [(b, dir - FRAC_PI_2), (a, dir + FRAC_PI_2)] {
        for k in 0..=20 {
            let (y, x) = (from + k as f32 / 20.0 * PI).sin_cos();
            v.push((c.0 + x * w / 2.0, c.1 + y * w / 2.0));
        }
    }
    v
}

fn disc(x: f32, y: f32, r: f32) -> Points {
    pill((x, y), (x, y), 2.0 * r)
}

/// A cloud `w` wide whose middle is (x, y), every edge `grow` further out.
fn cloud(x: f32, y: f32, w: f32, grow: f32) -> Vec<Points> {
    let at = |dx: f32, dy: f32, r: f32| disc(x + dx * w, y + dy * w, r * w + grow);
    let foot = y + 0.145 * w;
    vec![pill((x - 0.345 * w, foot), (x + 0.345 * w, foot), 2.0 * (0.155 * w + grow)), at(-0.10, -0.06, 0.24), at(0.185, 0.03, 0.175)]
}

/// A sun: the disc and eight rays, `r` from the middle to a ray's end.
fn sun(x: f32, y: f32, r: f32) -> Vec<Points> {
    let mut v = vec![disc(x, y, r * 0.52)];
    for k in 0..8 {
        let (s, c) = (k as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
        v.push(pill((x + c * r * 0.76, y + s * r * 0.76), (x + c * r * 0.92, y + s * r * 0.92), r * 0.16));
    }
    v
}

/// A crescent moon.
unsafe fn moon(g: &Gfx, x: f32, y: f32, r: f32) -> Option<ID2D1PathGeometry> {
    let full = shape(g, &[disc(x, y, r * 0.86)])?;
    without(g, &full, &shape(g, &[disc(x + r * 0.42, y - r * 0.34, r * 0.74)])?)
}

/// The weather `sky` as a symbol about `h` high, centred on (x, y).
#[allow(clippy::too_many_arguments)]
unsafe fn symbol(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, ink: &Ink, sky: Sky, day: bool, x: f32, y: f32, h: f32) {
    let fill = |s: Option<ID2D1PathGeometry>, c: D2D1_COLOR_F| {
        if let Some(s) = s {
            brush.SetColor(&c);
            rt.FillGeometry(&s, brush, None);
        }
    };
    let grey = ink.text2;
    let w = h * 1.12;
    match sky {
        Sky::Clear if day => fill(shape(g, &sun(x, y, h * 0.54)), ink.orange),
        Sky::Clear => fill(moon(g, x, y, h * 0.52), ink.text),
        Sky::Partly => {
            // Behind the cloud, with a gap around it (see-through colours must not overlap).
            let (cx, cy) = (x + h * 0.02, y + h * 0.16);
            let (sx, sy) = (x + h * 0.20, y - h * 0.20);
            let back = if day { shape(g, &sun(sx, sy, h * 0.38)) } else { moon(g, sx, sy, h * 0.34) };
            let front = shape(g, &cloud(cx, cy, w * 0.92, h * 0.055));
            if let (Some(b), Some(f)) = (back, front) {
                fill(without(g, &b, &f), if day { ink.orange } else { ink.text });
            }
            fill(shape(g, &cloud(cx, cy, w * 0.92, 0.0)), grey);
        }
        Sky::Cloudy => fill(shape(g, &cloud(x, y, w, 0.0)), grey),
        Sky::Fog => {
            fill(shape(g, &cloud(x, y - h * 0.16, w * 0.92, 0.0)), grey);
            let lines = [(-0.44, 0.30, 0.31), (-0.28, 0.44, 0.47)].map(|(a, b, dy)| pill((x + a * h, y + dy * h), (x + b * h, y + dy * h), h * 0.085));
            fill(shape(g, &lines), grey);
        }
        _ => {
            fill(shape(g, &cloud(x, y - h * 0.16, w * 0.92, 0.0)), grey);
            let blue = ink.accent;
            // Slanted drops under the cloud.
            let drop = |dx: f32, dy: f32, len: f32| pill((x + (dx + len * 0.4) * h, y + dy * h), (x + dx * h, y + (dy + len) * h), h * 0.085);
            match sky {
                Sky::Drizzle => fill(shape(g, &[drop(-0.28, 0.27, 0.08), drop(-0.02, 0.36, 0.08), drop(0.22, 0.27, 0.08)]), blue),
                Sky::Rain => fill(shape(g, &[drop(-0.32, 0.25, 0.22), drop(-0.06, 0.25, 0.22), drop(0.20, 0.25, 0.22)]), blue),
                Sky::Sleet => {
                    fill(shape(g, &[drop(-0.32, 0.25, 0.22), drop(0.20, 0.25, 0.22)]), blue);
                    fill(shape(g, &[disc(x, y + 0.37 * h, h * 0.065)]), ink.text);
                }
                Sky::Snow => fill(shape(g, &[(-0.26, 0.29), (0.02, 0.41), (0.26, 0.29)].map(|(dx, dy)| disc(x + dx * h, y + dy * h, h * 0.065))), blue),
                _ => {
                    let b = [(0.08, 0.20), (-0.15, 0.38), (-0.01, 0.38), (-0.07, 0.56), (0.17, 0.33), (0.03, 0.33)];
                    fill(path_from_points(&g.d2d, &[b.iter().map(|&(a, c)| (x + a * h, y + c * h)).collect()]), ink.orange);
                }
            }
        }
    }
}

/// "14" or "2 PM" for an hour of the day.
fn hour_name(h: i64, h24: bool) -> String {
    let half = if h < 12 { "AM" } else { "PM" };
    match (h24, h % 12) {
        (true, _) => format!("{h:02}"),
        (false, 0) => format!("12 {half}"),
        (false, n) => format!("{n} {half}"),
    }
}

/// "35 min ago" / "3 h ago" / "2 days ago".
pub(super) fn ago(min: u64) -> String {
    match min {
        0..60 => format!("{min} min ago"),
        60..2880 => format!("{} h ago", min / 60),
        _ => format!("{} days ago", min / 1440),
    }
}

/// This widget's weather, if it has a city.
pub(super) fn of<'a>(opt: &DeskOpt, data: &'a Data) -> Option<&'a Shown> {
    data.weather.iter().find(|(at, _)| Some(*at) == opt.at).map(|(_, w)| w)
}

pub(super) fn fahrenheit(opt: &DeskOpt, data: &Data) -> bool {
    match opt.unit {
        TempUnit::Auto => data.us_units,
        u => u == TempUnit::Fahrenheit,
    }
}

/// Weather: the city, its temperature, the sky, the day's highest and lowest; medium: the next
/// hours too; large: and the next days.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn weather(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, size: DeskSize, opt: &DeskOpt, data: &Data) {
    let (p, small) = (PAD * s, size == DeskSize::Small);
    let w = if small { SIZE } else { SIDE2 } * s;
    let name = if opt.at.is_some() { opt.city.as_str() } else { "Weather" };
    let side = if small { w - p } else { w * 0.6 };
    text(rt, brush, &f.title, &fit_text(g, &f.title, name, side - p), rf(p, 13.0 * s, w, 29.0 * s), ink.text);
    let shown = of(opt, data);
    let Some(fc) = shown.and_then(|w| w.forecast.as_deref()) else {
        let quiet = Ink { orange: ink.text3, text2: ink.text3, text: ink.text3, ..*ink };
        symbol(g, rt, brush, &quiet, Sky::Partly, true, p + 17.0 * s, 58.0 * s, 34.0 * s);
        let t = match (opt.at, shown) {
            (None, _) => "Click to choose a city.",
            (_, Some(w)) if w.failed => "The weather can’t be loaded. Click to try again.",
            _ => "Loading…",
        };
        text(rt, brush, &f.sub, t, rf(p, 88.0 * s, w - p, 146.0 * s), ink.text2);
        return;
    };
    let (f_, age) = (fahrenheit(opt, data), shown.map(|w| w.age).unwrap_or(0));
    let old = age > OLD_MIN;
    let there = data.unix() + fc.offset;
    let today = fc.days.iter().find(|d| d.date == there.div_euclid(86400));
    text(rt, brush, &f.temp, &degrees(fc.temp, f_), rf(p - 2.0 * s, 28.0 * s, w, 76.0 * s), ink.text);
    // Old weather says so where today's range would be.
    let last = match today {
        _ if old => ago(age),
        Some(d) => format!("H:{}  L:{}", degrees(d.high, f_), degrees(d.low, f_)),
        None => String::new(),
    };
    let sky = fc.sky.name(fc.day);
    if small {
        symbol(g, rt, brush, ink, fc.sky, fc.day, p + 11.0 * s, 95.0 * s, 22.0 * s);
        text(rt, brush, &f.title, &fit_text(g, &f.title, sky, w - 2.0 * p), rf(p, 112.0 * s, w, 128.0 * s), ink.text);
        text(rt, brush, &f.sub, &last, rf(p, 129.0 * s, w, 145.0 * s), ink.text2);
        return;
    }
    symbol(g, rt, brush, ink, fc.sky, fc.day, w - p - 13.0 * s, 27.0 * s, 24.0 * s);
    text(rt, brush, &f.value, sky, rf(w / 2.0, 43.0 * s, w - p, 59.0 * s), ink.text);
    text(rt, brush, &f.sub_r, &last, rf(w / 2.0, 60.0 * s, w - p, 76.0 * s), ink.text2);
    hours(g, rt, brush, f, ink, s, fc, f_, data, old);
    if size == DeskSize::Large {
        days(g, rt, brush, f, ink, s, fc, f_, there);
    }
}

/// The next hours from now on: the hour, its symbol, its temperature.
#[allow(clippy::too_many_arguments)]
unsafe fn hours(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, fc: &Forecast, f_: bool, data: &Data, old: bool) {
    let now = data.unix();
    let mut cols: Vec<(String, Sky, bool, i32)> = Vec::new();
    if !old {
        cols.push(("Now".into(), fc.sky, fc.day, fc.temp));
    }
    cols.extend(fc.hours.iter().filter(|h| h.time > now).map(|h| (hour_name((h.time + fc.offset).rem_euclid(86400) / 3600, data.h24), h.sky, h.day, h.temp)));
    // The first and last symbol line up with the margins.
    let (p, cw) = ((PAD - 10.0) * s, (SIDE2 - 2.0 * PAD + 20.0) * s / HOURS as f32);
    for (i, (name, sky, day, t)) in cols.iter().take(HOURS).enumerate() {
        let x = p + cw * (i as f32 + 0.5);
        let r = |y: f32, h: f32| rf(x - cw / 2.0, y * s, x + cw / 2.0, (y + h) * s);
        text(rt, brush, &f.initial_l, name, r(84.0, 14.0), ink.text2);
        symbol(g, rt, brush, ink, *sky, *day, x, 112.0 * s, 20.0 * s);
        text(rt, brush, &f.mid, &degrees(*t, f_), r(127.0, 18.0), ink.text);
    }
}

/// The next days: the weekday, the symbol, lowest and highest with a bar between them that lies
/// where the day does in the whole span.
#[allow(clippy::too_many_arguments)]
unsafe fn days(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, fc: &Forecast, f_: bool, there: i64) {
    let (p, w) = (PAD * s, SIDE2 * s);
    let today = there.div_euclid(86400);
    let list: Vec<_> = fc.days.iter().filter(|d| d.date > today).take(DAYS).collect();
    let (top, row) = (158.0 * s, 32.0 * s);
    let (Some(lo), Some(hi)) = (list.iter().map(|d| d.low).min(), list.iter().map(|d| d.high).max()) else { return };
    let (b0, b1) = (178.0 * s, 288.0 * s);
    let at = |t: i32| b0 + (b1 - b0) * (t - lo) as f32 / (hi - lo).max(1) as f32;
    for (i, d) in list.iter().enumerate() {
        let y = top + i as f32 * row;
        let line = s.max(1.0) / 2.0;
        brush.SetColor(&ink.track);
        rt.FillRectangle(&rf(p, y - line, w - p, y + line), brush);
        // 1 January 1970 was a Thursday; 0 = Monday.
        let name = crate::system::locale::day((d.date + 3).rem_euclid(7) as usize);
        text(rt, brush, &f.title, &fit_text(g, &f.title, &name, 88.0 * s), rf(p, y, 130.0 * s, y + row), ink.text);
        symbol(g, rt, brush, ink, d.sky, true, 122.0 * s, y + row / 2.0, 20.0 * s);
        text(rt, brush, &f.value, &degrees(d.low, f_), rf(134.0 * s, y, 170.0 * s, y + row), ink.text2);
        text(rt, brush, &f.value, &degrees(d.high, f_), rf(290.0 * s, y, w - p, y + row), ink.text);
        let (cy, h) = (y + row / 2.0, 2.0 * s);
        brush.SetColor(&ink.track);
        rt.FillRoundedRectangle(&rr(b0, cy - h, b1, cy + h, h), brush);
        let a = at(d.low).min(b1 - 2.0 * h);
        brush.SetColor(&ink.orange);
        rt.FillRoundedRectangle(&rr(a, cy - h, at(d.high).max(a + 2.0 * h), cy + h, h), brush);
    }
    // The service asks for its name next to its data (CC BY 4.0).
    text(rt, brush, &f.sub_r, "Open-Meteo.com", rf(p, 322.0 * s, w - p, 338.0 * s), ink.text2);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hours_and_ages_have_names() {
        assert_eq!([0, 9, 12, 23].map(|h| hour_name(h, false)), ["12 AM", "9 AM", "12 PM", "11 PM"]);
        assert_eq!([0, 9, 23].map(|h| hour_name(h, true)), ["00", "09", "23"]);
        assert_eq!([5, 60, 179, 2880].map(ago), ["5 min ago", "1 h ago", "2 h ago", "2 days ago"]);
    }
}
