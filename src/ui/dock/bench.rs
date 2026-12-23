//! `aroot --dock-bench`: what one frame of the Dock costs this process, drawn in software and with
//! the compositor moving the icons (ADR-049), at 100 % and 200 %: a pointer sweeping over the icons
//! like a hand moving along the Dock, then one icon hopping while the others rest. Both windows
//! exist but are never shown: what Windows spends on putting the frame on the screen isn't in here.

use std::time::Instant;

use windows::core::{w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::{comp, Dock, Item, Kind, Launch};
use crate::ui::backdrop::{Backdrop, GlassHost};
use crate::ui::gfx::*;

#[link(name = "kernel32")]
extern "system" {
    fn QueryProcessCycleTime(process: HANDLE, cycles: *mut u64) -> BOOL;
}

/// Cycles of every thread of this process: composition work may be done on another one.
fn cycles() -> u64 {
    let mut c = 0;
    unsafe {
        let _ = QueryProcessCycleTime(windows::Win32::System::Threading::GetCurrentProcess(), &mut c);
    }
    c
}

/// Let the thread's queue run: composition work of the frame is handed over there.
pub(super) fn pump() {
    let mut m = MSG::default();
    unsafe {
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&m);
        }
    }
}

/// Programs every Windows has.
pub(super) fn apps() -> Vec<(String, String)> {
    let sys = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    ["notepad", "explorer", "regedit", "System32\\calc", "System32\\cmd", "System32\\taskmgr", "System32\\charmap", "System32\\mmc", "System32\\control", "System32\\msinfo32", "System32\\magnify", "System32\\osk", "System32\\cleanmgr", "System32\\mstsc"]
        .iter()
        .map(|e| (e.rsplit('\\').next().unwrap_or(e).to_string(), format!("{sys}\\{e}.exe")))
        .collect()
}

/// A window that is made and never shown.
fn hidden(ex: WINDOW_EX_STYLE) -> HWND {
    unsafe { CreateWindowExW(ex | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT, w!("STATIC"), w!("aroot dock bench"), WS_POPUP, 0, 0, 1, 1, None, None, None, None) }.unwrap_or_default()
}

