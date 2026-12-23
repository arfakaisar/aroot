//! Off-screen renders of the widgets (`--desk-render`): no window is shown.

use super::*;
use crate::system::devices::{Art, BtKind};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

fn event(what: &str, label: &str, days: i64, approx: bool) -> CalEvent {
    // From Saturday, 12 December 2026.
    CalEvent { day: crate::features::today::days_from_civil(2026, 12, 12) + days, label: label.into(), what: what.into(), days, approx }
}

/// A stand-in artwork: a soft sunset.
fn art() -> Art {
    let n = 288u32;
    let mut px = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let (u, v) = (x as f32 / n as f32, y as f32 / n as f32);
            let sun = (1.0 - ((u - 0.62).powi(2) + (v - 0.42).powi(2)).sqrt() * 5.0).clamp(0.0, 1.0);
            let sea = v > 0.62;
            let c = if sea { [0.16 + 0.25 * (1.0 - u), 0.18, 0.42] } else { [0.95 - 0.35 * v, 0.45 + 0.25 * v, 0.40 + 0.35 * (1.0 - v)] };
            let c = c.map(|c| ((c + (1.0 - c) * sun.sqrt() * 0.9).clamp(0.0, 1.0) * 255.0) as u8);
            px.extend([c[2], c[1], c[0], 255]);
        }
    }
    Art { size: n, px: std::sync::Arc::new(px) }
}

pub(super) fn sample(hour: u32, minute: u32) -> Data {
    let bt = |name: &str, kind, level| BtBattery { name: name.into(), kind, level };
    Data {
        // Saturday, 12 December 2026.
        now: Now { year: 2026, month: 12, day: 12, weekday: 6, hour, minute },
        events: vec![event("Team review", "14 Dec", 2, false), event("Winter break begins", "21 Dec", 9, false)],
        battery: Some((78, Power::Battery)),
        bt: vec![bt("WH-1000XM4", BtKind::Headphones, 90), bt("MX Master 3S", BtKind::Mouse, 15)],
        media: Some(MediaInfo { title: "Evening Waves".into(), artist: "Aroot Ensemble".into(), app: "Spotify".into(), playing: true, art: Some(art()), ..Default::default() }),
        // This PC in Cupertino (UTC-8).
        utc: SYSTEMTIME { wYear: 2026, wMonth: 12, wDay: if hour >= 16 { 13 } else { 12 }, wDayOfWeek: 6, wHour: ((hour + 8) % 24) as u16, wMinute: minute as u16, ..Default::default() },
        under: vec!["School".into(), "Holidays".into()],
        weather: vec![(HERE, weather::Shown { forecast: Some(Arc::new(forecast(190))), age: 4, failed: false })],
        us_units: false,
        h24: false,
        tasks: vec![(NOTE.into(), list(&["Water the plants", "Call the dentist", "Return the library books"], 2))],
        ticked: Vec::new(),
    }
}

/// The sample city's place, and the sample note.
const HERE: weather::At = (3732, -12203);
const NOTE: &str = "C:\\Notes\\Reminders.md";

/// A day and a week there from 10:09 on 12 December, `temp` tenths of a degree now.
fn forecast(temp: i32) -> weather::Forecast {
    use weather::{Day, Forecast, Hour, Sky};
    let today = crate::features::today::days_from_civil(2026, 12, 12);
    let skies = [Sky::Clear, Sky::Partly, Sky::Cloudy, Sky::Rain, Sky::Thunder, Sky::Snow, Sky::Fog];
    Forecast {
        temp,
        sky: Sky::Partly,
        day: true,
        offset: -8 * 3600,
        hours: (0..36).map(|k| Hour { time: today * 86400 + (18 + k) * 3600, temp: temp + [0, 12, 21, 15, -4, -30][(k % 6) as usize], sky: skies[(k % 7) as usize], day: (k + 10) % 24 < 17 && (k + 10) % 24 > 6 }).collect(),
        days: (0..7).map(|k| Day { date: today + k, low: temp - 90 + 7 * k as i32, high: temp + 15 * ((k as i32 * 2) % 5), sky: skies[k as usize] }).collect(),
    }
}

fn list(open: &[&str], done: usize) -> Arc<tasks::List> {
    let open = open.iter().enumerate().map(|(i, t)| tasks::Task::sample(t, i)).collect();
    Arc::new(tasks::List { state: tasks::State::Ok, open, done, note: 0 })
}

/// The options a sample widget has.
fn sample_opt(kind: DeskKind) -> DeskOpt {
    match kind {
        DeskKind::Weather => DeskOpt { city: "Cupertino".into(), at: Some(HERE), ..Default::default() },
        DeskKind::Reminders => DeskOpt { file: NOTE.into(), ..Default::default() },
        _ => DeskOpt::default(),
    }
}

fn zone(city: &str, zone: &str) -> DeskOpt {
    DeskOpt { city: city.into(), zone: zone.into(), ..Default::default() }
}

