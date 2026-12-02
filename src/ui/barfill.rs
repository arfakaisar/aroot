//! Unibody menu bar (vault: Architecture/Menu Bar over Windows): where a maximized or snapped
//! window meets the menu bar, the bar takes that window's top edge, so window and bar read as
//! one surface (MyDockFinder's "immersive mode", done per column and for every window that
//! really touches the bar, not only the focused one).
//!
//! - `layout`: a z-order walk finds which parts of the row under the bar belong to a window
//!   that is maximized, snapped (`IsWindowArranged`) or spans the monitor, and touches the bar.
//! - `sample_row`: one BitBlt of a single screen row from the screen DC (no process handles).
//! - `span_colors`: a window whose edge is mostly one colour gets that colour, solid; anything
//!   else (tabs, artwork) is "edge extended": its top row, blurred sideways.
//!
//! Called on events only (focus, the front app moving, windows shown/hidden/minimized, move
//! ends) plus a few one-shot re-samples while the app repaints. Never while idle or in a game.

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// How far (px) a window's top may sit from the bar's bottom and still count as touching it.
pub const ATTACH_TOL: i32 = 3;

/// A window that meets the bar: its columns (monitor-relative, `x0..x1`) and the parts of them
/// nothing else covers (`vis`, where its pixels can be sampled).
#[derive(Clone, PartialEq, Debug)]
pub struct Span {
    pub hwnd: isize,
    pub frame: RECT,
    pub x0: i32,
    pub x1: i32,
    pub vis: Vec<(i32, i32)>,
}

/// Straight (not premultiplied) sRGB colour + alpha, 0..1.
pub type Rgba = [f32; 4];

fn frame_of(h: HWND) -> Option<RECT> {
    unsafe {
        let mut r = RECT::default();
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_err() && GetWindowRect(h, &mut r).is_err() {
            return None;
        }
        Some(r)
    }
}

fn cloaked(h: HWND) -> bool {
    let mut c = 0u32;
    unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut c as *mut _ as *mut _, 4).is_ok() && c != 0 }
}

/// Subtract `occ` (sorted, merged) from `a..b`.
fn minus(a: i32, b: i32, occ: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    let mut x = a;
    for &(o0, o1) in occ {
        if o1 <= x {
            continue;
        }
        if o0 >= b {
            break;
        }
        if o0 > x {
            out.push((x, o0.min(b)));
        }
        x = x.max(o1);
        if x >= b {
            break;
        }
    }
    if x < b {
        out.push((x, b));
    }
    out
}

fn add(occ: &mut Vec<(i32, i32)>, a: i32, b: i32) {
    occ.push((a, b));
    occ.sort_unstable();
    let mut merged: Vec<(i32, i32)> = Vec::with_capacity(occ.len());
    for &(a, b) in occ.iter() {
        match merged.last_mut() {
            Some(l) if a <= l.1 => l.1 = l.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    *occ = merged;
}

/// Which windows meet the bar on monitor `mon` (bar bottom edge at `bottom`; `row` = the screen
/// row that is sampled). `occluder`: our own windows that cover the row (menus, panels): they
/// hide what is under them but never colour the bar. `ignore`: our other windows (bar, dock,
/// genie overlays) and a window being minimized. Also returns the columns any window covers
/// (the rest of the row is wallpaper).
pub fn layout(mon: RECT, bottom: i32, row: i32, occluder: &dyn Fn(HWND) -> bool, ignore: &dyn Fn(HWND) -> bool) -> (Vec<Span>, Vec<(i32, i32)>) {
    let mut all: Vec<HWND> = Vec::new();
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let v = &mut *(lp.0 as *mut Vec<HWND>);
        v.push(h);
        (v.len() < 1024).into()
    }
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut all as *mut _ as isize));
    }
    let mut occ: Vec<(i32, i32)> = Vec::new();
    let mut out = Vec::new();
    for h in all {
        unsafe {
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                continue;
            }
            let own_occ = occluder(h);
            if !own_occ && ignore(h) {
                continue;
            }
            let ex = WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32);
            if ex.contains(WS_EX_TRANSPARENT) {
                continue;
            }
            // The window rect holds the frame: a window whose rect misses the row can't reach it
            // (saves a DWM call per window on every drag step).
            let mut wr = RECT::default();
            if GetWindowRect(h, &mut wr).is_err() || wr.top > row || wr.bottom <= row {
                continue;
            }
            let Some(f) = frame_of(h) else { continue };
            if f.top > row || f.bottom <= row {
                continue;
            }
            let class = crate::system::sysinfo::class_name(h);
            if class == "Progman" || class == "WorkerW" {
                break;
            }
            if class.starts_with("VirtualDesktop") {
                continue;
            }
            if cloaked(h) {
                continue;
            }
            let (x0, x1) = (f.left.max(mon.left) - mon.left, f.right.min(mon.right) - mon.left);
            if x1 <= x0 {
                continue;
            }
            let vis = minus(x0, x1, &occ);
            add(&mut occ, x0, x1);
            if !own_occ && !vis.is_empty() {
                let spans_monitor = f.left <= mon.left && f.right >= mon.right;
                let kind = IsZoomed(h).as_bool() || IsWindowArranged(h).as_bool() || spans_monitor;
                if kind && f.top <= bottom + ATTACH_TOL {
                    out.push(Span { hwnd: h.0 as isize, frame: f, x0, x1, vis });
                }
            }
            if occ.len() == 1 && occ[0].0 <= 0 && occ[0].1 >= mon.right - mon.left {
                break;
            }
        }
    }
    (out, occ)
}

