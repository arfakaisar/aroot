//! Off-screen renders of the widgets (`--desk-render`): no window is shown.

use super::*;

fn event(what: &str, label: &str, days: i64, approx: bool) -> CalEvent {
    CalEvent { day: 0, label: label.into(), what: what.into(), days, approx }
}

fn sample(hour: u32, minute: u32) -> Data {
    Data {
        // Saturday, 12 December 2026.
        now: Now { year: 2026, month: 12, day: 12, weekday: 6, hour, minute },
        events: vec![event("Team review", "14 Dec", 2, false), event("Winter break begins", "21 Dec", 9, false)],
        battery: Some((78, Power::Battery)),
    }
}

/// A widget and what it shows.
type Sample = (DeskKind, Data);

/// One widget on a sheet: what it shows and how it looks.
#[derive(Clone)]
struct Tile {
    kind: DeskKind,
    size: DeskSize,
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
    let glass = look::glass(pal, t.style, t.tone >= 1.0);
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
    rt.PopLayer();
    draw::widget(g, rt, fonts, pal, s, t.kind, t.size, &t.data, &lk, body);
}

/// Cells a row of tiles takes (a medium one takes two).
fn cells(row: &[Option<Tile>]) -> i32 {
    row.iter().map(|t| t.as_ref().map(|t| t.size.span()).unwrap_or(1)).sum()
}

/// One sheet: rows of widgets (None = an empty cell) over a stand-in wallpaper, as PNG.
fn sheet(g: &Gfx, pal: &Palette, s: f32, paper: &Paper, rows: &[Vec<Option<Tile>>], path: &std::path::Path) -> Result<()> {
    let (sz, gap) = unit(s);
    let pad = (40.0 * s) as i32;
    let n = rows.iter().map(|r| cells(r)).max().unwrap_or(1).max(1);
    let m = rows.len().max(1) as i32;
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
        for (j, row) in rows.iter().enumerate() {
            let mut i = 0;
            for t in row {
                let span = t.as_ref().map(|t| t.size.span()).unwrap_or(1);
                if let Some(t) = t {
                    let (x, y) = ((pad + i * (sz + gap)) as f32, (pad + j as i32 * (sz + gap)) as f32);
                    tile(g, &rt, &fonts, pal, &dark, s, t, paper.rgb(), rf(x, y, x + width(s, span) as f32, y + sz as f32), false);
                }
                i += span;
            }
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
    let t = |kind| Tile { kind, size: DeskSize::Small, data: sample(10, 9), style, tone: 0.0 };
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
            let lk = look::look(pal, &dark, style, tone, wall, look::glass(pal, style, tone >= 1.0), false);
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
/// amber, white); a widget being dragged with the outline. Writes desk-render.txt (with the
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
    ];
    let row = |items: &[Sample], style: WidgetStyle, tone: f32| -> Vec<Option<Tile>> { items.iter().map(|(kind, data)| Some(Tile { kind: *kind, size: DeskSize::Small, data: data.clone(), style, tone })).collect() };
    // Medium: Calendar (with dates, with none), Batteries (on battery, charging, none).
    let medium = |style: WidgetStyle, tone: f32| -> Vec<Option<Tile>> {
        let m = |kind, data| Some(Tile { kind, size: DeskSize::Medium, data, style, tone });
        let three = vec![event("Team review", "14 Dec", 2, false), event("Winter break begins", "21 Dec", 9, false), event("Semester two", "Jan 2027", 20, true)];
        vec![
            m(DeskKind::Calendar, Data { events: three, ..sample(10, 9) }),
            m(DeskKind::Calendar, Data { events: Vec::new(), ..sample(10, 9) }),
            m(DeskKind::Batteries, sample(10, 9)),
            m(DeskKind::Batteries, Data { battery: Some((43, Power::Charging)), ..sample(10, 9) }),
            m(DeskKind::Batteries, Data { battery: None, ..sample(10, 9) }),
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
            st.refresh(g, cfg, mon, true);
            st.snapshot(g, pal, path);
            st.close();
            format!("wrote {}", path.display())
        }
        Err(e) => format!("failed {}: {e}", path.display()),
    }
}