/// Clocks elsewhere, and every state of Weather and Reminders: options, data.
fn states_of(kind: DeskKind) -> Vec<(DeskOpt, Data)> {
    let d = || sample(10, 9);
    let here = sample_opt(kind);
    match kind {
        DeskKind::Clock => vec![
            (here, d()),
            (zone("Cupertino", "Pacific Standard Time"), d()),
            (zone("Tokyo", "Tokyo Standard Time"), d()),
            (zone("New Delhi", "India Standard Time"), d()),
            (zone("Petropavlovsk-Kamchatsky", "Russia Time Zone 11"), d()),
            // At 0:30 here it is yesterday in Honolulu.
            (zone("Honolulu", "Hawaiian Standard Time"), sample(0, 30)),
            // A zone this Windows doesn't know: this PC's time.
            (zone("Nowhere", "No Such Time"), d()),
        ],
        DeskKind::Weather => {
            let shown = |forecast: Option<weather::Forecast>, age, failed| Data { weather: vec![(HERE, weather::Shown { forecast: forecast.map(Arc::new), age, failed })], ..d() };
            let long = DeskOpt { city: "San Fernando del Valle de Catamarca".into(), ..here.clone() };
            let f = DeskOpt { unit: TempUnit::Fahrenheit, ..here.clone() };
            vec![
                (DeskOpt::default(), d()),
                (here.clone(), shown(None, 0, false)),
                (here.clone(), shown(None, 0, true)),
                (here.clone(), shown(Some(forecast(190)), 185, true)),
                (long, shown(Some(forecast(-123)), 4, false)),
                (f, Data { h24: true, ..shown(Some(forecast(384)), 4, false) }),
            ]
        }
        _ => {
            let with = |l: Arc<tasks::List>| Data { tasks: vec![(NOTE.into(), l)], ..d() };
            let state = |state| Arc::new(tasks::List { state, ..Default::default() });
            let many: Vec<String> = (1..=14).map(|k| if k == 2 { "A task with a long description that does not fit on one line of any widget".into() } else { format!("Task number {k}") }).collect();
            let many: Vec<&str> = many.iter().map(|s| s.as_str()).collect();
            let mut ticked = with(list(&many, 0));
            ticked.ticked = vec![(NOTE.into(), ticked.tasks[0].1.open[0].clone())];
            let long = DeskOpt { file: "C:\\Notes\\A note with a rather long name.md".into(), ..Default::default() };
            let long_data = Data { tasks: vec![(long.file.clone(), list(&["Water the plants"], 0))], ..d() };
            vec![
                (DeskOpt::default(), d()),
                (here.clone(), with(state(tasks::State::Loading))),
                (here.clone(), with(state(tasks::State::Missing))),
                (here.clone(), with(state(tasks::State::Unreadable))),
                (here.clone(), with(list(&[], 0))),
                (here.clone(), with(list(&[], 5))),
                (here, ticked),
                (long, long_data),
            ]
        }
    }
}

/// A state of the options' window: kind, options, typed text, found cities, status, Tabs.
type Pose = (DeskKind, DeskOpt, &'static str, Option<Vec<weather::Place>>, &'static str, usize);

/// The options' window in its states.
fn editors(g: &Gfx, pal: &Palette, s: f32, path: &std::path::Path) -> Result<()> {
    use super::edit::View;
    use weather::Place;
    let place = |n: &str, r: &str, at| Place { name: n.into(), region: r.into(), at };
    let found = vec![
        place("Cupertino", "California, United States", HERE),
        place("San Fernando del Valle de Catamarca", "Catamarca, Argentina", (-2847, -6579)),
        place("Springfield", "Illinois, United States", (3980, -8964)),
        place("Springfield", "Missouri, United States", (3722, -9330)),
        place("Springfield", "Oregon, United States", (4405, -12302)),
    ];
    let list = DeskOpt { list: "Holidays".into(), ..Default::default() };
    let w = sample_opt(DeskKind::Weather);
    let poses: Vec<Pose> = vec![
        (DeskKind::Clock, zone("Tokyo", "Tokyo Standard Time"), "", None, "", 0),
        (DeskKind::Clock, DeskOpt::default(), "san", None, "", 0),
        (DeskKind::Month, list, "", None, "", 2),
        (DeskKind::Weather, DeskOpt::default(), "", None, "", 0),
        (DeskKind::Weather, w.clone(), "Springfield", Some(found), "", 1),
        (DeskKind::Weather, w, "Cupertino", None, "Can’t reach Open-Meteo", 2),
    ];
    let mut views = Vec::new();
    for (kind, opt, q, f, status, tab) in poses {
        let mut v = View::new(g.handle(), pal, s, kind, &opt)?;
        if !q.is_empty() || tab > 0 {
            v.pose(q, f, status, tab);
        }
        views.push(v);
    }
    let pad = 44.0 * s;
    let (cw, ch) = views.iter().fold((0.0f32, 0.0f32), |a, v| (a.0.max(v.size().0), a.1.max(v.size().1)));
    let (w, h) = ((3.0 * (cw + pad) + pad) as i32, (2.0 * (ch + pad) + pad) as i32);
    let surf = Surface::new(g, w, h)?;
    let rt: ID2D1RenderTarget = (*surf.rt).clone();
    unsafe {
        rt.BeginDraw();
        fill_paper(&rt, &paper_for(pal), w, h);
        for (i, v) in views.iter().enumerate() {
            rt.SetTransform(&Matrix3x2::translation(pad + (i % 3) as f32 * (cw + pad), pad + (i / 3) as f32 * (ch + pad)));
            v.draw(&rt);
        }
        rt.SetTransform(&Matrix3x2::identity());
        rt.EndDraw(None, None)?;
    }
    surf.save_png(path)
}

/// More dates than the large Calendar lists.
fn many_dates() -> Vec<CalEvent> {
    let mut v = vec![event("Team review", "14 Dec", 2, false), event("Winter break begins", "21 Dec", 9, false), event("New Year", "1 Jan", 20, false)];
    v.extend((1..=6).map(|k| event(&format!("Workshop, part {k}"), &format!("{} Jan", 3 + k), 22 + k, false)));
    v
}

/// A widget and what it shows.
type Sample = (DeskKind, Data);

/// One widget on a sheet: what it shows and how it looks.
#[derive(Clone)]
struct Tile {
    kind: DeskKind,
    size: DeskSize,
    opt: DeskOpt,
    data: Data,
    style: WidgetStyle,
    tone: f32,
}

/// A stand-in wallpaper: a diagonal gradient between two colours.
#[derive(Clone, Copy)]
struct Paper {
    name: &'static str,
    a: D2D1_COLOR_F,
    b: D2D1_COLOR_F,
}

impl Paper {
    /// The colour the glass and the wallpaper tint are simulated over (its middle).
    fn mid(&self) -> D2D1_COLOR_F {
        col((self.a.r + self.b.r) / 2.0, (self.a.g + self.b.g) / 2.0, (self.a.b + self.b.b) / 2.0, 1.0)
    }

