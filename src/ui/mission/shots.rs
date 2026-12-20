//! Off-screen renders of Mission Control (`--mission-render <dir>`): the layout for sample window
//! sets, the desktop strip (`mission-spaces-*.png`) and this PC's windows on the primary display, as PNGs, plus mission-render.txt. DWM
//! thumbnails can't be drawn off-screen, so stand-ins take their place (title, app name). Nothing
//! is shown and no running instance is touched.

use super::strip::{State, Strip};
use super::*;
use crate::system::spaces::{Desktop, Snapshot};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

/// A window of a scene: title, app, frame (pixels on the monitor).
type W = (String, String, Rect);

/// A sample window: title, app, and its frame as shares of the monitor (left, top, right, bottom).
type Sample = (&'static str, &'static str, (f32, f32, f32, f32));

fn sample(name: &str) -> Vec<Sample> {
    let max = (0.0, 0.0, 1.0, 0.955);
    match name {
        "one" => vec![("Documents", "File Explorer", (0.22, 0.18, 0.66, 0.70))],
        "three" => vec![
            ("Mission Control – Apple Developer – Google Chrome", "Google Chrome", max),
            ("mod.rs – aroot – Visual Studio Code", "Visual Studio Code", (0.08, 0.08, 0.72, 0.86)),
            ("Windows PowerShell", "Terminal", (0.55, 0.46, 0.95, 0.88)),
        ],
        "seven" => vec![
            ("Inbox – Mail", "Outlook", max),
            ("mod.rs – aroot – Visual Studio Code", "Visual Studio Code", (0.05, 0.06, 0.70, 0.90)),
            ("Windows PowerShell", "Terminal", (0.50, 0.50, 0.92, 0.92)),
            ("Downloads", "File Explorer", (0.30, 0.20, 0.70, 0.62)),
            ("#general – Discord", "Discord", (0.15, 0.25, 0.80, 0.85)),
            ("Spotify Premium", "Spotify", (0.40, 0.10, 0.98, 0.70)),
            ("Settings", "Settings", (0.62, 0.30, 0.88, 0.78)),
        ],
        "stacked" => (0..5).map(|_| ("Maximized window", "App", max)).collect(),
        _ => {
            // Twelve windows of all sizes spread over the screen.
            let names = ["Chrome", "Code", "Terminal", "Explorer", "Discord", "Spotify", "OBS", "Blender", "Notepad", "Calculator", "Photos", "Obsidian"];
            (0..12)
                .map(|i| {
                    let x = (i * 37 % 60) as f32 / 100.0;
                    let y = (i * 23 % 50) as f32 / 100.0;
                    let w = 0.22 + (i * 13 % 30) as f32 / 100.0;
                    let h = 0.25 + (i * 17 % 35) as f32 / 100.0;
                    (names[i], names[i], (x, y, (x + w).min(1.0), (y + h).min(0.96)))
                })
                .collect()
        }
    }
}

fn scaled(set: &str, w: f32, h: f32) -> Vec<W> {
    sample(set).into_iter().map(|(t, a, (l, tp, r, b))| (t.to_string(), a.to_string(), Rect::new((l * w).round(), (tp * h).round(), (r * w).round(), (b * h).round()))).collect()
}

/// Where a Dock with 14 icons would rest (pixels).
fn dock_at(w: f32, h: f32, s: f32) -> Rect {
    let (dw, dh) = (14.0 * 58.0 * s, 70.0 * s);
    Rect::new(((w - dw) / 2.0).round(), (h - dh - 6.0 * s).round(), ((w + dw) / 2.0).round(), (h - 6.0 * s).round())
}

fn d2(r: &Rect) -> D2D_RECT_F {
    rf(r.l, r.t, r.r, r.b)
}

/// The desktop strip of a shot.
#[derive(Default)]
struct Desks {
    snap: Snapshot,
    /// Text size.
    z: f32,
    hover: Option<Hit>,
    aim: Option<usize>,
    zone: bool,
    note: Option<&'static str>,
    /// Pictures on the tiles.
    pics: bool,
}

/// `n` desktops, the second in use, two of them named.
fn desks(n: usize) -> Desks {
    let name = |i: usize| match i {
        1 => "Work",
        3 => "A desktop with quite a long name",
        _ => "",
    };
    let list = (0..n).map(|i| Desktop { id: [i as u8 + 1; 16], name: name(i).into(), wallpaper: None }).collect();
    Desks { snap: Snapshot { list, current: Some(1.min(n - 1)) }, z: 1.0, pics: true, ..Default::default() }
}

