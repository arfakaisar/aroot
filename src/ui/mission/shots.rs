//! Off-screen renders of Mission Control (`--mission-render <dir>`): the layout for sample window
//! sets, the desktop strip (`mission-spaces-*.png`), two displays of different size and scale at
//! once with a window dragged from one to the other (`mission-displays*.png`), App Exposé
//! (`mission-expose-*.png`) and this PC's windows on the primary display, as PNGs, plus
//! mission-render.txt. DWM thumbnails can't be drawn off-screen, so stand-ins take their place
//! (title, app name). Nothing is shown and no running instance is touched.

use super::screen::{centre_in, frame_rect, pose, slots, Way};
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
    expose: Option<Expose>,
}

/// App Exposé instead of Mission Control.
#[derive(Clone)]
struct Expose {
    name: &'static str,
    icon: &'static str,
    /// Its minimized windows: title and size (pixels).
    minis: Vec<(String, (f32, f32))>,
    /// On its way from Mission Control, where these other windows were shown too.
    from: Option<(f32, Vec<W>)>,
    /// Not the display in use: only its windows.
    second: bool,
    note: Option<&'static str>,
}

/// What came out: the slots, the room they are in, the windows' own frames.
type Painted = (Vec<Rect>, layout::Params, Vec<Rect>);

/// The icon of an app as it is on this PC.
fn icon(g: &Gfx, rt: &ID2D1RenderTarget, pal: &Palette, source: &str, s: f32) -> Option<expose::Icon> {
    let cell = (expose::ICON * s).round();
    expose::Icon::new(g, rt, pal, source, &crate::ui::icons::load(source, cell as i32)?, cell)
}