    fn rgb(&self) -> tint::Rgb {
        let m = self.mid();
        [m.r, m.g, m.b]
    }
}

const fn rgb(r: f32, g: f32, b: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a: 1.0 }
}

const LIGHT: Paper = Paper { name: "light", a: rgb(0.62, 0.78, 0.95), b: rgb(0.96, 0.80, 0.70) };
const DARK: Paper = Paper { name: "dark", a: rgb(0.10, 0.16, 0.30), b: rgb(0.30, 0.12, 0.26) };
/// The warm, light wallpaper of the macOS 27 recordings.
const AMBER: Paper = Paper { name: "amber", a: rgb(0.80, 0.56, 0.30), b: rgb(0.96, 0.88, 0.74) };
/// Nearly white: the hardest case for white content.
const WHITE: Paper = Paper { name: "white", a: rgb(0.97, 0.97, 0.98), b: rgb(0.88, 0.89, 0.92) };

/// The paper the plain sheets use for a theme.
fn paper_for(pal: &Palette) -> Paper {
    if pal.dark {
        DARK
    } else {
        LIGHT
    }
}

unsafe fn fill_paper(rt: &ID2D1RenderTarget, p: &Paper, w: i32, h: i32) {
    if let Some(br) = linear(rt, pt(0.0, 0.0), pt(w as f32, h as f32), &[(0.0, p.a), (1.0, p.b)]) {
        rt.FillRectangle(&rf(0.0, 0.0, w as f32, h as f32), &br);
    }
}

/// One widget over its glass at `body`, as the live widget draws it (`Desk::draw`); `drag` =
/// being dragged (its glass see-through as the window's opacity makes it).
#[allow(clippy::too_many_arguments)]
unsafe fn tile(g: &Gfx, rt: &ID2D1RenderTarget, fonts: &Fonts, pal: &Palette, dark: &Palette, s: f32, t: &Tile, wall: tint::Rgb, body: D2D_RECT_F, drag: bool) {
    let glass = look::glass(pal, t.style);
    let lk = look::look(pal, dark, t.style, t.tone, wall, glass, drag);
    let gp = if glass.dark && !pal.dark { dark } else { pal };
    let (kind, tint) = if glass.clear { (Glass::Clear, gp.glass) } else { (Glass::Regular, gp.menu_glass) };
    let params = D2D1_LAYER_PARAMETERS {
        contentBounds: rf(-1e6, -1e6, 1e6, 1e6),
        geometricMask: std::mem::ManuallyDrop::new(None),
        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: Matrix3x2::identity(),
        opacity: if drag { DRAG_OPACITY } else { 1.0 },
        opacityBrush: std::mem::ManuallyDrop::new(None),
        layerOptions: D2D1_LAYER_OPTIONS_NONE,
    };
    rt.PushLayer(&params, None);
    draw_glass_as(kind, g, rt, body, RADIUS * s, s, gp, tint, true);
    if glass.clear {
        crate::ui::gfx::clear_rim(g, rt, body, RADIUS * s, s, gp);
    }
    rt.PopLayer();
    // The simulated face is drawn with the chrome: the plate over it (live, under the rim).
    draw::plate(g, rt, &lk, s, body);
    draw::widget(g, rt, fonts, pal, s, t.kind, t.size, &t.opt, &t.data, None, &lk, body);
}

/// The widgets `items` on monitor 0 of `mons` as the live ones are laid out (`layout`), drawn
/// on `rt` whose top-left is the screen point `origin`, over a wallpaper of colour `wall` (the
/// desktop render puts them over Aroot's desktop). Full colour (the desktop is in front).
pub fn draw_layout(g: &Gfx, rt: &ID2D1RenderTarget, pal: &Palette, items: &[DeskItem], mons: &[Mon], origin: (i32, i32), wall: D2D1_COLOR_F) {
    let Some(s) = mons.first().map(|m| m.s) else { return };
    let Ok(fonts) = Fonts::new(g, s) else { return };
    let dark = dark_of(pal);
    set_sim_backdrop(Some(wall));
    for (w, (m, r)) in items.iter().zip(layout(items, mons)) {
        if m != 0 {
            continue;
        }
        let t = Tile { kind: w.kind, size: w.size, opt: sample_opt(w.kind), data: sample(10, 9), style: WidgetStyle::Default, tone: 0.0 };
        let body = rf((r.left - origin.0) as f32, (r.top - origin.1) as f32, (r.right - origin.0) as f32, (r.bottom - origin.1) as f32);
        unsafe { tile(g, rt, &fonts, pal, &dark, s, &t, [wall.r, wall.g, wall.b], body, false) };
    }
    set_sim_backdrop(None);
}

/// Cells a row of tiles takes, across and down.
fn cells(row: &[Option<Tile>]) -> Span {
    let span = |t: &Option<Tile>| t.as_ref().map(|t| t.size.span()).unwrap_or((1, 1));
    (row.iter().map(|t| span(t).0).sum(), row.iter().map(|t| span(t).1).max().unwrap_or(1))
}

/// One sheet: rows of widgets (None = an empty cell) over a stand-in wallpaper, as PNG.
fn sheet(g: &Gfx, pal: &Palette, s: f32, paper: &Paper, rows: &[Vec<Option<Tile>>], path: &std::path::Path) -> Result<()> {
    let (sz, gap) = unit(s);
    let pad = (40.0 * s) as i32;
    let n = rows.iter().map(|r| cells(r).0).max().unwrap_or(1).max(1);
    let m = rows.iter().map(|r| cells(r).1).sum::<i32>().max(1);
    let (w, h) = (2 * pad + n * sz + (n - 1) * gap, 2 * pad + m * sz + (m - 1) * gap);
    let surf = Surface::new(g, w, h)?;
    let fonts = Fonts::new(g, s)?;
    let dark = dark_of(pal);
    let rt: ID2D1RenderTarget = (*surf.rt).clone();
    unsafe {
        rt.BeginDraw();
        fill_paper(&rt, paper, w, h);
        // The DWM face is simulated over the paper's middle colour.
        set_sim_backdrop(Some(paper.mid()));
        let mut j = 0;
        for row in rows {
            let mut i = 0;
            for t in row {
                let span = t.as_ref().map(|t| t.size.span()).unwrap_or((1, 1));
                if let Some(t) = t {
                    let (x, y) = ((pad + i * (sz + gap)) as f32, (pad + j * (sz + gap)) as f32);
                    let (wd, ht) = extent(s, span);
                    tile(g, &rt, &fonts, pal, &dark, s, t, paper.rgb(), rf(x, y, x + wd as f32, y + ht as f32), false);
                }
                i += span.0;
            }
            j += cells(row).1;
        }
        set_sim_backdrop(None);
        rt.EndDraw(None, None)?;
    }
    surf.save_png(path)
}

