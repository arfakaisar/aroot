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

/// One sheet: the widgets in a row over a stand-in wallpaper, as PNG.
fn sheet(g: &Gfx, pal: &Palette, s: f32, tone: f32, items: &[Sample], path: &std::path::Path) -> Result<()> {
    let (sz, gap) = unit(s);
    let pad = (40.0 * s) as i32;
    let n = items.len() as i32;
    let (w, h) = (2 * pad + n * sz + (n - 1) * gap, 2 * pad + sz);
    let surf = Surface::new(g, w, h)?;
    let fonts = Fonts::new(g, s)?;
    let rt: ID2D1RenderTarget = (*surf.rt).clone();
    unsafe {
        rt.BeginDraw();
        let (a, b) = if pal.dark { (col(0.10, 0.16, 0.30, 1.0), col(0.30, 0.12, 0.26, 1.0)) } else { (col(0.62, 0.78, 0.95, 1.0), col(0.96, 0.80, 0.70, 1.0)) };
        if let Some(br) = linear(&rt, pt(0.0, 0.0), pt(w as f32, h as f32), &[(0.0, a), (1.0, b)]) {
            rt.FillRectangle(&rf(0.0, 0.0, w as f32, h as f32), &br);
        }
        // The DWM face is simulated over the backdrop's middle colour.
        set_sim_backdrop(Some(col((a.r + b.r) / 2.0, (a.g + b.g) / 2.0, (a.b + b.b) / 2.0, 1.0)));
        for (i, (kind, data)) in items.iter().enumerate() {
            let x = (pad + i as i32 * (sz + gap)) as f32;
            let body = rf(x, pad as f32, x + sz as f32, (pad + sz) as f32);
            draw_glass_as(Glass::Regular, g, &rt, body, RADIUS * s, s, pal, pal.menu_glass, true);
            draw::widget(g, &rt, &fonts, pal, s, *kind, data, tone, body);
        }
        set_sim_backdrop(None);
        rt.EndDraw(None, None)?;
    }
    surf.save_png(path)
}

/// `aroot --desk-render <dir>`: the widgets as PNGs at scale 2, light and dark, in full colour
/// and dimmed (an app in front), plus a sheet of other states (another time, no dates, a long
/// and a short month, the battery charging / low / full on the adapter / missing) and one at
/// scale 1. Writes desk-render.txt.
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
    for dark in [false, true] {
        let theme = if dark { "dark" } else { "light" };
        let pal = Palette::new(dark, cfg.glass_tint, cfg.accent);
        let shots: [(String, f32, f32, &[Sample]); 5] = [
            (format!("desk-{theme}"), 2.0, 0.0, &all),
            (format!("desk-{theme}-dim"), 2.0, 1.0, &all),
            (format!("desk-{theme}-fade"), 2.0, 0.5, &all),
            (format!("desk-{theme}-1x"), 1.0, 0.0, &all),
            (format!("desk-states-{theme}"), 2.0, 0.0, &states),
        ];
        for (name, s, tone, items) in shots {
            let path = dir.join(format!("{name}.png"));
            match sheet(&g, &pal, s, tone, items, &path) {
                Ok(()) => report.push(format!("wrote {}", path.display())),
                Err(e) => report.push(format!("failed {}: {e}", path.display())),
            }
        }
        report.push(settings_pane(&g, &pal, &cfg, &dir.join(format!("desk-settings-{theme}.png"))));
    }
    let _ = std::fs::write(dir.join("desk-render.txt"), report.join("\n"));
}

/// Settings > Widgets as a PNG: the window is made (its class with the default procedure:
/// no app runs here) and painted, never shown.
fn settings_pane(g: &Gfx, pal: &Palette, cfg: &crate::config::Config, path: &std::path::Path) -> String {
    use crate::ui::settings::{Extra, Pane, Settings};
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
    match Settings::open(g, Pane::Widgets, mon, s, pal.dark) {
        Ok(mut st) => {
            st.refresh(g, cfg, &Extra { autostart: false }, mon, true);
            st.snapshot(g, pal, path);
            st.close();
            format!("wrote {}", path.display())
        }
        Err(e) => format!("failed {}: {e}", path.display()),
    }
}
