//! Off-screen renders of the dialogs (`--dialog-render`): no window is shown.

use super::*;
use crate::system::update::{Outcome, Version, Why};

/// `aroot --dialog-render <dir>`: every dialog as PNGs at scale 1.5, light and dark, without
/// any window: the alert at 60 s and 12 s (and with the keyboard focus ring), About This PC with
/// this PC's data, About Aroot in each state of the update check, Force Quit with sample rows
/// (one not responding) and its confirmation sheet.
/// Writes dialog-render.txt (the About data, the serial number left out).
pub fn render_png(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let cfg = crate::config::Config::default();
    let s = 1.5;
    let mut report = Vec::new();
    let t = Instant::now();
    let info = crate::system::about::read();
    report.push(format!("about read in {:.0} ms", t.elapsed().as_secs_f32() * 1000.0));
    report.push(format!("model: {} | {} | laptop={}", info.model, info.subtitle, info.laptop));
    for (l, v) in &info.rows {
        if l == "Serial number" {
            report.push(format!("{l}: ({} characters, not shown)", v.chars().count()));
        } else {
            report.push(format!("{l}: {}", v.replace('\n', " / ")));
        }
    }
    let wall = shell::wallpaper_path().and_then(|p| icons::load_image(&p, 640, 400));
    report.push(format!("wallpaper: {}", if wall.is_some() { "loaded" } else { "none" }));
    // Sample Force Quit rows (real icons where the app exists on this PC).
    let samples: [(&str, &str, bool); 7] = [
        ("Microsoft Edge", "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe", false),
        ("Notepad", "C:\\Windows\\System32\\notepad.exe", false),
        ("Settings", "shell:AppsFolder\\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel", true),
        ("Terminal", "shell:AppsFolder\\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App", false),
        ("Calculator", "shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App", false),
        ("Registry Editor", "C:\\Windows\\regedit.exe", false),
        ("A Very Long Application Name That Does Not Fit In The Row At All", "", true),
    ];
    let fq_rows = || -> Vec<FqRow> {
        samples.iter().map(|(n, i, hung)| FqRow { name: n.to_string(), icon: i.to_string(), windows: Vec::new(), pids: Vec::new(), hung: *hung }).collect()
    };
    for dark in [false, true] {
        let theme = if dark { "dark" } else { "light" };
        let pal = Palette::new(dark, cfg.glass_tint, cfg.accent);
        let mut shots: Vec<(String, Dlg)> = Vec::new();
        let alert = |e: Exit, secs: u64| Body::Alert { exit: e, deadline: Instant::now(), frozen: Some(secs) };
        let mk = |b: Body| Dlg::new(pal, text_zoomed(s, &RECT { left: 0, top: 0, right: 3840, bottom: 2400 }), b);
        let force = |sel: Option<usize>, confirm: bool| Body::Force { rows: fq_rows(), sel, scroll: 0, confirm, guard: Guard::default(), procs: ProcCache::default(), loader: None, pending: Vec::new() };
        let aroot = |upd: Upd| Body::Aroot { upd };
        let newer = Version::parse("99.0.0").map_or(Outcome::UpToDate, Outcome::Available);
        for (name, body, kbd) in [
            ("alert-shutdown-60", alert(Exit::ShutDown, 60), false),
            ("alert-shutdown-12", alert(Exit::ShutDown, 12), false),
            ("alert-restart-1-focus", alert(Exit::Restart, 1), true),
            ("alert-logout-60", alert(Exit::LogOut, 60), false),
            ("alert-takeover-sign-out", alert(Exit::TakeoverSignOut, 0), false),
            ("about", Body::About { info: Some(info.clone()), wall: wall.clone() }, false),
            ("aroot", aroot(Upd::Idle), false),
            ("aroot-checking", aroot(Upd::Checking(Instant::now())), false),
            ("aroot-current", aroot(Upd::Done(Outcome::UpToDate)), true),
            ("aroot-available", aroot(Upd::Done(newer)), false),
            ("aroot-failed", aroot(Upd::Done(Outcome::Failed(Why::Network))), false),
            ("forcequit", force(Some(2), false), false),
            ("forcequit-confirm", force(Some(2), true), false),
        ] {
            match mk(body) {
                Ok(mut d) => {
                    d.kbd = kbd;
                    shots.push((name.to_string(), d));
                }
                Err(e) => report.push(format!("{name}: {e}")),
            }
        }
        // An inactive About window (gray traffic lights) and an inactive Force Quit.
        if let Ok(mut d) = mk(force(Some(0), false)) {
            d.active = false;
            shots.push(("forcequit-inactive".into(), d));
        }
        for (name, d) in shots.iter_mut() {
            let rt: ID2D1RenderTarget = (*d.surf.rt).clone();
            if let Body::About { wall: Some(p), .. } = &d.body {
                d.wall_bmp = icons::to_bitmap(&rt, p);
            }
            if let Body::Force { rows, .. } = &d.body {
                let srcs: Vec<String> = rows.iter().map(|r| r.icon.clone()).filter(|i| !i.is_empty()).collect();
                for src in srcs {
                    for dip in [20.0, 64.0] {
                        let px = d.icon_px(dip);
                        let b = icons::load(&src, px).and_then(|p| icons::to_bitmap(&rt, &p));
                        d.bitmaps.insert((src.clone(), px), b);
                    }
                }
            }
            d.paint(true);
            let path = dir.join(format!("dialog-{name}-{theme}.png"));
            match d.surf.save_png(&path) {
                Ok(()) => report.push(format!("wrote {} ({}x{} body)", path.display(), d.w, d.h)),
                Err(e) => report.push(format!("failed {}: {e}", path.display())),
            }
        }
    }
    let _ = std::fs::write(dir.join("dialog-render.txt"), report.join("\n"));
}
