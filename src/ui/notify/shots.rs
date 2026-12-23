//! Off-screen renders of the banners and the Notification Center (`--notify-render <dir>`):
//! no window is shown, no running instance is touched.

use super::banner::{self, Fonts};
use super::*;
use crate::ui::panel::NcShot;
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

/// Banners stacked as on screen (newest first), the hovered ones with their close button and
/// their actions as far open as `open` says.
fn sheet(g: &Gfx, pal: &Palette, s: f32, notes: &[(Note, bool)], open: f32, path: &std::path::Path) -> Result<()> {
    let fonts = Fonts::new(g, s)?;
    let pad = (48.0 * s) as i32;
    let gap = (8.0 * s) as i32;
    let w = (banner::WIDTH * s).round() as i32;
    let hs: Vec<i32> = notes.iter().map(|(n, _)| banner::body_height(g, &fonts, n, s) as i32).collect();
    let row = |hover: bool| if hover { (banner::ACTS_H * s * open).round() as i32 } else { 0 };
    let total = hs.iter().sum::<i32>() + notes.iter().map(|n| row(n.1)).sum::<i32>() + gap * (hs.len() as i32 - 1).max(0);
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
            let t = banner::Touch { hover: *hover, open: if *hover { open } else { 0.0 }, act: hover.then_some(0), ..Default::default() };
            banner::draw(g, &rt, &fonts, pal, n, body, s, t);
            y += h + row(*hover) + gap;
        }
        set_sim_backdrop(None);
        rt.EndDraw(None, None)?;
    }
    surf.save_png(path)
}