/// A widget being dragged: a 2 x 2 corner of the grid, Clock and Calendar in their cells, the
/// Batteries widget held over the Calendar, see-through, the outline at the cell it would land in.
fn drag_sheet(g: &Gfx, pal: &Palette, s: f32, paper: &Paper, style: WidgetStyle, path: &std::path::Path) -> Result<()> {
    let (sz, gap) = unit(s);
    let pad = (40.0 * s) as i32;
    let (w, h) = (2 * pad + 2 * sz + gap + sz / 2, 2 * pad + 2 * sz + gap);
    let surf = Surface::new(g, w, h)?;
    let fonts = Fonts::new(g, s)?;
    let dark = dark_of(pal);
    let rt: ID2D1RenderTarget = (*surf.rt).clone();
    let cell = |c: i32, r: i32| {
        let (x, y) = ((w - pad - sz - c * (sz + gap)) as f32, (pad + r * (sz + gap)) as f32);
        rf(x, y, x + sz as f32, y + sz as f32)
    };
    let t = |kind| Tile { kind, size: DeskSize::Small, opt: sample_opt(kind), data: sample(10, 9), style, tone: 0.0 };
    unsafe {
        rt.BeginDraw();
        fill_paper(&rt, paper, w, h);
        set_sim_backdrop(Some(paper.mid()));
        tile(g, &rt, &fonts, pal, &dark, s, &t(DeskKind::Clock), paper.rgb(), cell(0, 0), false);
        tile(g, &rt, &fonts, pal, &dark, s, &t(DeskKind::Calendar), paper.rgb(), cell(0, 1), false);
        // It came from (1, 0) and would land in (1, 1).
        draw_outline(g, &rt, cell(1, 1), s);
        let home = cell(1, 1);
        let (dx, dy) = (0.42 * sz as f32, -0.30 * sz as f32);
        let held = rf(home.left + dx, home.top + dy, home.right + dx, home.bottom + dy);
        tile(g, &rt, &fonts, pal, &dark, s, &t(DeskKind::Batteries), paper.rgb(), held, true);
        set_sim_backdrop(None);
        rt.EndDraw(None, None)?;
    }
    surf.save_png(path)
}

/// Contrast of the primary text against what is behind it, per style, full colour and dimmed.
fn legibility(pal: &Palette, paper: &Paper) -> String {
    let dark = dark_of(pal);
    let wall = paper.rgb();
    let mut out = format!("  {:<5} {:<6}", if pal.dark { "dark" } else { "light" }, paper.name);
    for style in WidgetStyle::ALL {
        for tone in [0.0, 1.0] {
            let lk = look::look(pal, &dark, style, tone, wall, look::glass(pal, style), false);
            let bg = look::behind(&lk, wall, pal);
            let t = look::over([lk.ink.text.r, lk.ink.text.g, lk.ink.text.b], lk.ink.text.a, bg);
            out.push_str(&format!(" {}{}={:.1}", style.key(), if tone > 0.0 { "-dim" } else { "" }, look::contrast(look::lum(t), look::lum(bg))));
        }
    }
    out
}