/// Does a window's top colour belong to the system appearance? Dark Mode takes colours white text
/// reads on (WCAG luminance <= 0.18), Light Mode the rest. Judged on the span's average colour.
pub fn fits_appearance(cols: &[Rgba], dark: bool) -> bool {
    if cols.is_empty() {
        return false;
    }
    let n = cols.len() as f32;
    let avg = cols.iter().fold([0f32; 4], |a, c| [a[0] + c[0] / n, a[1] + c[1] / n, a[2] + c[2] / n, 1.0]);
    (luminance(&avg) <= 0.18) == dark
}

/// One screen row (`w` px from `x`, at `y`) as sRGB bytes.
pub fn sample_row(x: i32, y: i32, w: i32) -> Option<Vec<[u8; 3]>> {
    if w <= 0 {
        return None;
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let mem = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -1,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let mut out = None;
        if let Ok(bmp) = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(mem, bmp.into());
            if BitBlt(mem, 0, 0, w, 1, Some(screen), x, y, SRCCOPY).is_ok() && !bits.is_null() {
                let px = std::slice::from_raw_parts(bits as *const u8, w as usize * 4);
                out = Some(px.chunks_exact(4).map(|c| [c[2], c[1], c[0]]).collect());
            }
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
        }
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        out
    }
}