/// Draw one display's shot with the target's origin at its top left corner.
fn paint(g: &Gfx, pal: &Palette, sh: &Shot, rt: &ID2D1RenderTarget) -> Result<Painted> {
    let d = &sh.desks;
    let f = &draw::Fonts::new(g, sh.s, d.z)?;
    let strip = Strip::new(d.snap.list.len(), sh.w as f32, sh.w as f32 / sh.h as f32, sh.s * d.z);
    let (w, h, s) = (sh.w as f32, sh.h as f32, sh.s);
    let us = s * d.z;
    let real: Vec<Rect> = sh.wins.iter().map(|x| x.2).collect();
    let dock_top = sh.dock.map(|d| d.t);
    let (mut sl, mut p) = slots(&real, (w, h - 1.0), us, strip.bottom(), dock_top);
    let (mut minis, mut line) = (Vec::new(), None);
    if let Some(x) = &sh.expose {
        let sizes: Vec<(f32, f32)> = x.minis.iter().map(|m| m.1).collect();
        p = slots(&[], (w, h - 1.0), us, expose::HEAD_H * us, dock_top).1;
        let plan = expose::plan(&real, &sizes, p, us);
        (sl, minis, line) = (plan.wins, plan.minis, plan.line);
    }
    let radius = |i: usize| WIN_RADIUS * s * (sl[i].w() / real[i].w().max(1.0)).min(1.0);
    unsafe {
        // A stand-in wallpaper (the live backdrop is DWM's blurred wallpaper).
        let (a, b) = (col(0.20, 0.26, 0.45, 1.0), col(0.55, 0.30, 0.42, 1.0));
        let wall = linear(rt, pt(0.0, 0.0), pt(w, h), &[(0.0, a), (0.55, col(0.32, 0.30, 0.52, 1.0)), (1.0, b)]);
        if let Some(br) = &wall {
            rt.FillRectangle(&rf(0.0, 0.0, w, h), br);
        }
        // The desktop as it is, under the backdrop while it fades in.
        if sh.v < 1.0 {
            for (i, x) in sh.wins.iter().enumerate().rev() {
                draw::stand_in(g, rt, x.2, WIN_RADIUS * s, &x.0, &x.1, s, i, 1.0);
            }
            if let Some(br) = &wall {
                br.SetOpacity(sh.v);
                rt.FillRectangle(&rf(0.0, 0.0, w, h), br);
            }
        }
        // (Windows first, then the minimized ones.)
        let title = |i: usize| sh.wins.get(i).map(|x| x.0.as_str()).or_else(|| Some(sh.expose.as_ref()?.minis.get(i - sh.wins.len())?.0.as_str())).unwrap_or("");
        let hot = sh.hover.and_then(|i| sl.iter().chain(&minis).nth(i).map(|slot| draw::Hot { slot: *slot, radius: if i < sl.len() { radius(i) } else { 3.0 * s }, title: title(i) }));
        // Stand-in wallpapers on the tiles.
        let pics: Vec<Option<ID2D1Bitmap>> = strip
            .tiles
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let (tw, th) = (t.w() as i32, t.h() as i32);
                let c = |k: i32, of: i32, a: u32, b: u32| a + (b - a) * k as u32 / of.max(1) as u32;
                let px: Vec<u32> = (0..tw * th).map(|k| 0xFF00_0000 | c(k / tw, th, 40, 150) << (8 * (i % 3)) | c(k % tw, tw, 50, 160) << (8 * ((i + 1) % 3)) | 0x30 << (8 * ((i + 2) % 3))).collect();
                (d.pics && i % 4 != 2).then(|| spaces::tile_bitmap(rt, tw, th, &px)).flatten()
            })
            .collect();
        let state = State { strip: &strip, snap: &d.snap, can: true, hover: d.hover, aim: d.aim, zone: d.zone, note: d.note };
        let shares = |i: usize| -> Vec<Rect> {
            if d.snap.current == Some(i) {
                return real.iter().rev().map(|r| Rect::new(r.l / w, r.t / h, r.r / w, r.b / h)).collect();
            }
            sample(["one", "seven", "three", "stacked"][i % 4]).into_iter().rev().map(|x| Rect::new(x.2 .0, x.2 .1, x.2 .2, x.2 .3)).collect()
        };
        // On the way from Mission Control its top goes first, then the app's comes.
        let u = sh.expose.as_ref().and_then(|x| x.from.as_ref()).map(|f| f.0);
        let ic = sh.expose.as_ref().and_then(|x| icon(g, rt, pal, x.icon, us));
        let head = match &sh.expose {
            Some(x) if u.is_none_or(|u| u >= 0.5) => {
                if x.second && real.is_empty() {
                    draw::Head::None
                } else {
                    draw::Head::App { name: x.name, icon: ic.as_ref(), note: x.note }
                }
            }
            _ => draw::Head::Strip(state.view(|i| pics[i].as_ref(), shares)),
        };
        let scene = draw::Scene {
            w,
            h: h - 1.0,
            s: us,
            look: draw::Look::new(pal, TINT),
            head,
            head_opacity: u.map_or(1.0, |u| (2.0 * u - 1.0).abs()),
            line: line.map(|l| (l, u.unwrap_or(1.0))),
            empty: sh.wins.is_empty() && minis.is_empty() && !sh.expose.as_ref().is_some_and(|x| x.second),
            hot: if sh.v >= 1.0 { hot } else { None },
            opacity: sh.v,
            clear: false,
        };
        draw::overlay(g, rt, f, &scene);
        // The thumbnails (front window drawn last, as registered). From Mission Control: where all
        // of them were.
        let others: &[W] = sh.expose.as_ref().and_then(|x| x.from.as_ref()).map_or(&[], |f| &f.1);
        let was = if u.is_some() {
            let all: Vec<Rect> = real.iter().copied().chain(others.iter().map(|o| o.2)).collect();
            slots(&all, (w, h - 1.0), us, strip.bottom(), dock_top).0
        } else {
            Vec::new()
        };
        for i in (0..sh.wins.len()).rev() {
            let way = Way { real: real[i], slot: sl[i], mini: false, was: was.get(i).copied(), leaving: false };
            let (r, op) = pose(&way, sh.v, u, sh.reduce, 0.0);
            let rad = WIN_RADIUS * s + (radius(i) - WIN_RADIUS * s) * sh.v;
            draw::stand_in(g, rt, r, rad, &sh.wins[i].0, &sh.wins[i].1, s, i, op);
        }
        for (i, o) in others.iter().enumerate().rev() {
            let at = was[real.len() + i];
            let (r, op) = pose(&Way { real: o.2, slot: at, mini: false, was: Some(at), leaving: true }, 1.0, u, sh.reduce, 0.0);
            draw::stand_in(g, rt, r, 4.0 * s, &o.0, &o.1, s, i + 3, op);
        }
        for (i, slot) in minis.iter().enumerate() {
            let way = Way { real: Rect::default(), slot: *slot, mini: true, was: None, leaving: false };
            let (r, op) = pose(&way, sh.v, u, sh.reduce, 26.0 * s);
            let m = &sh.expose.as_ref().expect("minis only there").minis[i];
            draw::stand_in(g, rt, r, 3.0 * s, &m.0, sh.expose.as_ref().map_or("", |x| x.name), s, i, op);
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
    }
    Ok((sl, p, real))
}