/// `aroot --desk-render <dir>`: the widgets as PNGs at scale 2, light and dark, in full colour
/// and dimmed (an app in front), plus a sheet of other states (another time, no dates, a long
/// and a short month, the battery charging / low / full on the adapter / missing) and one at
/// scale 1; every widget style full colour and dimmed on four stand-in wallpapers (light, dark,
/// amber, white); a widget being dragged with the outline; the extra large ones; clocks elsewhere,
/// Weather and Reminders in every state; the options' window. Writes desk-render.txt (with the
/// primary text's contrast per style and wallpaper).
pub fn render_png(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let cfg = crate::config::Config::default();
    let mut report = Vec::new();
    let g = match Gfx::new() {
        Ok(g) => g,
        Err(e) => {
            let _ = std::fs::write(dir.join("desk-render.txt"), format!("Direct2D failed: {e}"));
            return;
        }
    };
    let all: Vec<Sample> = DeskKind::ALL.iter().map(|k| (*k, sample(10, 9))).collect();
    let with_batt = |b: Option<(u8, Power)>| (DeskKind::Batteries, Data { battery: b, ..sample(10, 9) });
    let on = |y: i64, m: u32, d: u32, wd: u32| (DeskKind::Month, Data { now: Now { year: y, month: m, day: d, weekday: wd, hour: 10, minute: 9 }, ..sample(10, 9) });
    let states: Vec<Sample> = vec![
        (DeskKind::Clock, sample(16, 42)),
        (DeskKind::Calendar, Data { events: Vec::new(), ..sample(10, 9) }),
        (DeskKind::Calendar, Data { events: vec![event("A very long name that does not fit the widget", "12 Dec", 0, false), event("Semester two", "Jan 2027", 20, true)], ..sample(10, 9) }),
        // August 2026 takes six weeks (Monday first), February 2027 exactly four.
        on(2026, 8, 31, 1),
        on(2027, 2, 1, 1),
        with_batt(Some((43, Power::Charging))),
        with_batt(Some((12, Power::Battery))),
        with_batt(Some((100, Power::Plugged))),
        with_batt(None),
        (DeskKind::Batteries, Data { battery: None, bt: Vec::new(), ..sample(10, 9) }),
        (DeskKind::NowPlaying, Data { media: None, ..sample(10, 9) }),
        (DeskKind::NowPlaying, Data { media: Some(MediaInfo { title: "A very long song title that does not fit".into(), artist: "An orchestra with a long name".into(), app: "Edge".into(), playing: false, art: None, ..Default::default() }), ..sample(10, 9) }),
    ];
    let row = |items: &[Sample], style: WidgetStyle, tone: f32| -> Vec<Option<Tile>> { items.iter().map(|(kind, data)| Some(Tile { kind: *kind, size: DeskSize::Small, opt: sample_opt(*kind), data: data.clone(), style, tone })).collect() };
    // Medium: Calendar (with dates, with none), Batteries (on battery, charging, none).
    let medium = |style: WidgetStyle, tone: f32| -> Vec<Option<Tile>> {
        let m = |kind, data| Some(Tile { kind, size: DeskSize::Medium, opt: sample_opt(kind), data, style, tone });
        let three = vec![event("Team review", "14 Dec", 2, false), event("Winter break begins", "21 Dec", 9, false), event("Semester two", "Jan 2027", 20, true)];
        vec![
            m(DeskKind::Calendar, Data { events: three, ..sample(10, 9) }),
            m(DeskKind::Calendar, Data { events: Vec::new(), ..sample(10, 9) }),
            m(DeskKind::Batteries, sample(10, 9)),
            m(DeskKind::Batteries, Data { battery: Some((43, Power::Charging)), ..sample(10, 9) }),
            m(DeskKind::Batteries, Data { battery: None, bt: Vec::new(), ..sample(10, 9) }),
            m(DeskKind::NowPlaying, sample(10, 9)),
            m(DeskKind::NowPlaying, Data { media: None, ..sample(10, 9) }),
            m(DeskKind::Weather, sample(10, 9)),
            m(DeskKind::Reminders, sample(10, 9)),
        ]
    };
    // Large: Calendar, Month, Batteries; then their other states (more dates than fit, a six-week
    // month with the dots, one battery alone and charging).
    let large = |style: WidgetStyle, tone: f32, states: bool| -> Vec<Option<Tile>> {
        let l = |kind, data| Some(Tile { kind, size: DeskSize::Large, opt: sample_opt(kind), data, style, tone });
        if !states {
            return [DeskKind::Calendar, DeskKind::Month, DeskKind::Batteries, DeskKind::Weather, DeskKind::Reminders].map(|k| l(k, sample(10, 9))).into();
        }
        let august = Now { year: 2026, month: 8, day: 31, weekday: 1, hour: 10, minute: 9 };
        let mut dots = many_dates();
        dots.iter_mut().for_each(|e| e.day -= 125);
        vec![
            l(DeskKind::Calendar, Data { events: many_dates(), ..sample(10, 9) }),
            l(DeskKind::Calendar, Data { events: Vec::new(), ..sample(10, 9) }),
            l(DeskKind::Month, Data { now: august, events: dots, ..sample(10, 9) }),
            l(DeskKind::Batteries, Data { battery: Some((43, Power::Charging)), bt: Vec::new(), ..sample(10, 9) }),
        ]
    };
    let mut put = |name: String, r: Result<()>| match r {
        Ok(()) => report.push(format!("wrote {name}")),
        Err(e) => report.push(format!("failed {name}: {e}")),
    };
    let mut extra = Vec::new();
    let mut contrast = vec!["primary text contrast (WCAG), full colour and dimmed:".to_string()];
    for dark in [false, true] {
        let theme = if dark { "dark" } else { "light" };
        let pal = Palette::new(dark, cfg.glass_tint, cfg.accent);
        let paper = paper_for(&pal);
        let shots: [(String, f32, f32, &[Sample]); 5] = [
            (format!("desk-{theme}"), 2.0, 0.0, &all),
            (format!("desk-{theme}-dim"), 2.0, 1.0, &all),
            (format!("desk-{theme}-fade"), 2.0, 0.5, &all),
            (format!("desk-{theme}-1x"), 1.0, 0.0, &all),
            (format!("desk-states-{theme}"), 2.0, 0.0, &states),
        ];
        for (name, s, tone, items) in shots {
            let path = dir.join(format!("{name}.png"));
            put(path.display().to_string(), sheet(&g, &pal, s, &paper, &[row(items, WidgetStyle::Default, tone)], &path));
        }
        // Every style: a row each, full colour | dimmed.
        for paper in [LIGHT, DARK, AMBER, WHITE] {
            let rows: Vec<Vec<Option<Tile>>> = WidgetStyle::ALL
                .iter()
                .map(|st| {
                    let mut r = row(&all, *st, 0.0);
                    r.push(None);
                    r.extend(row(&all, *st, 1.0));
                    r
                })
                .collect();
            let path = dir.join(format!("desk-styles-{theme}-{}.png", paper.name));
            put(path.display().to_string(), sheet(&g, &pal, 1.0, &paper, &rows, &path));
            contrast.push(legibility(&pal, &paper));
        }
        // Medium widgets: Default full colour and dimmed, Dark, Clear, Tinted.
        let rows = vec![medium(WidgetStyle::Default, 0.0), medium(WidgetStyle::Default, 1.0), medium(WidgetStyle::Dark, 0.0), medium(WidgetStyle::Clear, 0.0), medium(WidgetStyle::Tinted, 0.0)];
        let path = dir.join(format!("desk-medium-{theme}.png"));
        put(path.display().to_string(), sheet(&g, &pal, 1.5, &paper, &rows, &path));
        // Large: every style, dimmed, the other states.
        let mut rows: Vec<_> = WidgetStyle::ALL.iter().map(|st| large(*st, 0.0, false)).collect();
        rows.extend([large(WidgetStyle::Default, 1.0, false), large(WidgetStyle::Default, 0.0, true)]);
        let path = dir.join(format!("desk-large-{theme}.png"));
        put(path.display().to_string(), sheet(&g, &pal, 1.5, &paper, &rows, &path));
        // Extra large: full colour, dimmed, Clear, Tinted; more dates than fit; one heading's only.
        let xl = |kind, opt: DeskOpt, data, style, tone| vec![Some(Tile { kind, size: DeskSize::XLarge, opt, data, style, tone })];
        let pair = |style, tone| [DeskKind::Calendar, DeskKind::Month].map(|k| xl(k, DeskOpt::default(), sample(10, 9), style, tone)).concat();
        let dates = many_dates();
        let under: Vec<String> = dates.iter().enumerate().map(|(i, _)| if i % 2 == 0 { "School" } else { "Holidays" }.to_string()).collect();
        let full = Data { events: dates, under, ..sample(10, 9) };
        let one = DeskOpt { list: "Holidays".into(), ..Default::default() };
        let (st, none) = (WidgetStyle::Default, DeskOpt::default());
        let rows = vec![
            pair(st, 0.0),
            pair(st, 1.0),
            pair(WidgetStyle::Clear, 0.0),
            pair(WidgetStyle::Tinted, 0.0),
            [xl(DeskKind::Calendar, none.clone(), full.clone(), st, 0.0), xl(DeskKind::Month, one.clone(), full.clone(), st, 0.0)].concat(),
            [xl(DeskKind::Calendar, one, full, st, 0.0), xl(DeskKind::Month, none, Data { events: Vec::new(), under: Vec::new(), ..sample(10, 9) }, st, 0.0)].concat(),
        ];
        let path = dir.join(format!("desk-xlarge-{theme}.png"));
        put(path.display().to_string(), sheet(&g, &pal, 1.5, &paper, &rows, &path));
        // Clocks elsewhere; Weather and Reminders in every state and size, dimmed, Clear, Tinted.
        for kind in [DeskKind::Clock, DeskKind::Weather, DeskKind::Reminders] {
            let states = states_of(kind);
            let line = |size, style, tone| -> Vec<Option<Tile>> { states.iter().map(|(opt, data)| Some(Tile { kind, size, opt: opt.clone(), data: data.clone(), style, tone })).collect() };
            let mut rows: Vec<_> = kind.sizes().iter().map(|z| line(*z, st, 0.0)).collect();
            rows.extend([line(DeskSize::Small, st, 1.0), line(DeskSize::Small, WidgetStyle::Clear, 0.0), line(DeskSize::Small, WidgetStyle::Tinted, 0.0)]);
            let path = dir.join(format!("desk-{}-{theme}.png", kind.key()));
            put(path.display().to_string(), sheet(&g, &pal, 1.5, &paper, &rows, &path));
        }
        let path = dir.join(format!("desk-edit-{theme}.png"));
        put(path.display().to_string(), editors(&g, &pal, 1.5, &path));
        // Clear and Tinted close up, over the amber and the white wallpaper.
        for paper in [AMBER, WHITE] {
            let rows = vec![row(&all, WidgetStyle::Clear, 0.0), row(&all, WidgetStyle::Tinted, 0.0)];
            let path = dir.join(format!("desk-closeup-{theme}-{}.png", paper.name));
            put(path.display().to_string(), sheet(&g, &pal, 2.0, &paper, &rows, &path));
        }
        // Dragging: the outline over a light and a dark wallpaper, and in the Tinted style.
        for (paper, style) in [(WHITE, WidgetStyle::Default), (DARK, WidgetStyle::Default), (AMBER, WidgetStyle::Tinted)] {
            let path = dir.join(format!("desk-drag-{theme}-{}-{}.png", paper.name, style.key()));
            put(path.display().to_string(), drag_sheet(&g, &pal, 2.0, &paper, style, &path));
        }
        extra.push(settings_pane(&g, &pal, &cfg, &dir.join(format!("desk-settings-{theme}.png"))));
    }
    report.extend(extra);
    report.extend(contrast);
    let _ = std::fs::write(dir.join("desk-render.txt"), report.join("\n"));
}

