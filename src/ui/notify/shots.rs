//! Off-screen renders of the banners and the Notification Center (`--notify-render <dir>`):
//! no window is shown, no running instance is touched.

use super::banner::{self, Fonts};
use super::*;
use windows::core::Result;

/// A stand-in wallpaper: a diagonal gradient (light and dark).
fn paper(dark: bool) -> (D2D1_COLOR_F, D2D1_COLOR_F) {
    if dark {
        (col(0.10, 0.16, 0.30, 1.0), col(0.30, 0.12, 0.26, 1.0))
    } else {
        (col(0.62, 0.78, 0.95, 1.0), col(0.96, 0.80, 0.70, 1.0))
    }
}

fn mid(p: (D2D1_COLOR_F, D2D1_COLOR_F)) -> D2D1_COLOR_F {
    col((p.0.r + p.1.r) / 2.0, (p.0.g + p.1.g) / 2.0, (p.0.b + p.1.b) / 2.0, 1.0)
}

fn note(id: u64, app: &str, title: &str, body: &str, icon: Icon, age_s: u64) -> Note {
    let at = Instant::now().checked_sub(std::time::Duration::from_secs(age_s)).unwrap_or_else(Instant::now);
    Note { id, group: app.to_lowercase(), app: app.into(), title: title.into(), body: body.into(), icon, origin: Origin::Aroot(Act::None), at, clock: (9, 41), day: 0 }
}

/// A real app icon for the samples (Notepad's), else a glyph tile.
fn app_icon() -> Icon {
    crate::ui::icons::load("C:\\Windows\\System32\\notepad.exe", 64).map(|p| Icon::Image(Arc::new(p))).unwrap_or(Icon::Glyph(G_BELL, (0.35, 0.35, 0.40)))
}

/// Banners stacked as on screen (newest first), the hovered ones with their close button.
fn sheet(g: &Gfx, pal: &Palette, s: f32, notes: &[(Note, bool)], path: &std::path::Path) -> Result<()> {
    let fonts = Fonts::new(g, s)?;
    let pad = (48.0 * s) as i32;
    let gap = (8.0 * s) as i32;
    let w = (banner::WIDTH * s).round() as i32;
    let hs: Vec<i32> = notes.iter().map(|(n, _)| banner::body_height(g, &fonts, n, s) as i32).collect();
    let total = hs.iter().sum::<i32>() + gap * (hs.len() as i32 - 1).max(0);
    let (sw, sh) = (w + 2 * pad, total + 2 * pad);
    let surf = Surface::new(g, sw, sh)?;
    let rt: ID2D1RenderTarget = (*surf.rt).clone();
    let p = paper(pal.dark);
    unsafe {
        rt.BeginDraw();
        rt.Clear(Some(&p.0));
        if let Some(br) = linear(&rt, pt(0.0, 0.0), pt(sw as f32, sh as f32), &[(0.0, p.0), (1.0, p.1)]) {
            rt.FillRectangle(&rf(0.0, 0.0, sw as f32, sh as f32), &br);
        }
        // The DWM face is simulated over the paper's middle colour.
        set_sim_backdrop(Some(mid(p)));
        let mut y = pad;
        for ((n, hover), h) in notes.iter().zip(&hs) {
            let body = rf(pad as f32, y as f32, (pad + w) as f32, (y + h) as f32);
            banner::draw(g, &rt, &fonts, pal, n, body, s, *hover, false);
            y += h + gap;
        }
        set_sim_backdrop(None);
        rt.EndDraw(None, None)?;
    }
    surf.save_png(path)
}

/// `aroot --notify-render <dir>`: banners (one, three stacked, long text, hovered; light and
/// dark, 1x and 2x) and the Notification Center (sample groups, empty) as PNGs.
pub fn render_png(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let cfg = crate::config::Config::default();
    let mut report = Vec::new();
    let g = match Gfx::new() {
        Ok(g) => g,
        Err(e) => {
            let _ = std::fs::write(dir.join("notify-render.txt"), format!("Direct2D failed: {e}"));
            return;
        }
    };
    let cal = Icon::Glyph(G_CALENDAR, RED);
    let bell = Icon::Glyph(G_BELL, BLUE);
    let app = app_icon();
    let one = vec![(note(1, "Notepad", "Document saved", "Notes.txt was saved to Documents.", app.clone(), 0), false)];
    let stack = vec![
        (note(3, "Calendar", "Today", "Team review at 14:00", cal.clone(), 0), false),
        (note(2, "Backup", "Backup finished", "1,284 files copied to the external drive in 3 minutes.", bell.clone(), 120), false),
        (note(1, "Notepad", "Document saved", "Notes.txt was saved to Documents.", app.clone(), 600), false),
    ];
    let long = vec![
        (
            note(
                4,
                "Notepad",
                "A very long notification title that cannot fit on one line of the banner",
                "And a body that goes on and on, much longer than the two lines a banner shows, so it has to end with an ellipsis somewhere in the second line of text.",
                app.clone(),
                0,
            ),
            false,
        ),
        (note(5, "Build", "Build succeeded", "", bell.clone(), 30), true),
        (note(6, "Downloads", "", "Only a body, no title: the app's name stands in for it.", bell.clone(), 4000), false),
    ];
    for dark in [false, true] {
        let theme = if dark { "dark" } else { "light" };
        let pal = Palette::new(dark, cfg.glass_tint, cfg.accent);
        for (name, notes) in [("one", &one), ("stack", &stack), ("long", &long)] {
            for s in [1.0f32, 2.0] {
                let path = dir.join(format!("banner-{name}-{theme}{}.png", if s == 1.0 { "-1x" } else { "" }));
                let z = text_zoom(s, &RECT { left: 0, top: 0, right: 3840, bottom: 2400 });
                match sheet(&g, &pal, s * z, notes, &path) {
                    Ok(()) => report.push(format!("wrote {}", path.display())),
                    Err(e) => report.push(format!("failed {}: {e}", path.display())),
                }
            }
        }
        // The Notification Center: dates, three apps, a group with more than three; empty.
        let all: Vec<Note> = vec![
            note(1, "Notepad", "Document saved", "Notes.txt was saved to Documents.", app.clone(), 3000),
            note(2, "Backup", "Backup started", "", bell.clone(), 2500),
            note(3, "Backup", "Backup finished", "1,284 files copied to the external drive in 3 minutes.", bell.clone(), 900),
            note(4, "Calendar", "Today", "Team review at 14:00", cal.clone(), 600),
            note(5, "Backup", "Drive almost full", "Less than 10 GB left on the external drive.", bell.clone(), 300),
            note(6, "Backup", "Backup verified", "", bell.clone(), 60),
        ];
        let groups = build_groups(&all, Instant::now());
        let events = vec![
            crate::features::CalEvent { day: 0, label: "13 Dec".into(), what: "Team review".into(), days: 0, approx: false },
            crate::features::CalEvent { day: 0, label: "21 Dec".into(), what: "Winter break begins".into(), days: 8, approx: false },
        ];
        let runs = [("nc", groups.clone(), events.clone(), false, false), ("nc-hover", groups.clone(), Vec::new(), false, true), ("nc-companion", groups, Vec::new(), true, false), ("nc-empty", Vec::new(), Vec::new(), false, false)];
        for (name, groups, events, link, hover) in runs {
            let path = dir.join(format!("{name}-{theme}.png"));
            report.push(crate::ui::panel::render_nc_shot(&g, &pal, groups, events, link, hover, 2.0, &path));
        }
    }
    let _ = std::fs::write(dir.join("notify-render.txt"), report.join("\n"));
}