/// Two displays next to each other as they are on the desk (`at` = the second one's corner), a
/// window in the hand on both.
fn pair(g: &Gfx, pal: &Palette, shots: [&Shot; 2], at: (i32, i32), held: Option<(&W, Rect)>, path: &std::path::Path) -> Result<()> {
    let [a, b] = shots;
    let (w, h) = (a.w.max(at.0 + b.w), a.h.max(at.1 + b.h));
    let surf = Surface::new(g, w, h)?;
    let rt: ID2D1RenderTarget = (*surf.rt).clone();
    let one = |sh: &Shot, o: (f32, f32)| -> Result<()> {
        unsafe {
            rt.SetTransform(&windows_numerics::Matrix3x2::translation(o.0, o.1));
            rt.PushAxisAlignedClip(&rf(0.0, 0.0, sh.w as f32, sh.h as f32), D2D1_ANTIALIAS_MODE_ALIASED);
            let r = paint(g, pal, sh, &rt).map(|_| ());
            if let Some((x, at)) = &held {
                draw::stand_in(g, &rt, at.moved(-o.0, -o.1), 4.0, &x.0, &x.1, 1.5, 2, 1.0);
            }
            rt.PopAxisAlignedClip();
            r
        }
    };
    unsafe {
        rt.BeginDraw();
        rt.Clear(Some(&col(0.05, 0.05, 0.06, 1.0)));
        let done = one(a, (0.0, 0.0)).and_then(|()| one(b, (at.0 as f32, at.1 as f32)));
        rt.SetTransform(&windows_numerics::Matrix3x2::identity());
        rt.EndDraw(None, None)?;
        done?;
    }
    surf.save_png(path)
}