/// Settings > Widgets as a PNG: the window is made (its class with the default procedure:
/// no app runs here) and painted, never shown.
fn settings_pane(g: &Gfx, pal: &Palette, cfg: &crate::config::Config, path: &std::path::Path) -> String {
    use crate::ui::settings::{Pane, Settings};
    unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let s = 2.0;
    let mon = RECT { left: 0, top: 0, right: 2560, bottom: 1600 };
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(plain),
            hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
            lpszClassName: crate::app::MAIN_CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
    match Settings::open(g, Pane::Widgets, s, pal.dark) {
        Ok(mut st) => {
            st.live.desk = Preview::sample(cfg.widget_style);
            st.refresh(g, cfg, mon, true);
            st.snapshot(g, pal, path);
            st.close();
            format!("wrote {}", path.display())
        }
        Err(e) => format!("failed {}: {e}", path.display()),
    }
}

// ---------------------------------------------------------------- real Liquid Glass (--desk-liquid)

/// A picture as premultiplied BGRA.
struct Pic {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

/// An image file scaled to cover `w` x `h` (centred crop, box filter).
fn load_cover(path: &str, w: u32, h: u32) -> Option<Pic> {
    let src = crate::ui::icons::load_image(path, 16384, 16384)?;
    let k = (src.w as f32 / w as f32).min(src.h as f32 / h as f32);
    let (ox, oy) = ((src.w as f32 - w as f32 * k) / 2.0, (src.h as f32 - h as f32 * k) / 2.0);
    let mut px = vec![0u8; (w * h * 4) as usize];
    let n = k.ceil().max(1.0) as u32;
    for y in 0..h {
        for x in 0..w {
            let (sx0, sy0) = ((ox + x as f32 * k) as u32, (oy + y as f32 * k) as u32);
            let mut acc = [0u32; 4];
            let mut c = 0;
            for dy in 0..n {
                for dx in 0..n {
                    let (sx, sy) = ((sx0 + dx).min(src.w - 1), (sy0 + dy).min(src.h - 1));
                    let i = ((sy * src.w + sx) * 4) as usize;
                    for (a, v) in acc.iter_mut().zip(&src.data[i..i + 4]) {
                        *a += *v as u32;
                    }
                    c += 1;
                }
            }
            let o = ((y * w + x) * 4) as usize;
            for k in 0..3 {
                px[o + k] = (acc[k] / c) as u8;
            }
            px[o + 3] = 255;
        }
    }
    Some(Pic { w, h, px })
}

/// A stand-in wallpaper with soft shapes (something for the rim to bend), as a picture.
fn paper_pic(g: &Gfx, p: &Paper, w: u32, h: u32, tmp: &std::path::Path) -> Option<Pic> {
    let surf = Surface::new(g, w as i32, h as i32).ok()?;
    let rt: ID2D1RenderTarget = (*surf.rt).clone();
    unsafe {
        rt.BeginDraw();
        fill_paper(&rt, p, w as i32, h as i32);
        let br = rt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, 0.0), None).ok()?;
        // Soft discs and bands in the paper's two colours, lighter and darker.
        let shapes = [(0.70, 0.30, 0.22, p.b, 0.55), (0.88, 0.70, 0.30, p.a, 0.65), (0.55, 0.85, 0.18, p.b, 0.5), (0.95, 0.10, 0.14, col(1.0, 1.0, 1.0, 1.0), 0.35)];
        for (cx, cy, r, c, a) in shapes {
            br.SetColor(&with_a(c, a));
            let e = D2D1_ELLIPSE { point: pt(cx * w as f32, cy * h as f32), radiusX: r * w as f32, radiusY: r * w as f32 };
            rt.FillEllipse(&e, &br);
        }
        br.SetColor(&col(0.0, 0.0, 0.0, 0.18));
        for k in 0..6 {
            let x = w as f32 * (0.5 + 0.08 * k as f32);
            rt.FillRectangle(&rf(x, 0.0, x + 6.0, h as f32), &br);
        }
        rt.EndDraw(None, None).ok()?;
    }
    surf.save_png(tmp).ok()?;
    load_cover(&tmp.to_string_lossy(), w, h)
}