struct Shot<'a> {
    w: i32,
    h: i32,
    s: f32,
    wins: &'a [W],
    dock: Option<Rect>,
    /// 0 = start of the enter animation, 1 = open.
    v: f32,
    hover: Option<usize>,
    reduce: bool,
    desks: Desks,
}

/// Render one shot to `path`; returns its report lines.
fn shot(g: &Gfx, pal: &Palette, sh: &Shot, path: &std::path::Path) -> Result<String> {
    let d = &sh.desks;
    let f = &draw::Fonts::new(g, sh.s, d.z)?;
    let strip = Strip::new(d.snap.list.len(), sh.w as f32, sh.w as f32 / sh.h as f32, sh.s * d.z);
    let (w, h, s) = (sh.w as f32, sh.h as f32, sh.s);
    let real: Vec<Rect> = sh.wins.iter().map(|x| x.2).collect();
    let (sl, p) = slots(&real, (w, h - 1.0), s * d.z, strip.bottom(), sh.dock.map(|d| d.t));
    let surf = Surface::new(g, sh.w, sh.h)?;
    let rt: ID2D1RenderTarget = (*surf.rt).clone();
    let radius = |i: usize| WIN_RADIUS * s * (sl[i].w() / real[i].w().max(1.0)).min(1.0);
    unsafe {
        rt.BeginDraw();
        // A stand-in wallpaper (the live backdrop is DWM's blurred wallpaper).
        let (a, b) = (col(0.20, 0.26, 0.45, 1.0), col(0.55, 0.30, 0.42, 1.0));
        let wall = linear(&rt, pt(0.0, 0.0), pt(w, h), &[(0.0, a), (0.55, col(0.32, 0.30, 0.52, 1.0)), (1.0, b)]);
        if let Some(br) = &wall {
            rt.FillRectangle(&rf(0.0, 0.0, w, h), br);
        }
        // The desktop as it is, under the backdrop while it fades in.
        if sh.v < 1.0 {
            for (i, x) in sh.wins.iter().enumerate().rev() {
                draw::stand_in(g, &rt, x.2, WIN_RADIUS * s, &x.0, &x.1, s, i, 1.0);
            }
            if let Some(br) = &wall {
                br.SetOpacity(sh.v);
                rt.FillRectangle(&rf(0.0, 0.0, w, h), br);
            }
        }
        let hot = sh.hover.and_then(|i| sl.get(i).map(|slot| draw::Hot { slot: *slot, radius: radius(i), title: &sh.wins[i].0 }));
        // Stand-in wallpapers on the tiles.
        let pics: Vec<Option<ID2D1Bitmap>> = strip
            .tiles
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let (tw, th) = (t.w() as i32, t.h() as i32);
                let c = |k: i32, of: i32, a: u32, b: u32| a + (b - a) * k as u32 / of.max(1) as u32;
                let px: Vec<u32> = (0..tw * th).map(|k| 0xFF00_0000 | c(k / tw, th, 40, 150) << (8 * (i % 3)) | c(k % tw, tw, 50, 160) << (8 * ((i + 1) % 3)) | 0x30 << (8 * ((i + 2) % 3))).collect();
                (d.pics && i % 4 != 2).then(|| spaces::tile_bitmap(&rt, tw, th, &px)).flatten()
            })
            .collect();
        let state = State { strip: &strip, snap: &d.snap, can: true, hover: d.hover, aim: d.aim, zone: d.zone, note: d.note };
        let shares = |i: usize| -> Vec<Rect> {
            if d.snap.current == Some(i) {
                return real.iter().rev().map(|r| Rect::new(r.l / w, r.t / h, r.r / w, r.b / h)).collect();
            }
            sample(["one", "seven", "three", "stacked"][i % 4]).into_iter().rev().map(|x| Rect::new(x.2 .0, x.2 .1, x.2 .2, x.2 .3)).collect()
        };
        let scene = draw::Scene {
            w,
            h: h - 1.0,
            s: s * d.z,
            look: draw::Look::new(pal, TINT),
            strip: state.view(|i| pics[i].as_ref(), shares),
            empty: sh.wins.is_empty(),
            hot: if sh.v >= 1.0 { hot } else { None },
            opacity: sh.v,
            clear: false,
        };
        draw::overlay(g, &rt, f, &scene);
        // The thumbnails (front window drawn last, as registered).
        for i in (0..sh.wins.len()).rev() {
            let (r, op) = if sh.reduce { (sl[i], sh.v) } else { (real[i].lerp(&sl[i], sh.v), 1.0) };
            let rad = WIN_RADIUS * s + (radius(i) - WIN_RADIUS * s) * sh.v;
            draw::stand_in(g, &rt, r, rad, &sh.wins[i].0, &sh.wins[i].1, s, i, op);
        }
        // The Dock stays above the overlay.
        if let Some(d) = sh.dock {
            if let Ok(br) = rt.CreateSolidColorBrush(&col(1.0, 1.0, 1.0, 0.22), None) {
                rt.FillRoundedRectangle(&rr(d.l, d.t, d.r, d.b, 22.0 * s), &br);
                br.SetColor(&col(1.0, 1.0, 1.0, 0.45));
                rt.DrawRoundedRectangle(&rr(d.l + 0.5, d.t + 0.5, d.r - 0.5, d.b - 0.5, 22.0 * s), &br, 1.0, None);
                br.SetColor(&col(1.0, 1.0, 1.0, 0.75));
                let fmt = g.text_format(12.0 * s, windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT_NORMAL)?;
                let _ = fmt.SetTextAlignment(windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_CENTER);
                let t: Vec<u16> = "Dock (stand-in)".encode_utf16().collect();
                rt.DrawText(&t, &fmt, &d2(&d), &br, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);
            }
        }
        rt.EndDraw(None, None)?;
    }
    surf.save_png(path)?;

    // Report: area, gaps, scales.
    let mut out = format!(
        "{}: {}x{} @ {:.2}, {} windows, v={:.2}{}\n  area {:.0},{:.0} - {:.0},{:.0} (gap {:.0} x {:.0} px)\n",
        path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        sh.w,
        sh.h,
        s,
        sh.wins.len(),
        sh.v,
        if sh.reduce { " (reduce motion)" } else { "" },
        p.area.l,
        p.area.t,
        p.area.r,
        p.area.b,
        p.gap_x,
        p.gap_y
    );
    let mut min_gap = f32::MAX;
    for (i, a) in sl.iter().enumerate() {
        for b in sl.iter().skip(i + 1) {
            let same_row = a.t < b.b && b.t < a.b;
            if same_row {
                min_gap = min_gap.min((b.l - a.r).max(a.l - b.r));
            }
        }
        out.push_str(&format!("  [{i}] {:>5.0},{:>5.0} {:>5.0}x{:<5.0} scale {:.2}  {}\n", a.l, a.t, a.w(), a.h(), a.w() / real[i].w().max(1.0), sh.wins[i].1));
    }
    if min_gap < f32::MAX {
        out.push_str(&format!("  smallest gap in a row: {min_gap:.0} px\n"));
    }
    Ok(out)
}