/// Render one shot to `path`; returns its report lines.
fn shot(g: &Gfx, pal: &Palette, sh: &Shot, path: &std::path::Path) -> Result<String> {
    let surf = Surface::new(g, sh.w, sh.h)?;
    let rt: ID2D1RenderTarget = (*surf.rt).clone();
    let s = sh.s;
    unsafe { rt.BeginDraw() };
    let painted = paint(g, pal, sh, &rt);
    unsafe { rt.EndDraw(None, None)? };
    let (sl, p, real) = painted?;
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
        if !centre_in(&fr, &mon) {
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
        put(&format!("spaces-{name}"), p, Shot { w, h, s, wins: &three, dock: Some(dock_at(w as f32, h as f32, s)), v: 1.0, hover: None, reduce: false, desks, expose: None });
    }
    let mut run = |name: &str, w: i32, h: i32, s: f32, wins: &[W], dock: bool, v: f32, hover: Option<usize>, reduce: bool| {
        let dock = dock.then(|| dock_at(w as f32, h as f32, s));
        put(name, &pal, Shot { w, h, s, wins, dock, v, hover, reduce, desks: solo(), expose: None });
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
    // App Exposé: windows and minimized ones, only one kind, on its way from Mission Control.
    let docs = |k: usize| -> Vec<W> {
        let at = [(0.06, 0.08, 0.62, 0.78), (0.42, 0.20, 0.97, 0.90), (0.20, 0.34, 0.60, 0.84)];
        let names = ["Documents", "Downloads", "Pictures"];
        at.iter().zip(names).take(k).map(|(&(l, t, r, b), n)| (n.to_string(), "File Explorer".into(), Rect::new(l * w as f32, t * h as f32, r * w as f32, b * h as f32))).collect()
    };
    let mini = |n: &str, a: f32, b: f32| (n.to_string(), (a, b));
    let app = |minis: Vec<(String, (f32, f32))>| Expose { name: "File Explorer", icon: "C:\\Windows\\explorer.exe", minis, from: None, second: false, note: None };
    let two = || vec![mini("Music", 1700.0, 1000.0), mini("Videos", 900.0, 1100.0)];
    let many: Vec<_> = (0..11).map(|i| mini("A minimized window", 900.0 + (i * 331 % 1200) as f32, 700.0 + (i * 97 % 500) as f32)).collect();
    let others = scaled("seven", w as f32, h as f32);
    let way = |u: f32| Expose { from: Some((u, others[1..4].to_vec())), ..app(two()) };
    #[allow(clippy::type_complexity)]
    let cases: Vec<(&str, &Palette, Vec<W>, Option<usize>, Expose, f32)> = vec![
        ("both", &pal, docs(3), Some(1), app(two()), 1.0),
        ("light", &light, docs(2), Some(3), app(two()), 1.0),
        ("contrast", &contrast, docs(2), Some(0), app(two()), 1.0),
        ("text150", &light, docs(3), Some(0), app(two()), 1.5),
        ("windows", &pal, docs(3), Some(0), app(Vec::new()), 1.0),
        ("note", &light, docs(1), None, Expose { note: Some("This window can’t be moved to another display."), ..app(Vec::new()) }, 1.0),
        ("minimized", &pal, Vec::new(), Some(0), app(two()), 1.0),
        ("many", &pal, docs(3), Some(6), app(many), 1.0),
        ("shift1", &pal, docs(3), None, way(0.3), 1.0),
        ("shift2", &pal, docs(3), None, way(0.8), 1.0),
    ];
    for (name, p, wins, hover, x, z) in cases {
        let dock = Some(dock_at(w as f32, h as f32, s));
        let sh = Shot { w, h, s, wins: &wins, dock, v: 1.0, hover, reduce: false, desks: Desks { z, ..desks(3) }, expose: Some(x) };
        match shot(&g, p, &sh, &dir.join(format!("mission-expose-{name}.png"))) {
            Ok(t) => report.push_str(&t),
            Err(e) => report.push_str(&format!("expose {name}: failed: {e}\n")),
        }
    }
    // Two displays at once: 2560 x 1600 at 150 % with the Dock, 1920 x 1080 at 100 % beside it.
    let (a, b) = (scaled("three", 2560.0, 1600.0), scaled("seven", 1920.0, 1080.0));
    let left = |wins, desks, expose, v| Shot { w: 2560, h: 1600, s: 1.5, wins, dock: Some(dock_at(2560.0, 1600.0, 1.5)), v, hover: None, reduce: false, desks, expose };
    let right = |wins, desks, expose, v, hover| Shot { w: 1920, h: 1080, s: 1.0, wins, dock: None, v, hover, reduce: false, desks, expose };
    let own = |set: &str, n: usize, w: f32, h: f32| -> Vec<W> { scaled(set, w, h).into_iter().zip(["Projects", "This PC"]).skip(2 - n).map(|((_, _, r), t)| (t.to_string(), "File Explorer".into(), r)).collect() };
    let (ea, eb) = (own("seven", 1, 2560.0, 1600.0), own("three", 2, 1920.0, 1080.0));
    let at = (2560, 300);
    let hand = Rect::new(2330.0, 700.0, 2980.0, 1110.0);
    #[allow(clippy::type_complexity)]
    let sets: Vec<(&str, Shot, Shot, Option<(&W, Rect)>)> = vec![
        ("", left(&a, desks(3), None, 1.0), right(&b, desks(3), None, 1.0, Some(4)), None),
        ("-enter", left(&a, desks(3), None, 0.5), right(&b, desks(3), None, 0.5, None), None),
        ("-drag", left(&a[..2], desks(3), None, 1.0), right(&b, desks(3), None, 1.0, None), Some((&a[2], hand))),
        ("-expose", left(&ea, desks(3), Some(app(two())), 1.0), right(&eb, desks(3), Some(Expose { second: true, ..app(Vec::new()) }), 1.0, Some(0)), None),
    ];
    for (name, l, r, held) in sets {
        match pair(&g, &pal, [&l, &r], at, held, &dir.join(format!("mission-displays{name}.png"))) {
            Ok(()) => report.push_str(&format!("mission-displays{name}.png: 2560x1600 @ 1.50 and 1920x1080 @ 1.00\n")),
            Err(e) => report.push_str(&format!("displays{name}: failed: {e}\n")),
        }
    }
    let _ = std::fs::write(dir.join("mission-render.txt"), report);
}