/// The mean colour of `pic` inside `r`.
fn mean(pic: &Pic, r: RECT) -> tint::Rgb {
    let mut acc = [0f64; 3];
    let mut n = 0f64;
    for y in r.top.max(0)..r.bottom.min(pic.h as i32) {
        for x in r.left.max(0)..r.right.min(pic.w as i32) {
            let i = ((y as u32 * pic.w + x as u32) * 4) as usize;
            acc[0] += pic.px[i + 2] as f64;
            acc[1] += pic.px[i + 1] as f64;
            acc[2] += pic.px[i] as f64;
            n += 1.0;
        }
    }
    let n = n.max(1.0) * 255.0;
    [(acc[0] / n) as f32, (acc[1] / n) as f32, (acc[2] / n) as f32]
}

fn bitmap(rt: &ID2D1RenderTarget, w: u32, h: u32, px: Vec<u8>) -> Option<ID2D1Bitmap> {
    crate::ui::icons::to_bitmap(rt, &crate::ui::icons::Pixels { w, h, data: px, bbox: (0, 0, w, h), full: false })
}

/// One widget's chrome (shadow, contour, rim) and content over its live glass, as `Desk::draw`.
#[allow(clippy::too_many_arguments)]
unsafe fn live_tile(g: &Gfx, rt: &ID2D1RenderTarget, fonts: &Fonts, pal: &Palette, dark: &Palette, s: f32, t: &Tile, wall: tint::Rgb, body: D2D_RECT_F, drag: bool) {
    let glass = look::glass(pal, t.style);
    let lk = look::look(pal, dark, t.style, t.tone, wall, glass, drag);
    let gp = if glass.dark && !pal.dark { dark } else { pal };
    let (kind, tint) = if glass.clear { (Glass::Clear, gp.glass) } else { (Glass::Regular, gp.menu_glass) };
    // The face is the live glass behind: only the invisible clickable fill here, as live, and
    // the plate under the rim (`Desk::draw`).
    let under = pal.opaque.is_none();
    if under {
        draw::plate(g, rt, &lk, s, body);
    }
    draw_glass_as(kind, g, rt, body, RADIUS * s, s, gp, with_a(tint, 2.0 / 255.0), true);
    if glass.clear {
        crate::ui::gfx::clear_rim(g, rt, body, RADIUS * s, s, gp);
    }
    if !under {
        draw::plate(g, rt, &lk, s, body);
    }
    draw::widget(g, rt, fonts, pal, s, t.kind, t.size, &t.opt, &t.data, None, &lk, body);
}