/// This PC's windows on the primary display (the Dock's filters, listed games left out by name;
/// no process is opened), the monitor and its scale.
fn current() -> (Vec<W>, RECT, f32) {
    let cfg = crate::config::Config::load();
    let mut procs = sysinfo::ProcCache::default();
    procs.begin_pass();
    let (mon, s) = unsafe {
        let hm = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(hm, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(hm, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (mi.rcMonitor, dx as f32 / 96.0)
    };
    let mut out = Vec::new();
    for h in sysinfo::enum_app_windows() {
        let name = procs.name(sysinfo::window_pid(h)).unwrap_or_default();
        if cfg.protect(&name.to_lowercase()) || unsafe { IsIconic(h).as_bool() } {
            continue;
        }
        let Some(fr) = frame_rect(h) else { continue };
        let (cx, cy) = ((fr.left + fr.right) / 2, (fr.top + fr.bottom) / 2);
        if cx < mon.left || cx >= mon.right || cy < mon.top || cy >= mon.bottom {
            continue;
        }
        let r = Rect::new((fr.left - mon.left) as f32, (fr.top - mon.top) as f32, (fr.right - mon.left) as f32, (fr.bottom - mon.top) as f32);
        out.push((sysinfo::window_title(h), sysinfo::file_stem(&name), r));
        if out.len() >= MAX_WINDOWS {
            break;
        }
    }
    (out, mon, s)
}

pub fn render_png(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let mut report = format!("Mission Control renders. Enter {:.0} ms, exit {:.0} ms (ease-out cubic).\n\n", ENTER * 1000.0, EXIT * 1000.0);
    let g = match Gfx::new() {
        Ok(g) => g,
        Err(e) => {
            let _ = std::fs::write(dir.join("mission-render.txt"), format!("Direct2D failed: {e}"));
            return;
        }
    };
    let pal = Palette::new(true, 0.25, crate::config::Accent::Auto);
    let (w, h, s) = (2560, 1440, 1.5);
    let mut put = |name: &str, pal: &Palette, sh: Shot| {
        match shot(&g, pal, &sh, &dir.join(format!("mission-{name}.png"))) {
            Ok(t) => report.push_str(&t),
            Err(e) => report.push_str(&format!("{name}: failed: {e}\n")),
        }
        report.push('\n');
    };
    // The desktop strip: light and dark, one and many desktops, messages, text size, contrast.
    let light = Palette::new(false, 0.25, crate::config::Accent::Auto);
    let contrast = Palette { hc: true, glass: col(0.0, 0.0, 0.0, 1.0), text: col(1.0, 1.0, 1.0, 1.0), accent: col(0.1, 0.92, 1.0, 1.0), on_accent: col(0.0, 0.0, 0.0, 1.0), card: col(0.0, 0.0, 0.0, 1.0), ..pal };
    let solo = || Desks { snap: Snapshot { list: desks(1).snap.list, current: Some(0) }, z: 1.0, ..Default::default() };
    let three = scaled("three", w as f32, h as f32);
    let cases: Vec<(&str, &Palette, Desks)> = vec![
        ("dark", &pal, Desks { hover: Some(Hit::Space(0)), ..desks(4) }),
        ("light", &light, Desks { hover: Some(Hit::Close(2)), ..desks(4) }),
        ("plain", &light, Desks { pics: false, hover: Some(Hit::Add), ..desks(3) }),
        ("current", &pal, Desks { hover: Some(Hit::Space(1)), ..desks(2) }),
        ("aim", &pal, Desks { aim: Some(2), hover: Some(Hit::Space(0)), ..desks(3) }),
        ("note", &pal, Desks { note: Some("Desktops can’t be switched while a game is running."), ..desks(3) }),
        ("many", &pal, Desks { hover: Some(Hit::Space(7)), ..desks(18) }),
        ("text150", &light, Desks { z: 1.5, hover: Some(Hit::Space(0)), note: Some("Windows didn’t change the desktop."), ..desks(4) }),
        ("contrast", &contrast, Desks { hover: Some(Hit::Close(0)), note: Some("Windows didn’t change the desktop."), ..desks(4) }),
        ("one-hover", &pal, Desks { zone: true, ..solo() }),
        ("one-note", &light, Desks { zone: true, note: Some("Windows didn’t change the desktop."), ..solo() }),
    ];
    for (name, p, desks) in cases {
        put(&format!("spaces-{name}"), p, Shot { w, h, s, wins: &three, dock: Some(dock_at(w as f32, h as f32, s)), v: 1.0, hover: None, reduce: false, desks });
    }
    let mut run = |name: &str, w: i32, h: i32, s: f32, wins: &[W], dock: bool, v: f32, hover: Option<usize>, reduce: bool| {
        let dock = dock.then(|| dock_at(w as f32, h as f32, s));
        put(name, &pal, Shot { w, h, s, wins, dock, v, hover, reduce, desks: solo() });
    };
    for set in ["one", "three", "seven", "stacked", "twelve"] {
        let wins = scaled(set, w as f32, h as f32);
        run(set, w, h, s, &wins, true, 1.0, Some(0), false);
    }
    let seven = scaled("seven", w as f32, h as f32);
    for (k, v) in [0.0f32, 0.42, 0.7, 0.9].iter().enumerate() {
        run(&format!("seven-enter{k}"), w, h, s, &seven, true, *v, None, false);
    }
    run("seven-reduce", w, h, s, &seven, true, 0.5, None, true);
    // 1080p at 100 %, no Dock on that display.
    let twelve = scaled("twelve", 1920.0, 1080.0);
    run("twelve-1080p", 1920, 1080, 1.0, &twelve, false, 1.0, Some(5), false);
    run("empty", w, h, s, &[], true, 1.0, None, false);
    let (cur, mon, cs) = current();
    run("current", mon.right - mon.left, mon.bottom - mon.top, cs, &cur, true, 1.0, if cur.is_empty() { None } else { Some(0) }, false);
    let _ = std::fs::write(dir.join("mission-render.txt"), report);
}