/// The colours of one window's columns `x0..x1` from the sampled row (monitor-relative `px`).
/// Mostly one colour (a caption, a tab strip) -> that colour everywhere, also under whatever
/// covers part of it. Otherwise its top row, with covered columns filled in and blurred sideways
/// (`radius` px), so the window seems to run on under the bar.
pub fn span_colors(px: &[[u8; 3]], sp: &Span, radius: i32) -> Vec<Rgba> {
    let n = (sp.x1 - sp.x0).max(0) as usize;
    let mut hist: std::collections::HashMap<u16, (u32, [u32; 3])> = std::collections::HashMap::new();
    let mut total = 0u32;
    for &(a, b) in &sp.vis {
        for x in a.max(0)..b.min(px.len() as i32) {
            let c = px[x as usize];
            let key = ((c[0] as u16 >> 4) << 8) | ((c[1] as u16 >> 4) << 4) | (c[2] as u16 >> 4);
            let e = hist.entry(key).or_insert((0, [0; 3]));
            e.0 += 1;
            for i in 0..3 {
                e.1[i] += c[i] as u32;
            }
            total += 1;
        }
    }
    let Some((&best, &(cnt, sum))) = hist.iter().max_by_key(|(_, (c, _))| *c) else {
        return Vec::new();
    };
    // The exact colour most used inside the winning bucket (a caption is one exact colour; the
    // bucket average would mix in its anti-aliased neighbours and leave a visible seam).
    let mut exact: std::collections::HashMap<[u8; 3], u32> = std::collections::HashMap::new();
    for &(a, b) in &sp.vis {
        for x in a.max(0)..b.min(px.len() as i32) {
            let c = px[x as usize];
            if ((c[0] as u16 >> 4) << 8) | ((c[1] as u16 >> 4) << 4) | (c[2] as u16 >> 4) == best {
                *exact.entry(c).or_insert(0) += 1;
            }
        }
    }
    let dom: Rgba = match exact.iter().max_by_key(|(_, n)| **n) {
        Some((c, n)) if *n * 10 >= cnt * 3 => [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, 1.0],
        _ => [sum[0] as f32 / cnt as f32 / 255.0, sum[1] as f32 / cnt as f32 / 255.0, sum[2] as f32 / cnt as f32 / 255.0, 1.0],
    };
    if cnt as f32 >= total as f32 * 0.6 {
        return vec![dom; n];
    }
    // Edge extension: visible columns keep their pixel, covered ones take the dominant colour.
    let mut row: Vec<[f32; 3]> = vec![[dom[0], dom[1], dom[2]]; n];
    for &(a, b) in &sp.vis {
        for x in a.max(sp.x0)..b.min(sp.x1).min(px.len() as i32) {
            let c = px[x as usize];
            row[(x - sp.x0) as usize] = [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0];
        }
    }
    // Three box passes ~ a Gaussian; edges clamp to the window's own columns.
    let r = radius.max(1) as usize;
    for _ in 0..3 {
        let mut pre = vec![[0f32; 3]; n + 1];
        for i in 0..n {
            for k in 0..3 {
                pre[i + 1][k] = pre[i][k] + row[i][k];
            }
        }
        for i in 0..n {
            let (lo, hi) = (i.saturating_sub(r), (i + r + 1).min(n));
            let c = (hi - lo) as f32;
            for k in 0..3 {
                row[i][k] = (pre[hi][k] - pre[lo][k]) / c;
            }
        }
    }
    row.into_iter().map(|c| [c[0], c[1], c[2], 1.0]).collect()
}

/// Relative luminance (WCAG) of an sRGB colour.
pub fn luminance(c: &Rgba) -> f32 {
    let lin = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_math() {
        let mut occ = Vec::new();
        add(&mut occ, 10, 20);
        add(&mut occ, 15, 30);
        add(&mut occ, 50, 60);
        assert_eq!(occ, vec![(10, 30), (50, 60)]);
        assert_eq!(minus(0, 100, &occ), vec![(0, 10), (30, 50), (60, 100)]);
        assert_eq!(minus(12, 28, &occ), vec![]);
    }

    #[test]
    fn appearance() {
        let white = vec![[0.95, 0.95, 0.95, 1.0]; 8];
        let black = vec![[0.03, 0.03, 0.05, 1.0]; 8];
        assert!(!fits_appearance(&white, true) && fits_appearance(&white, false));
        assert!(fits_appearance(&black, true) && !fits_appearance(&black, false));
    }

    #[test]
    fn solid_and_extended() {
        let sp = Span { hwnd: 1, frame: RECT::default(), x0: 0, x1: 10, vis: vec![(0, 10)] };
        let mut px = vec![[8u8, 7, 12]; 10];
        px[3] = [200, 0, 0];
        let c = span_colors(&px, &sp, 2);
        assert_eq!(c.len(), 10);
        assert!((c[3][0] - 8.0 / 255.0).abs() < 1e-3, "solid wins over one odd pixel");
        let stripes: Vec<[u8; 3]> = (0..10).map(|i| if i % 2 == 0 { [0, 0, 0] } else { [255, 255, 255] }).collect();
        let c = span_colors(&stripes, &sp, 2);
        assert!(c.iter().all(|p| p[0] > 0.2 && p[0] < 0.8), "mixed edge is blurred");
    }
}