/// One sheet over `bg`: a row of small widgets, one of medium and one of large ones, from the
/// top right like macOS, through the real shader; `drag` = the
/// Batteries widget held over the Calendar, see-through.
#[allow(clippy::too_many_arguments)]
fn liquid_sheet(g: &Gfx, pal: &Palette, s: f32, bg: &Pic, style: WidgetStyle, tone: f32, drag: bool, path: &std::path::Path) -> Result<()> {
    let (sz, gap) = unit(s);
    let pad = (40.0 * s) as i32;
    let (w, h) = (bg.w as i32, bg.h as i32);
    let fonts = Fonts::new(g, s)?;
    let dark = dark_of(pal);
    let mk = |kind, size| Tile { kind, size, opt: sample_opt(kind), data: sample(10, 9), style, tone };
    let mut tiles: Vec<(Tile, RECT)> = Vec::new();
    let small = [DeskKind::Batteries, DeskKind::Month, DeskKind::Calendar, DeskKind::Clock, DeskKind::NowPlaying];
    for (c, k) in small.iter().enumerate() {
        let x = w - pad - sz - c as i32 * (sz + gap);
        tiles.push((mk(*k, DeskSize::Small), RECT { left: x, top: pad, right: x + sz, bottom: pad + sz }));
    }
    let medium = [DeskKind::Batteries, DeskKind::Calendar, DeskKind::NowPlaying].map(|k| (k, DeskSize::Medium, 1));
    let large = [DeskKind::Batteries, DeskKind::Month, DeskKind::Calendar].map(|k| (k, DeskSize::Large, 2));
    for (c, (k, size, row)) in medium.into_iter().enumerate().chain(large.into_iter().enumerate()) {
        let wd = width(s, 2);
        let (x, y) = (w - pad - wd - c as i32 * (wd + gap), pad + row * (sz + gap));
        tiles.push((mk(k, size), RECT { left: x, top: y, right: x + wd, bottom: y + extent(s, size.span()).1 }));
    }
    let held = drag.then(|| {
        let home = tiles[2].1;
        let (dx, dy) = ((0.42 * sz as f32) as i32, (0.30 * sz as f32) as i32);
        (mk(DeskKind::Batteries, DeskSize::Small), RECT { left: home.left + dx, top: home.top + dy, right: home.right + dx, bottom: home.bottom + dy })
    });
    // The held one left the top-right cell: the outline marks it.
    let slot = drag.then(|| tiles.remove(0).1);
    let still = |t: &Tile, r: RECT, opacity: f32| {
        let gl = look::glass(pal, t.style);
        crate::ui::liquid::StillGlass { rect: (r.left, r.top, r.right - r.left, r.bottom - r.top), radius: RADIUS * s, look: gl.look(), dark: gl.dark, opacity, scale: s }
    };
    let glasses: Vec<_> = tiles.iter().map(|(t, r)| still(t, *r, 1.0)).collect();
    let base = crate::ui::liquid::render_still(&bg.px, bg.w, bg.h, &glasses, false)?;
    // Other widgets are kept out of the capture: the held one bends the wallpaper only.
    let lifted = match &held {
        Some((t, r)) => Some(crate::ui::liquid::render_still(&bg.px, bg.w, bg.h, &[still(t, *r, DRAG_OPACITY)], true)?),
        None => None,
    };
    let surf = Surface::new(g, w, h)?;
    let rt: ID2D1RenderTarget = (*surf.rt).clone();
    unsafe {
        rt.BeginDraw();
        let full = rf(0.0, 0.0, w as f32, h as f32);
        if let Some(b) = bitmap(&rt, bg.w, bg.h, base) {
            rt.DrawBitmap(&b, Some(&full), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
        }
        for (t, r) in &tiles {
            let body = rf(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32);
            live_tile(g, &rt, &fonts, pal, &dark, s, t, mean(bg, *r), body, false);
        }
        if let (Some((t, r)), Some(px), Some(home)) = (&held, lifted, slot) {
            draw_outline(g, &rt, rf(home.left as f32, home.top as f32, home.right as f32, home.bottom as f32), s);
            if let Some(b) = bitmap(&rt, bg.w, bg.h, px) {
                rt.DrawBitmap(&b, Some(&full), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
            }
            let body = rf(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32);
            live_tile(g, &rt, &fonts, pal, &dark, s, t, mean(bg, *r), body, true);
        }
        rt.EndDraw(None, None)?;
    }
    surf.save_png(path)
}

/// `aroot --desk-liquid <dir> [image...]`: the widgets through the real Liquid Glass shader
/// (`liquid::render_still`, no capture, no window) over a light and a dark stand-in wallpaper
/// and each image given (default: a Windows wallpaper photo), scale 2: every style in full
/// colour, dimmed, and a widget being dragged. Writes desk-liquid.txt.
pub fn render_liquid(dir: &std::path::Path, images: &[String]) {
    let _ = std::fs::create_dir_all(dir);
    crate::ui::backdrop::pretend_face(true);
    let cfg = crate::config::Config::default();
    let mut report = Vec::new();
    let Ok(g) = Gfx::new() else { return };
    let (w, h) = (2300u32, 1570u32);
    let mut bgs: Vec<(String, Pic)> = Vec::new();
    for p in [LIGHT, DARK] {
        if let Some(pic) = paper_pic(&g, &p, w, h, &dir.join(format!("desk-liquid-bg-{}.png", p.name))) {
            bgs.push((p.name.to_string(), pic));
        }
    }
    let photos: Vec<String> = if images.is_empty() {
        ["C:\\Windows\\Web\\Wallpaper\\ThemeA\\img20.jpg", "C:\\Windows\\Web\\Wallpaper\\Windows\\img0.jpg"].iter().filter(|p| std::path::Path::new(p).exists()).take(1).map(|p| p.to_string()).collect()
    } else {
        images.to_vec()
    };
    for (k, p) in photos.iter().enumerate() {
        match load_cover(p, w, h) {
            Some(pic) => bgs.push((format!("photo{k}"), pic)),
            None => report.push(format!("cannot load {p}")),
        }
    }
    for dark in [false, true] {
        let theme = if dark { "dark" } else { "light" };
        let pal = Palette::new(dark, cfg.glass_tint, cfg.accent);
        for (name, bg) in &bgs {
            let mut shots: Vec<(String, WidgetStyle, f32, bool)> = WidgetStyle::ALL.iter().map(|st| (st.key().to_string(), *st, 0.0, false)).collect();
            shots.push(("dimmed".into(), WidgetStyle::Default, 1.0, false));
            shots.push(("drag".into(), WidgetStyle::Default, 0.0, true));
            for (what, style, tone, drag) in shots {
                let path = dir.join(format!("desk-liquid-{theme}-{name}-{what}.png"));
                match liquid_sheet(&g, &pal, 2.0, bg, style, tone, drag, &path) {
                    Ok(()) => report.push(format!("wrote {}", path.display())),
                    Err(e) => report.push(format!("failed {}: {e}", path.display())),
                }
            }
        }
    }
    let _ = std::fs::write(dir.join("desk-liquid.txt"), report.join("\n"));
}