/// `aroot --notify-render <dir>`: banners (one, three stacked, long text, their actions opening;
/// light and dark, 1x and 2x) and the Notification Center (stacks closed, fanning out and open,
/// scrolled, a card's actions, muted apps, companion mode, empty) as PNGs. Light, dark, without
/// transparency and in a contrast theme's colours.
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
        (note(5, "Build", "Build succeeded", "", bell.clone(), 30), false),
        (note(6, "Downloads", "", "Only a body, no title: the app's name stands in for it.", bell.clone(), 4000), false),
    ];
    // The pointer on the first: a note with something to open has three actions.
    let mut opens = note(7, "Notepad", "Document saved", "Notes.txt was saved to Documents.", app.clone(), 0);
    opens.origin = Origin::Toast(1);
    let hover = vec![(opens, true), (note(5, "Build", "Build succeeded", "", bell.clone(), 30), false)];
    let hover2 = vec![(note(5, "Build", "Build succeeded", "", bell.clone(), 30), true)];
    let look = |dark: bool, kind: usize| {
        let mut pal = Palette::new(dark, cfg.glass_tint, cfg.accent);
        if kind > 0 {
            pal.opaque = Some(if dark { col(0.15, 0.15, 0.16, 1.0) } else { col(0.93, 0.93, 0.95, 1.0) });
        }
        if kind > 1 {
            // A dark contrast theme (Night sky's colours, near enough).
            let (bg, fg) = (col(0.0, 0.0, 0.0, 1.0), col(1.0, 1.0, 1.0, 1.0));
            let hi = col(0.84, 0.71, 0.99, 1.0);
            pal.hc = true;
            pal.opaque = Some(bg);
            (pal.text, pal.text2, pal.separator, pal.hairline) = (fg, fg, fg, fg);
            (pal.accent, pal.on_accent, pal.hover) = (hi, bg, hi);
            (pal.card, pal.control, pal.menu_glass) = (bg, bg, bg);
        }
        pal
    };
    for (theme, dark, kind) in [("light", false, 0), ("dark", true, 0), ("light-opaque", false, 1), ("contrast", true, 2)] {
        let pal = look(dark, kind);
        for (name, notes, open) in [("one", &one, 0.0), ("stack", &stack, 0.0), ("long", &long, 0.0), ("hover", &hover, 1.0), ("hover-opening", &hover, 0.6), ("hover-text", &hover2, 1.0)] {
            for s in [1.0f32, 2.0] {
                let path = dir.join(format!("banner-{name}-{theme}{}.png", if s == 1.0 { "-1x" } else { "" }));
                let z = text_zoom(s, &RECT { left: 0, top: 0, right: 3840, bottom: 2400 });
                match sheet(&g, &pal, s * z, notes, open, &path) {
                    Ok(()) => report.push(format!("wrote {}", path.display())),
                    Err(e) => report.push(format!("failed {}: {e}", path.display())),
                }
            }
        }
        // The Notification Center: dates, a muted app, three apps, one of them with six.
        let all: Vec<Note> = vec![
            note(1, "Notepad", "Document saved", "Notes.txt was saved to Documents.", app.clone(), 50_000),
            note(2, "Backup", "Backup started", "", bell.clone(), 8000),
            note(7, "Backup", "Drive connected", "The external drive is ready.", bell.clone(), 7900),
            note(3, "Backup", "Backup finished", "1,284 files copied to the external drive in 3 minutes.", bell.clone(), 900),
            note(4, "Calendar", "Today", "Team review at 14:00", cal.clone(), 600),
            note(5, "Backup", "Drive almost full", "Less than 10 GB left on the external drive. Old backups are deleted from tomorrow on unless you make room.", bell.clone(), 300),
            note(6, "Backup", "Backup verified", "", bell.clone(), 60),
        ];
        let groups = build_groups(&all, Instant::now(), |_| false);
        let many: Vec<Note> = (0..40).map(|i| note(100 + i, ["Notepad", "Backup", "Calendar", "Build", "Mail"][i as usize % 5], &format!("Notification {}", i + 1), "What happened, in a line or two that says a little more about it.", if i % 5 == 0 { app.clone() } else { bell.clone() }, 4000 - 90 * i)).collect();
        let long = build_groups(&many, Instant::now(), |_| false);
        let event = |label: &str, what: &str, days: i64| crate::features::CalEvent { day: 0, label: label.into(), what: what.into(), days, approx: false };
        let events = vec![event("13 Dec", "Team review", 0), event("21 Dec", "Winter break begins", 8)];
        let mutes = vec![MuteView { key: "build".into(), app: "Build".into(), until: "15:04".into() }];
        let base = NcShot { groups, ..Default::default() };
        let open = vec!["backup".to_string()];
        let runs = [
            ("nc", NcShot { events, mutes: mutes.clone(), ..base.clone() }),
            ("nc-hover", NcShot { hover: Some(0), ..base.clone() }),
            ("nc-fan-1", NcShot { open: open.clone(), after_ms: Some(40), ..base.clone() }),
            ("nc-fan-2", NcShot { open: open.clone(), after_ms: Some(110), ..base.clone() }),
            ("nc-fan-3", NcShot { open: open.clone(), after_ms: Some(200), ..base.clone() }),
            ("nc-open", NcShot { open: open.clone(), hover: Some(1), ..base.clone() }),
            ("nc-focus", NcShot { focus: Some(0), ..base.clone() }),
            ("nc-actions", NcShot { acts: Some(4), ..base.clone() }),
            ("nc-actions-stack", NcShot { acts: Some(6), ..base.clone() }),
            ("nc-scrolled", NcShot { groups: long.clone(), open: vec!["mail".into(), "build".into()], height: 640, scroll: 0.7, ..Default::default() }),
            ("nc-long", NcShot { groups: long, open: vec!["mail".into()], height: 640, windows_link: true, ..Default::default() }),
            ("nc-companion", NcShot { windows_link: true, ..base }),
            ("nc-muted", NcShot { mutes, ..Default::default() }),
            ("nc-empty", NcShot::default()),
        ];
        for (name, shot) in runs {
            report.push(crate::ui::panel::render_nc_shot(&g, &pal, &shot, 2.0, &dir.join(format!("{name}-{theme}.png"))));
        }
    }
    let _ = std::fs::write(dir.join("notify-render.txt"), report.join("\n"));
}