/// Frames until every icon is loaded and baked (they load on worker threads), 6 s at most.
pub(super) fn load(d: &mut Dock, g: &Gfx, pal: &Palette) -> usize {
    let t0 = Instant::now();
    loop {
        d.render(g, pal);
        let there = d.items.iter().filter(|it| it.tile_small.is_some() && it.tile_sig == it.want_sig).count();
        if d.items.iter().all(|it| it.tile_sig == it.want_sig && it.tile_small.is_some() || it.icon_failed.is_some()) || t0.elapsed().as_secs_f32() > 6.0 {
            for it in &mut d.items {
                it.icon_fade = None;
            }
            return there;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

/// Pointer x at frame f of a sweep (None = away from the Dock), from the plate's left and width.
type Path = fn(f32, f32, usize) -> Option<f32>;

pub fn run() -> String {
    let mut log = String::new();
    let g = match Gfx::new() {
        Ok(g) => g,
        Err(e) => return format!("Direct2D failed: {e}\n"),
    };
    let bd = Backdrop::new().ok();
    let device = unsafe { crate::ui::liquid::create_device() }.ok().map(|d| d.0);
    // Like the app while frames run (AROOT_BENCH_QOS=0: the default scheduling).
    let qos = std::env::var("AROOT_BENCH_QOS").map(|v| v != "0").unwrap_or(true);
    crate::ui::motion::high_qos(qos);
    log.push_str(&format!("{} build, high qos {qos}, median per frame (worst)\n", if cfg!(debug_assertions) { "debug" } else { "release" }));
    let only = std::env::var("AROOT_BENCH_SCALE").ok().and_then(|v| v.parse::<f32>().ok());
    for s in only.map_or(vec![1.0, 2.0], |s| vec![s]) {
        for by_comp in [false, true] {
            let win = hidden(WS_EX_LAYERED);
            let over = hidden(crate::ui::backdrop::EX_STYLE | WS_EX_LAYERED);
            if by_comp {
                let (Some(bd), Some(dev)) = (&bd, &device) else {
                    log.push_str("compositor: no composition or no Direct3D device here\n");
                    continue;
                };
                comp::shots::enable_lab(&bd.compositor(), dev, win, over);
            }
            one(&mut log, &g, win, s, by_comp);
            comp::shots::forget();
            unsafe {
                let _ = DestroyWindow(over);
                let _ = DestroyWindow(win);
            }
        }
    }
    log
}

fn one(log: &mut String, g: &Gfx, win: HWND, s: f32, by_comp: bool) {
    let pal = Palette::new(true, 0.26, crate::config::Accent::Blue);
    let Ok(mut d) = Dock::new(g, GlassHost::new(None, HWND::default(), true), win) else { return };
    for (i, (name, p)) in apps().into_iter().enumerate() {
        d.items.push(Item::new(Kind::Pinned, format!("k{i}"), name, Launch::Path(p.clone()), p));
    }
    // A display as wide in points at either scale, so both have the same Dock.
    d.configure(g, RECT { left: 0, top: 0, right: (1920.0 * s) as i32, bottom: (1080.0 * s) as i32 }, s, 48.0, 1.75);
    let baked = load(&mut d, g, &pal);
    log.push_str(&format!("{:.0} % {}: {baked}/{} icons, overlay {}x{} px\n", s * 100.0, if by_comp { "compositor" } else { "software" }, d.items.len(), d.geo.ov_w, d.geo.ov_h));
    if by_comp {
        // From nothing, like after a game: the visuals made and every picture uploaded in one frame.
        comp::release();
        d.render(g, &pal);
        let t0 = Instant::now();
        d.render(g, &pal);
        pump();
        let first = t0.elapsed().as_secs_f64() * 1000.0;
        d.render(g, &pal);
        pump();
        log.push_str(&format!("  taking over: {first:.1} ms, once; the compositor shows it: {}\n", d.comp.on));
    }
    let (_, left, total, _) = d.layout_by(|_| 1.0);
    let y = d.geo.ov_h as f32 - d.geo.pad_bottom - d.geo.base * 0.5;
    let runs: [(&str, usize, Path); 2] = [
        // Back and forth across the dock, ~1.5 s per pass at 165 frames/s.
        ("sweep", 480, |l, w, f| Some(l + w * (0.5 - 0.5 * (f as f32 / 240.0 * std::f32::consts::PI).cos()))),
        // One icon hopping (an app launching), the pointer elsewhere.
        ("bounce", 240, |_, _, _| None),
    ];
    for (name, frames, path) in runs {
        if path(left, total, 0).is_none() {
            // Settle first (icons back to rest), then start the hops.
            d.on_leave();
            d.reset_clock(1.0 / 165.0);
            for _ in 0..90 {
                d.tick();
                d.render(g, &pal);
                pump();
                std::thread::sleep(std::time::Duration::from_millis(6));
            }
            d.start_bounce(3, false);
        }
        d.sent = (0, 0, 0);
        let (mut tick, mut draw, mut hand, mut all, mut cyc) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (mut named, mut label) = (Vec::new(), d.label_cache.first().map(|l| l.0.clone()));
        d.reset_clock(1.0 / 165.0);
        for f in 0..frames {
            if let Some(x) = path(left, total, f) {
                d.on_move(x, y);
            }
            let (c0, a) = (cycles(), Instant::now());
            d.tick();
            let b = Instant::now();
            d.render(g, &pal);
            let c = Instant::now();
            pump();
            let e = Instant::now();
            let ms = |a: Instant, b: Instant| (b - a).as_secs_f64() * 1000.0;
            tick.push(ms(a, b));
            draw.push(ms(b, c));
            hand.push(ms(c, e));
            all.push(ms(a, e));
            // A name that wasn't there a frame ago: drawn anew (and, for the compositor, uploaded).
            let name = d.label_cache.first().map(|l| l.0.clone());
            if name != label {
                label = name;
                named.push(ms(a, e));
            }
            cyc.push((cycles() - c0) as f64 / 1e6);
            std::thread::sleep(std::time::Duration::from_micros(6000));
        }
        let worst = all.iter().copied().fold(0.0, f64::max);
        log.push_str(&format!(
            "  {name}: {:.3} ms ({worst:.2}) = tick {:.3} + draw and push {:.3} + commit {:.3}; {:.2} M cycles\n",
            median(&mut all),
            median(&mut tick),
            median(&mut draw),
            median(&mut hand),
            median(&mut cyc)
        ));
        if !named.is_empty() {
            log.push_str(&format!("    {} of them with a new label: {:.2} ms\n", named.len(), median(&mut named)));
        }
        let (n, px, whole) = d.sent;
        let area = (d.surf.w as u64 * d.surf.h as u64).max(1);
        log.push_str(&format!("    pixels sent: {:.1}% of the surface per frame, {whole} of {n} frames whole\n", px as f64 * 100.0 / (n.max(1) * area) as f64));
    }
}
