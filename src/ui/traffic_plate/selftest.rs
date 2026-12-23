//! `--traffic-test`: the plates on test windows of our own (development builds only).

use super::*;

/// The plate of `target`: its window, how many presents / moves it made, its last pixels and patch.
#[cfg(aroot_dev)]
type PlateSnap = (HWND, u32, Option<Snapshot>, Option<t::Patch>);

#[cfg(aroot_dev)]
fn snapshot(target: HWND) -> Option<PlateSnap> {
    LIST.with(|l| {
        let l = l.try_borrow().ok()?;
        let h = l.iter().find(|h| h.target == target.0 as isize)?;
        let s = h.shared.snap.lock().ok()?;
        Some((HWND(h.shared.hwnd.load(SeqCst) as *mut _), s.0, s.1.clone(), s.2))
    })
}

#[cfg(aroot_dev)]
unsafe fn pump() {
    let mut msg = MSG::default();
    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

/// Pump our own test windows' messages (the plates' probes reach them) until `done` or 2 s.
#[cfg(aroot_dev)]
unsafe fn wait(mut done: impl FnMut() -> bool) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(2) {
        pump();
        if done() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    false
}

/// Pump for `ms` (the plates' late re-reads of the title bar happen meanwhile).
#[cfg(aroot_dev)]
unsafe fn idle(ms: u64) {
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_millis(ms) {
        pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// The test window with a self-drawn title bar: its client area covers the caption, it paints
/// its own coloured gradient title bar (32 pt) and answers the caption button codes over its
/// own three 46 pt buttons (white glyphs: any that peeks out shows).
#[cfg(aroot_dev)]
static CUSTOM_DARK: AtomicBool = AtomicBool::new(false);
#[cfg(aroot_dev)]
static CUSTOM_ACTIVE: AtomicBool = AtomicBool::new(true);

/// The self-drawn title bar's gradient (top, bottom) for its state.
#[cfg(aroot_dev)]
fn custom_bar() -> (u32, u32) {
    match (CUSTOM_DARK.load(SeqCst), CUSTOM_ACTIVE.load(SeqCst)) {
        (false, true) => (0x5B8DEF, 0x3D6FD8),
        (false, false) => (0xA9BEE6, 0x97AFDD),
        (true, true) => (0x6A2C91, 0x4B1D6B),
        (true, false) => (0x3E3345, 0x322A38),
    }
}

#[cfg(aroot_dev)]
unsafe extern "system" fn custom_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let dpi = GetDpiForWindow(h).max(96) as i32;
    let pt = |v: i32| v * dpi / 96;
    match m {
        WM_DPICHANGED => {
            take_suggested(h, l);
            return LRESULT(0);
        }
        WM_NCCALCSIZE if w.0 != 0 => {
            // Keep the side and bottom borders, take the caption into the client area.
            let p = &mut *(l.0 as *mut NCCALCSIZE_PARAMS);
            let top = p.rgrc[0].top;
            let r = DefWindowProcW(h, m, w, l);
            p.rgrc[0].top = top;
            return r;
        }
        WM_NCHITTEST => {
            let r = DefWindowProcW(h, m, w, l);
            if r.0 != 1 {
                return r;
            }
            let mut q = POINT { x: (l.0 & 0xFFFF) as i16 as i32, y: ((l.0 >> 16) & 0xFFFF) as i16 as i32 };
            let _ = ScreenToClient(h, &mut q);
            let mut rc = RECT::default();
            let _ = GetClientRect(h, &mut rc);
            if q.y < pt(32) {
                let from_right = rc.right - q.x;
                let code = match from_right / pt(46) {
                    0 => t::HT_CLOSE,
                    1 => t::HT_MAXBUTTON,
                    2 => t::HT_MINBUTTON,
                    _ => HT_CAPTION,
                };
                return LRESULT(code);
            }
            return r;
        }
        WM_PRINTCLIENT => {
            // PrintWindow (the test's screen stand-in) asks for the client area this way.
            paint_custom(h, HDC(w.0 as *mut _));
            return LRESULT(0);
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            paint_custom(h, dc);
            let _ = EndPaint(h, &ps);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(h, m, w, l)
}

/// The self-drawn test window's client area: body, gradient title bar, its own button glyphs.
#[cfg(aroot_dev)]
unsafe fn paint_custom(h: HWND, dc: HDC) {
    let dpi = GetDpiForWindow(h).max(96) as i32;
    let pt = |v: i32| v * dpi / 96;
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let cref = |c: u32| COLORREF(((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF));
    let fill = |r: RECT, c: u32| {
        let b = CreateSolidBrush(cref(c));
        FillRect(dc, &r, b);
        let _ = DeleteObject(b.into());
    };
    fill(rc, if CUSTOM_DARK.load(SeqCst) { 0x1A1A1A } else { 0xFFFFFF });
    let (a, b) = custom_bar();
    let bar = pt(32);
    for y in 0..bar {
        let t = y as f32 / (bar - 1).max(1) as f32;
        let ch = |sh: u32| {
            let (x, z) = (((a >> sh) & 0xFF) as f32, ((b >> sh) & 0xFF) as f32);
            ((x + (z - x) * t).round() as u32) << sh
        };
        fill(RECT { left: rc.left, top: y, right: rc.right, bottom: y + 1 }, ch(16) | ch(8) | ch(0));
    }
    // Its own buttons: white glyph boxes (what the plate has to cover).
    for i in 0..3 {
        let cx = rc.right - pt(46) * i - pt(23);
        fill(RECT { left: cx - pt(5), top: pt(15), right: cx + pt(5), bottom: pt(17) }, 0xFFFFFF);
    }
    // The motion test finds the window on the screen by these marks (left: magenta; right, just
    // below the title bar and the plate: cyan).
    fill(RECT { left: pt(MARK.0), top: pt(MARK.1), right: pt(MARK.0 + 6), bottom: pt(MARK.1 + 6) }, 0xFF00FF);
    fill(RECT { left: rc.right - pt(12), top: pt(44), right: rc.right - pt(6), bottom: pt(50) }, 0x00FFFF);
}

/// Where the self-drawn test window's magenta mark is (client pt).
#[cfg(aroot_dev)]
const MARK: (i32, i32) = (20, 8);

#[cfg(aroot_dev)]
unsafe extern "system" fn native_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_DPICHANGED {
        take_suggested(h, l);
        return LRESULT(0);
    }
    DefWindowProcW(h, m, w, l)
}

/// What a per-monitor aware app does on `WM_DPICHANGED`: take the suggested rect.
#[cfg(aroot_dev)]
unsafe fn take_suggested(h: HWND, l: LPARAM) {
    let r = &*(l.0 as *const RECT);
    let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
    // Everything is drawn for the new dpi.
    let _ = InvalidateRect(Some(h), None, true);
}

/// The see-through stand-in (Windows Terminal's acrylic over an animated wallpaper): its
/// self-drawn title bar is a gradient whose colours drift with this phase, with fixed grain.
#[cfg(aroot_dev)]
static GLASS_PHASE: AtomicU32 = AtomicU32::new(0);

/// The stand-in's title bar pixel at (x, y) of a bar `w` x `bar` px (0xRRGGBB).
#[cfg(aroot_dev)]
fn glass_px(x: i32, y: i32, w: i32, bar: i32, phase: u32) -> u32 {
    let t = phase as f32 * 0.9;
    let (fx, fy) = (x as f32 / w.max(1) as f32, y as f32 / bar.max(1) as f32);
    let grain = ((x as u32).wrapping_mul(73_856_093) ^ (y as u32).wrapping_mul(19_349_663)).wrapping_mul(2_654_435_761) >> 28;
    let n = (grain as f32 - 7.5) * 0.8;
    let ch = |k: f32| (105.0 + 60.0 * (t + k + fx * 1.3 + fy * 0.5).sin() + n).round().clamp(0.0, 255.0) as u32;
    ch(0.0) << 16 | ch(2.1) << 8 | ch(4.2)
}

#[cfg(aroot_dev)]
unsafe extern "system" fn glass_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_PRINTCLIENT => {
            paint_glass(h, HDC(w.0 as *mut _));
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            paint_glass(h, dc);
            let _ = EndPaint(h, &ps);
            LRESULT(0)
        }
        _ => custom_proc(h, m, w, l),
    }
}

/// The stand-in's client area: the self-drawn window's, with the drifting grainy title bar.
#[cfg(aroot_dev)]
unsafe fn paint_glass(h: HWND, dc: HDC) {
    paint_custom(h, dc);
    let dpi = GetDpiForWindow(h).max(96) as i32;
    let pt = |v: i32| v * dpi / 96;
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let (w, bar) = (rc.right, pt(32));
    if w <= 0 {
        return;
    }
    let phase = GLASS_PHASE.load(SeqCst);
    let mut px: Vec<u32> = (0..bar).flat_map(|y| (0..w).map(move |x| glass_px(x, y, w, bar, phase))).collect();
    // Its own buttons: white glyph boxes.
    for i in 0..3 {
        let cx = w - pt(46) * i - pt(23);
        for y in pt(15)..pt(17) {
            for x in cx - pt(5)..cx + pt(5) {
                px[(y * w + x) as usize] = 0xFFFFFF;
            }
        }
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -bar, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
        ..Default::default()
    };
    SetDIBitsToDevice(dc, 0, 0, w as u32, bar as u32, 0, 0, 0, bar as u32, px.as_ptr() as *const _, &bmi, DIB_RGB_COLORS);
}

/// The see-through stand-in with its plate now: PNGs (`traffic-glass-{name}.png` and the corner
/// blown up), (`texture_match`, presents so far, patch, frame, scale, PNG paths).
#[cfg(aroot_dev)]
type GlassShot = ((f32, f32), u32, t::Patch, RECT, f32, String);

#[cfg(aroot_dev)]
unsafe fn glass_shot(dir: &std::path::Path, win: HWND, name: &str) -> Option<GlassShot> {
    let (_, n, Some((ow, oh, px, opos)), Some(patch)) = snapshot(win)? else { return None };
    let mut wr = RECT::default();
    GetWindowRect(win, &mut wr).ok()?;
    let (ww, wh) = (wr.right - wr.left, wr.bottom - wr.top);
    let mut img = capture_with(win, ww, wh, 0);
    t::blit(&mut img, ww, opos.0 - wr.left, opos.1 - wr.top, &px, ow, oh);
    let frame = frame_rect(win).unwrap_or(wr);
    let l = t::layout(shown_dpi(win, &frame) as f32 / 96.0);
    let m = texture_match(&img, ww, (wr.left, wr.top), &patch, &l, &strip_rect(&patch, &l));
    let s = l.scale;
    let top = RECT { left: frame.left - wr.left, top: frame.top - wr.top, right: frame.right - wr.left, bottom: frame.top - wr.top + ((64.0 * s) as i32).min(wh) };
    let path = dir.join(format!("traffic-glass-{name}.png"));
    let _ = write_crop(&path, &img, ww, top, 1);
    let corner = RECT { left: patch.rect.left - wr.left - (40.0 * s) as i32, top: frame.top - wr.top - 2, right: frame.right - wr.left + 2, bottom: patch.rect.bottom - wr.top + (6.0 * s) as i32 };
    let zpath = dir.join(format!("traffic-glass-{name}-zoom.png"));
    let _ = write_crop(&zpath, &img, ww, corner, 4);
    Some((m, n, patch, frame, s, format!("{} {}", path.display(), zpath.display())))
}

/// A window position off every monitor and its nearest monitor's dpi.
#[cfg(aroot_dev)]
type Spot = ((i32, i32), u32);

/// Spots off every monitor whose nearest monitors differ in scale.
#[cfg(aroot_dev)]
unsafe fn dpi_spots(w: i32, h: i32) -> Option<(Spot, Spot)> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<RECT>);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(m, &mut mi).as_bool() {
            v.push(mi.rcMonitor);
        }
        TRUE
    }
    let mut mons: Vec<RECT> = Vec::new();
    let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut mons as *mut _ as isize));
    let vl = mons.iter().map(|m| m.left).min()?;
    let vt = mons.iter().map(|m| m.top).min()?;
    let vr = mons.iter().map(|m| m.right).max()?;
    let vb = mons.iter().map(|m| m.bottom).max()?;
    let mut spots = Vec::new();
    for m in &mons {
        for (x, y) in [(vr + 150, m.top + 10), (m.left + 10, vb + 150), (vl - 150 - w, m.top + 10), (m.left + 10, vt - 150 - h)] {
            let d = monitor_dpi(&RECT { left: x, top: y, right: x + w, bottom: y + h });
            spots.push(((x, y), d));
        }
    }
    let a = *spots.first()?;
    let b = *spots.iter().find(|s| s.1 != a.1)?;
    Some((a, b))
}

/// How closely the patch carries on a see-through title bar, in the composite `img` (`w` wide,
/// origin `o`): (largest difference of a row's mean colour between patch body and strip, the
/// smallest ratio of the patch's grain to the strip's). The lights, the feather and the rounded
/// corner are left out.
#[cfg(aroot_dev)]
fn texture_match(img: &[u32], w: i32, o: (i32, i32), p: &t::Patch, l: &Layout, strip: &RECT) -> (f32, f32) {
    let at = |x: i32, y: i32| img.get(((y - o.1) * w + (x - o.0)) as usize).copied().unwrap_or(0) & 0xFF_FFFF;
    let r = p.rect;
    let lights = RECT { left: r.left + p.lights.0 - 1, top: r.top + p.lights.1 - 1, right: r.left + p.lights.0 + l.w + 1, bottom: r.top + p.lights.1 + l.h + 1 };
    let stats = |xs: &mut dyn Iterator<Item = u32>| -> ([f32; 3], f32) {
        let v: Vec<u32> = xs.collect();
        let n = v.len().max(1) as f32;
        let mut mean = [0f32; 3];
        for c in &v {
            for (i, m) in mean.iter_mut().enumerate() {
                *m += ((c >> (16 - 8 * i)) & 0xFF) as f32 / n;
            }
        }
        let var = v.iter().map(|c| (0..3).map(|i| (((c >> (16 - 8 * i)) & 0xFF) as f32 - mean[i]).powi(2)).sum::<f32>()).sum::<f32>() / n;
        (mean, var.sqrt())
    };
    let (mut worst, mut grain) = (0f32, f32::MAX);
    let corner = p.radius.ceil() as i32 + 1;
    for y in r.top..r.bottom {
        let (sm, ss) = stats(&mut (strip.left..strip.right).map(|x| at(x, y)));
        let (pm, ps) = stats(&mut (r.left + p.feather..r.right - corner).filter(|&x| !(x >= lights.left && x < lights.right && y >= lights.top && y < lights.bottom)).map(|x| at(x, y)));
        worst = worst.max((0..3).map(|i| (sm[i] - pm[i]).abs()).fold(0.0, f32::max));
        if ss > 2.0 {
            grain = grain.min(ps / ss);
        }
    }
    (worst, if grain == f32::MAX { 1.0 } else { grain })
}

/// The whole window (its window rect) as the screen would show it, DWM's caption included.
#[cfg(aroot_dev)]
unsafe fn capture(win: HWND, w: i32, h: i32) -> Vec<u32> {
    capture_with(win, w, h, 2)
}

/// `flags` 2 (`PW_RENDERFULLCONTENT`): DWM's frame of the window, its caption included; 0: the
/// window paints itself into our DC now (`WM_PRINT` / `WM_PRINTCLIENT`).
#[cfg(aroot_dev)]
unsafe fn capture_with(win: HWND, w: i32, h: i32, flags: u32) -> Vec<u32> {
    use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
    let mut out = vec![0xFFFFFFFFu32; (w * h).max(1) as usize];
    let screen = GetDC(None);
    let mdc = CreateCompatibleDC(Some(screen));
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    if let Ok(bmp) = CreateDIBSection(Some(mdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
        let old = SelectObject(mdc, bmp.into());
        let _ = PrintWindow(win, mdc, PRINT_WINDOW_FLAGS(flags));
        std::ptr::copy_nonoverlapping(bits as *const u32, out.as_mut_ptr(), (w * h) as usize);
        SelectObject(mdc, old);
        let _ = DeleteObject(bmp.into());
    }
    let _ = DeleteDC(mdc);
    ReleaseDC(None, screen);
    for p in out.iter_mut() {
        *p |= 0xFF00_0000;
    }
    out
}

/// The title bar read from a capture of the (off-screen) window, as `grab` reads the screen.
#[cfg(aroot_dev)]
fn test_sampler(target: HWND, r: RECT) -> Option<Vec<u32>> {
    unsafe {
        let mut wr = RECT::default();
        GetWindowRect(target, &mut wr).ok()?;
        let (ww, wh) = (wr.right - wr.left, wr.bottom - wr.top);
        // DWM's frame of an off-screen window can lag a repaint of its client area: the
        // self-drawn window (whose title bar is client area) paints itself into the capture.
        let mut class = [0u16; 32];
        let n = GetClassNameW(target, &mut class).max(0) as usize;
        let own_bar = matches!(String::from_utf16_lossy(&class[..n.min(32)]).as_str(), "ArootTrafficCustom" | "ArootTrafficGlass");
        let img = capture_with(target, ww, wh, if own_bar { 0 } else { 2 });
        let mut out = Vec::with_capacity(((r.right - r.left) * (r.bottom - r.top)).max(0) as usize);
        for y in r.top..r.bottom {
            for x in r.left..r.right {
                let (cx, cy) = (x - wr.left, y - wr.top);
                if cx < 0 || cy < 0 || cx >= ww || cy >= wh {
                    return None;
                }
                out.push(img[(cy * ww + cx) as usize] & 0xFF_FFFF);
            }
        }
        Some(out)
    }
}

/// Write `px` (`w` wide) cropped to `r` and blown up `zoom` times (nearest: every device pixel
/// shows).
#[cfg(aroot_dev)]
fn write_crop(path: &std::path::Path, px: &[u32], w: i32, r: RECT, zoom: i32) -> bool {
    let h = px.len() as i32 / w.max(1);
    let (cw, ch) = ((r.right - r.left) * zoom, (r.bottom - r.top) * zoom);
    if cw <= 0 || ch <= 0 {
        return false;
    }
    let mut out = Vec::with_capacity((cw * ch) as usize);
    for y in 0..ch {
        for x in 0..cw {
            let (sx, sy) = (r.left + x / zoom, r.top + y / zoom);
            out.push(if sx >= 0 && sy >= 0 && sx < w && sy < h { px[(sy * w + sx) as usize] | 0xFF00_0000 } else { 0xFFFF00FF });
        }
    }
    crate::ui::gfx::write_png(path, cw as u32, ch as u32, &out, false).is_ok()
}

/// How far the patch's opaque body (outside the lights) differs from the title bar just left of
/// it, row by row, in the composite `img` (`w` wide, origin `o` = window rect's top-left):
/// the largest channel difference. 0..3 = no visible seam.
#[cfg(aroot_dev)]
fn seam(img: &[u32], w: i32, o: (i32, i32), p: &t::Patch, l: &Layout) -> i32 {
    let r = p.rect;
    let at = |x: i32, y: i32| img.get(((y - o.1) * w + (x - o.0)) as usize).copied().unwrap_or(0);
    let lights = RECT { left: r.left + p.lights.0 - 1, top: r.top + p.lights.1 - 1, right: r.left + p.lights.0 + l.w + 1, bottom: r.top + p.lights.1 + l.h + 1 };
    let mut worst = 0;
    for y in r.top..r.bottom {
        let reference = at(r.left - 4, y);
        for x in r.left..r.right - p.radius.ceil() as i32 - 1 {
            if x >= lights.left && x < lights.right && y >= lights.top && y < lights.bottom {
                continue;
            }
            worst = worst.max(diff(at(x, y), reference));
        }
    }
    worst
}

/// A Windows 11 window's top-right corner drawn by hand at `scale` (gradient title bar 32 pt,
/// 1 px border, rounded or square, the native buttons' glyphs), with the plate's patch on it:
/// the shape checked without any window. (pixels, width, patch).
#[cfg(aroot_dev)]
fn synthetic(scale: f32, zoomed: bool, look: Look) -> (Vec<u32>, i32, t::Patch) {
    let pt = |v: f32| (v * scale).round() as i32;
    let (w, h) = (pt(260.0), pt(56.0));
    let frame = RECT { left: 0, top: pt(8.0), right: w - pt(8.0), bottom: h };
    let sh = t::shape(scale, None, zoomed, false);
    let bar = pt(32.0);
    let (a, b) = (0x5B8DEFu32, 0x3D6FD8u32);
    let mut img = vec![0xFF80_8080u32; (w * h) as usize];
    let outer = sh.radius;
    for y in frame.top..frame.bottom {
        for x in frame.left..frame.right {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // Coverage of the window's rounded top-right corner and its distance from the edge.
            let (cx, cy) = (frame.right as f32 - outer, frame.top as f32 + outer);
            let edge = if outer > 0.0 && fx > cx && fy < cy { outer - ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() } else { (frame.right as f32 - fx).min(fy - frame.top as f32) + 0.5 };
            let cover = (edge + 0.5).clamp(0.0, 1.0);
            if cover <= 0.0 {
                continue;
            }
            let ry = y - frame.top;
            let c = if ry < bar {
                let t = ry as f32 / (bar - 1) as f32;
                let ch = |s: u32| ((((a >> s) & 0xFF) as f32 + (((b >> s) & 0xFF) as f32 - ((a >> s) & 0xFF) as f32) * t).round() as u32) << s;
                ch(16) | ch(8) | ch(0)
            } else {
                0xFFFFFF
            };
            // The 1 px border (not when maximised).
            let c = if !zoomed && edge < 1.0 { 0x7A9AD8 } else { c };
            let src = 0xFF00_0000 | c;
            let d = img[(y * w + x) as usize];
            let mixc = |s: u32| ((((src >> s) & 0xFF) as f32 * cover + ((d >> s) & 0xFF) as f32 * (1.0 - cover)).round() as u32) << s;
            img[(y * w + x) as usize] = 0xFF00_0000 | mixc(16) | mixc(8) | mixc(0);
        }
    }
    // Native buttons: 46 pt each, white glyph bars.
    let bw = pt(46.0);
    for i in 0..3 {
        let cx = frame.right - bw * i - bw / 2;
        for y in frame.top + pt(15.0)..frame.top + pt(16.0) + 1 {
            for x in cx - pt(5.0)..cx + pt(5.0) {
                img[(y * w + x) as usize] = 0xFFFFFFFF;
            }
        }
    }
    let l = t::layout(scale);
    let group = RECT { left: frame.right - 3 * bw, top: frame.top, right: frame.right, bottom: frame.top + bar };
    let p = t::patch(&frame, &group, &l, sh).expect("synthetic patch");
    let rows: Vec<u32> = (0..p.rect.bottom - p.rect.top)
        .map(|y| {
            let yy = p.rect.top + y;
            img[(yy * w + p.rect.left - pt(4.0)) as usize] & 0xFF_FFFF
        })
        .collect();
    let (pw, ph) = (p.rect.right - p.rect.left, p.rect.bottom - p.rect.top);
    let mut px = t::render_patch(pw, ph, &rows, p.feather, p.radius);
    t::blit(&mut px, pw, p.lights.0, p.lights.1, &t::render(&l, look), l.w, l.h);
    t::blit(&mut img, w, p.rect.left, p.rect.top, &px, pw, ph);
    (img, w, p)
}

/// `aroot --traffic-test [dir]`: two test windows of our own (off-screen, never activated), one
/// with a native caption (light and dark) and one drawing its own gradient title bar with
/// caption buttons at the right. Each gets its plate through the real path (own thread, owned
/// window, hooks, button bounds / probes, title bar read from a capture of the window) in the
/// active, inactive and hover looks; PNGs (PrintWindow of our window + the plate's pixels, and
/// the corner blown up), hand-drawn corners at 100/125/150/200 %, traffic-test.txt. No other
/// window is touched.
#[cfg(aroot_dev)]
pub fn self_test(dir: &std::path::Path) -> String {
    let _ = std::fs::create_dir_all(dir);
    let mut out = Vec::new();
    let mut fails = 0;
    let mut check = |ok: bool, what: String, out: &mut Vec<String>| {
        if !ok {
            fails += 1;
        }
        out.push(format!("{} {what}", if ok { "PASS" } else { "FAIL" }));
    };
    unsafe {
        // PNGs go through WIC.
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // The hand-drawn corners: shape and placement at every scale, no window needed.
        for s in [1.0f32, 1.25, 1.5, 2.0] {
            for (state, zoomed, look) in [("round", false, Look { active: true, ..Look::default() }), ("round-hover", false, Look { active: true, hover: true, ..Look::default() }), ("maximised", true, Look::default())] {
                let (img, w, p) = synthetic(s, zoomed, look);
                let l = t::layout(s);
                let path = dir.join(format!("traffic-synth-{}-{state}.png", (s * 100.0) as i32));
                let crop = RECT { left: p.rect.left - (24.0 * s) as i32, top: 0, right: w, bottom: p.rect.bottom + (6.0 * s) as i32 };
                check(write_crop(&path, &img, w, crop, 4), format!("wrote {}", path.display()), &mut out);
                let sm = seam(&img, w, (0, 0), &p, &l);
                check(sm <= 3, format!("synthetic {s} {state}: seam {sm}"), &mut out);
            }
        }
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let classes: [(PCWSTR, WNDPROC); 3] = [(w!("ArootTrafficNative"), Some(native_proc)), (w!("ArootTrafficCustom"), Some(custom_proc)), (w!("ArootTrafficGlass"), Some(glass_proc))];
        for (name, proc_) in classes {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: proc_,
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as *mut _),
                lpszClassName: name,
                ..Default::default()
            };
            RegisterClassExW(&wc);
        }
        // Off every monitor: nothing appears on the screen.
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXVIRTUALSCREEN) + 200;
        let mk = |class: PCWSTR, title: PCWSTR, y: i32| CreateWindowExW(WINDOW_EX_STYLE(0), class, title, WS_OVERLAPPEDWINDOW, vx, y, 900, 300, None, None, Some(hinst.into()), None);
        let (Ok(native), Ok(custom)) = (mk(w!("ArootTrafficNative"), w!("Traffic lights test \u{2014} Documents"), 100), mk(w!("ArootTrafficCustom"), w!("Self-drawn title bar"), 500)) else {
            return "FAIL cannot create the test windows".into();
        };
        for w in [native, custom] {
            let _ = SetWindowPos(w, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            let _ = ShowWindow(w, SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(w);
        }
        pump();
        out.push(format!("test windows at {} dpi", GetDpiForWindow(native)));
        if let Ok(mut g) = SAMPLER.lock() {
            *g = Some(test_sampler);
        }
        // An older Aroot's tint on the native window: put back when its plate starts.
        winstyle::set(native, winstyle::ATTR_CAPTION, 0x00E9E9E9);
        let _ = SetPropW(native, PROP, Some(HANDLE(std::ptr::dangling_mut())));
        let cases = [("active", true, false, false), ("inactive", false, false, false), ("hover", true, false, true), ("dark", true, true, false), ("inactive-dark", false, true, false)];
        for (case, active, dark, hover) in cases {
            CUSTOM_DARK.store(dark, SeqCst);
            CUSTOM_ACTIVE.store(active, SeqCst);
            winstyle::set(native, winstyle::ATTR_DARK, dark as u32);
            for w in [native, custom] {
                // Our own windows only: drawn active / inactive without taking the focus.
                SendMessageW(w, WM_NCACTIVATE, Some(WPARAM(active as usize)), Some(LPARAM(0)));
                let _ = RedrawWindow(Some(w), None, None, RDW_INVALIDATE | RDW_FRAME | RDW_UPDATENOW | RDW_ERASE);
            }
            idle(120);
            let before: Vec<u32> = [native, custom].iter().map(|&w| snapshot(w).map_or(0, |s| s.1)).collect();
            let want = Want { active, dark, suspended: false, hover };
            sync(&[(native, Kind::Native, want), (custom, Kind::SelfDrawn, want)]);
            let ok = wait(|| [native, custom].iter().zip(&before).all(|(&w, &b)| snapshot(w).is_some_and(|s| s.1 != b && s.2.is_some())));
            if !ok {
                check(false, format!("{case}: plates did not present"), &mut out);
                continue;
            }
            // The plates read the title bar again a little later (as after a real activation).
            idle(250 + REST_MS as u64);
            for (label, win) in [("native", native), ("selfdrawn", custom)] {
                let Some((plate, _, Some((ow, oh, px, opos)), Some(patch))) = snapshot(win) else {
                    check(false, format!("{label} {case}: no plate"), &mut out);
                    continue;
                };
                let mut wr = RECT::default();
                let _ = GetWindowRect(win, &mut wr);
                let (ww, wh) = (wr.right - wr.left, wr.bottom - wr.top);
                let mut img = capture(win, ww, wh);
                t::blit(&mut img, ww, opos.0 - wr.left, opos.1 - wr.top, &px, ow, oh);
                let frame = frame_rect(win).unwrap_or(wr);
                let dpi = GetDpiForWindow(win).max(96);
                let l = t::layout(dpi as f32 / 96.0);
                let strip = RECT { left: frame.left - wr.left, top: frame.top - wr.top, right: frame.right - wr.left, bottom: frame.top - wr.top + (64 * dpi as i32 / 96).min(wh) };
                let path = dir.join(format!("traffic-{label}-{case}.png"));
                check(write_crop(&path, &img, ww, strip, 1), format!("wrote {} plate {ow}x{oh} at {opos:?}", path.display()), &mut out);
                let corner = RECT { left: patch.rect.left - wr.left - (24 * dpi as i32 / 96), top: frame.top - wr.top - 2, right: frame.right - wr.left + 2, bottom: patch.rect.bottom - wr.top + (6 * dpi as i32 / 96) };
                let zpath = dir.join(format!("traffic-{label}-{case}-zoom.png"));
                check(write_crop(&zpath, &img, ww, corner, 4), format!("wrote {}", zpath.display()), &mut out);
                let sm = seam(&img, ww, (wr.left, wr.top), &patch, &l);
                check(sm <= 3, format!("{label} {case}: patch matches the title bar (largest channel difference {sm})"), &mut out);
                let zoom_right = patch.rect.left + patch.lights.0 + l.w - l.pad;
                check(frame.right - zoom_right == (12.0 * l.scale).round() as i32, format!("{label} {case}: zoom light {} px from the right edge", frame.right - zoom_right), &mut out);
                if case == "active" {
                    if win == native {
                        check(GetWindow(plate, GW_OWNER).ok() == Some(win), format!("{label}: the plate is owned by its window"), &mut out);
                    } else {
                        // Title bar in its client area, per-monitor v2: a child plate.
                        check(GetAncestor(plate, GA_PARENT) == win && GetWindowLongW(plate, GWL_STYLE) as u32 & WS_CHILD.0 != 0, format!("{label}: the plate is a child of its window"), &mut out);
                    }
                    check(GetWindowThreadProcessId(plate, None) != GetWindowThreadProcessId(win, None), format!("{label}: the plate runs on a thread of its own"), &mut out);
                    check(GetWindowLongW(plate, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE.0 != 0, format!("{label}: never activated"), &mut out);
                    // Windows' buttons covered whole, with the margin: nothing of them peeks out.
                    let g = if win == native {
                        t::button_bounds(native)
                    } else {
                        let s = dpi as i32;
                        let mut rc = RECT::default();
                        let _ = GetClientRect(custom, &mut rc);
                        let mut o = POINT::default();
                        let _ = ClientToScreen(custom, &mut o);
                        Some(RECT { left: o.x + rc.right - 3 * (46 * s / 96), top: o.y, right: o.x + rc.right, bottom: o.y + 32 * s / 96 })
                    };
                    let r = patch.rect;
                    let covered = g.is_some_and(|g| r.left + patch.feather < g.left && r.bottom > g.bottom && r.top <= g.top.max(frame.top) + 1 && r.right >= g.right.min(frame.right) - 1);
                    check(covered, format!("{label}: buttons {g:?} covered by {r:?} (feather {})", patch.feather), &mut out);
                }
            }
        }
        // A see-through title bar (Windows Terminal's acrylic over a moving wallpaper): the patch
        // is tiled from the strip's own pixels and follows what shows through, at most 15 Hz.
        if let Ok(glass) = mk(w!("ArootTrafficGlass"), w!("Translucent title bar"), 900) {
            let _ = SetWindowPos(glass, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            let _ = ShowWindow(glass, SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(glass);
            // Acrylic, as the app would ask DWM (our own window).
            let v = 3u32;
            let _ = DwmSetWindowAttribute(glass, DWMWINDOWATTRIBUTE(38), &v as *const _ as *const _, 4);
            GLASS_PHASE.store(0, SeqCst);
            let want = Want { active: true, ..Want::default() };
            let all = [(native, Kind::Native, want), (custom, Kind::SelfDrawn, want), (glass, Kind::SelfDrawn, want)];
            sync(&all);
            let shown = wait(|| snapshot(glass).is_some_and(|s| s.2.is_some()));
            idle(350);
            let plate_of = |w: HWND| snapshot(w).map(|s| s.0).unwrap_or_default();
            check(shown && crate::ui::liquid::dev_watched(plate_of(glass)), "glass: the translucent title bar's strip is watched".into(), &mut out);
            check(!crate::ui::liquid::dev_watched(plate_of(native)) && !crate::ui::liquid::dev_watched(plate_of(custom)), "opaque title bars: not watched (one-shot reads)".into(), &mut out);
            let strip_now = || snapshot(glass).and_then(|s| s.3).map(|p| strip_rect(&p, &t::layout(shown_dpi(glass, &frame_rect(glass).unwrap_or_default()) as f32 / 96.0)));
            match glass_shot(dir, glass, "a") {
                Some(((m, g), _, _, _, _, paths)) => check(m <= 3.0 && g >= 0.5, format!("glass: patch carries the title bar on (row mean diff {m:.1}, grain ratio {g:.2}) {paths}"), &mut out),
                None => check(false, "glass: no plate".into(), &mut out),
            }
            // What shows through changes: the capture reports the strip dirty.
            let c0 = snapshot(glass).map_or(0, |s| s.1);
            GLASS_PHASE.store(3, SeqCst);
            let _ = RedrawWindow(Some(glass), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
            if let Some(r) = strip_now() {
                crate::ui::liquid::dev_dirty(&[r]);
            }
            let followed = wait(|| snapshot(glass).is_some_and(|s| s.1 != c0));
            idle(120);
            match glass_shot(dir, glass, "b") {
                Some(((m, g), _, _, _, _, paths)) => check(followed && m <= 3.0 && g >= 0.5, format!("glass: follows a change behind it (row mean diff {m:.1}, grain ratio {g:.2}) {paths}"), &mut out),
                None => check(false, "glass: no plate after the change".into(), &mut out),
            }
            // A burst (an animated wallpaper): at most 15 re-reads a second, the last one kept.
            let c0 = snapshot(glass).map_or(0, |s| s.1);
            let start = std::time::Instant::now();
            for i in 0..30u32 {
                GLASS_PHASE.store(4 + i, SeqCst);
                let _ = RedrawWindow(Some(glass), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
                if let Some(r) = strip_now() {
                    crate::ui::liquid::dev_dirty(&[r]);
                }
                idle(10);
            }
            let ms = start.elapsed().as_millis() as u32;
            idle(250);
            let n = snapshot(glass).map_or(0, |s| s.1).wrapping_sub(c0);
            let most = ms / crate::ui::liquid::WATCH_GAP_MS + 3;
            check(n >= 2 && n <= most, format!("glass: {n} redraws for 30 changes in {ms} ms (at most {most})"), &mut out);
            match glass_shot(dir, glass, "c") {
                Some(((m, _), _, _, _, _, _)) => check(m <= 3.0, format!("glass: the last change is shown (row mean diff {m:.1})"), &mut out),
                None => check(false, "glass: no plate after the burst".into(), &mut out),
            }
            // Onto a monitor of another scale (off-screen spots nearest to each): the plate
            // follows, re-asks the buttons and is laid out at the new scale.
            let mut wr = RECT::default();
            let _ = GetWindowRect(glass, &mut wr);
            match dpi_spots(wr.right - wr.left, wr.bottom - wr.top) {
                None => out.push("SKIP dpi move: no two monitors of different scale".into()),
                Some((a, b)) => {
                    for (tag, ((x, y), d)) in [("dpi-a", a), ("dpi-b", b), ("dpi-back", a)] {
                        let p0 = snapshot(glass).and_then(|s| s.3);
                        let _ = SetWindowPos(glass, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                        let _ = RedrawWindow(Some(glass), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
                        let _ = wait(|| snapshot(glass).and_then(|s| s.3) != p0);
                        idle(500);
                        let wdpi = GetDpiForWindow(glass);
                        let Some(((m, _), _, patch, frame, s, paths)) = glass_shot(dir, glass, tag) else {
                            check(false, format!("{tag}: no plate at {d} dpi"), &mut out);
                            continue;
                        };
                        let visible = snapshot(glass).is_some_and(|q| IsWindowVisible(q.0).as_bool());
                        let l = t::layout(s);
                        let zoom_right = patch.rect.left + patch.lights.0 + l.w - l.pad;
                        let pt = |v: i32| v * wdpi as i32 / 96;
                        let mut rc = RECT::default();
                        let _ = GetClientRect(glass, &mut rc);
                        let mut o = POINT::default();
                        let _ = ClientToScreen(glass, &mut o);
                        let g = RECT { left: o.x + rc.right - 3 * pt(46), top: o.y, right: o.x + rc.right, bottom: o.y + pt(32) };
                        let r = patch.rect;
                        let covered = r.left + patch.feather < g.left && r.bottom > g.bottom && r.top <= g.top.max(frame.top) + 1 && r.right >= g.right.min(frame.right) - 1;
                        check(
                            visible && covered && (s * 96.0).round() as u32 == wdpi && frame.right - zoom_right == (12.0 * s).round() as i32 && m <= 3.0,
                            format!("{tag}: nearest monitor {d} dpi, window {wdpi} dpi (lights at the window's): shown {visible}, buttons {g:?} covered by {r:?}: {covered}, zoom light {} px from the right, row mean diff {m:.1} {paths}", frame.right - zoom_right),
                            &mut out,
                        );
                    }
                }
            }
            sync(&all[..2]);
            let _ = DestroyWindow(glass);
            idle(50);
        }
        // RemovePropW may be refused from another thread; the colour going back is what counts.
        let cap = winstyle::get(native, winstyle::ATTR_CAPTION);
        let unmarked = GetPropW(native, PROP).is_invalid();
        check(cap.is_none_or(|c| c != 0x00E9E9E9) || unmarked, format!("an older tint was put back (caption {cap:08X?}, unmarked {unmarked}); no colour set by the plates"), &mut out);
        // A move: the plate follows at once, moved, not redrawn.
        let s0 = snapshot(native);
        let p0 = s0.as_ref().and_then(|s| s.2.as_ref()).map(|s| s.3);
        let _ = SetWindowPos(native, None, vx + 40, 140, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        let moved = wait(|| snapshot(native).and_then(|s| s.2).map(|s| s.3) != p0);
        let p1 = snapshot(native).and_then(|s| s.2).map(|s| s.3);
        check(moved && p1.zip(p0).is_some_and(|(a, b)| a.0 - b.0 == 40), format!("the plate follows a move: {p0:?} -> {p1:?}"), &mut out);
        check(snapshot(native).is_some_and(|s| IsWindowVisible(s.0).as_bool()), "still shown after the move".into(), &mut out);
        // Suspended (game mode): both away.
        suspend_all();
        let away = wait(|| [native, custom].iter().all(|&w| snapshot(w).is_some_and(|s| !IsWindowVisible(s.0).as_bool())));
        check(away, "suspended: every plate hidden".into(), &mut out);
        destroy_all();
        check(count() == 0, "destroyed: no plates".into(), &mut out);
        // A plate goes with its window.
        sync(&[(custom, Kind::SelfDrawn, Want { active: true, ..Want::default() })]);
        let _ = wait(|| snapshot(custom).is_some_and(|s| s.2.is_some()));
        let _ = DestroyWindow(custom);
        let gone = wait(|| LIST.with(|l| l.borrow().iter().all(|h| h.shared.done.load(SeqCst))));
        check(gone, "the plate's thread ends with its window".into(), &mut out);
        destroy_all();
        if let Ok(mut g) = SAMPLER.lock() {
            *g = None;
        }
        let _ = DestroyWindow(native);
        // On the real screen: the plate during a fast drag, across monitors and back.
        if std::env::args().any(|a| a == "--no-screen") {
            out.push("SKIP motion test (--no-screen)".into());
        } else {
            for (ok, line) in motion_test(dir) {
                check(ok, line, &mut out);
            }
        }
    }
    out.push(if fails == 0 { "ALL PASS".into() } else { format!("{fails} FAIL") });
    out.join("\n")
}

/// What one captured frame of the motion test showed.
#[cfg(aroot_dev)]
#[derive(Clone, Copy, Debug, Default)]
struct Frame {
    /// The window's left mark (screen px), if on the screen.
    mark: Option<(i32, i32)>,
    /// The window's right mark's top-right (screen px).
    right: Option<(i32, i32)>,
    /// The close light's centre (screen px, x10 for sub-pixel), if on the screen.
    light: Option<(i32, i32)>,
    /// Pixels of the window's own button glyphs that show.
    native: i32,
    /// The patch's body just left of the close light against the title bar well left of the
    /// patch, same row: largest channel difference (a colour flash when large).
    seam: Option<i32>,
}

/// Find the mark, the close light and the button glyphs in a capture of `r`. `glyphs` = the
/// glyph centres relative to the mark at rest (for this window size).
#[cfg(aroot_dev)]
fn read_frame(r: RECT, px: &[u32], glyphs: &[(i32, i32)]) -> Frame {
    let w = r.right - r.left;
    let mut f = Frame::default();
    let (mut mx, mut my, mut mx1) = (i32::MAX, i32::MAX, i32::MIN);
    let (mut rx, mut ry) = (i32::MIN, i32::MAX);
    let (mut sx, mut sy, mut n) = (0i64, 0i64, 0i64);
    for (i, &c) in px.iter().enumerate() {
        let (x, y) = (r.left + i as i32 % w, r.top + i as i32 / w);
        if diff(c, 0xFF00FF) <= 6 {
            mx = mx.min(x);
            mx1 = mx1.max(x);
            my = my.min(y);
        } else if diff(c, 0x00FFFF) <= 6 {
            rx = rx.max(x);
            ry = ry.min(y);
        } else if diff(c, 0xFF5F57) <= 14 {
            sx += x as i64;
            sy += y as i64;
            n += 1;
        }
    }
    if mx != i32::MAX {
        f.mark = Some((mx, my));
    }
    if rx != i32::MIN {
        f.right = Some((rx, ry));
    }
    // The scale the screen shows the window at, from the mark (6 pt wide).
    if let (Some(l), true) = (f.light, mx != i32::MAX) {
        let s = (mx1 - mx + 1) as f32 / 6.0;
        let (lx, ly) = (l.0 / 10, l.1 / 10);
        let at = |x: i32| (x >= r.left && x < r.right && ly >= r.top && ly < r.bottom).then(|| px[((ly - r.top) * w + x - r.left) as usize] & 0xFF_FFFF);
        if let (Some(a), Some(b)) = (at(lx - (10.0 * s).round() as i32), at(lx - (100.0 * s).round() as i32)) {
            f.seam = Some(diff(a, b));
        }
    }
    if n >= 20 {
        f.light = Some(((sx * 10 / n) as i32, (sy * 10 / n) as i32));
    }
    if let Some((mx, my)) = f.mark {
        for &(gx, gy) in glyphs {
            for dx in -2..=2 {
                let (x, y) = (mx + gx + dx, my + gy);
                if x >= r.left && x < r.right && y >= r.top && y < r.bottom && px[((y - r.top) * w + x - r.left) as usize] & 0xFF_FFFF == 0xFF_FFFF {
                    f.native += 1;
                }
            }
        }
    }
    f
}

/// At rest: (light minus mark, x10), the window's glyphs relative to the mark, the capture
/// rect, the window's width.
#[cfg(aroot_dev)]
type Rest = ((i32, i32), Vec<(i32, i32)>, RECT, i32);

/// Two monitors of different scale side by side: (left one, right one).
#[cfg(aroot_dev)]
unsafe fn monitor_pair() -> Option<(RECT, RECT)> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<RECT>);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(m, &mut mi).as_bool() {
            v.push(mi.rcMonitor);
        }
        TRUE
    }
    let mut mons: Vec<RECT> = Vec::new();
    let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut mons as *mut _ as isize));
    for a in &mons {
        for b in &mons {
            if a.right == b.left && monitor_dpi(a) != monitor_dpi(b) && a.top.max(b.top) + 420 < a.bottom.min(b.bottom) {
                return Some((*a, *b));
            }
        }
    }
    None
}

/// `--traffic-test`, on the real screen: our own self-drawn test window (always on top, never
/// activated) is moved every step like a fast drag (16 px a step, a composition between steps),
/// across the boundary of two monitors of different scale and back, three times; each step the
/// screen is captured and the plate's close light is compared with where it belongs on the window
/// (measured at rest on each monitor). Child plate and owned plate, with and without a move loop.
/// Blink = a frame with the window but no plate; native = a frame where the window's own button
/// glyphs show.
#[cfg(aroot_dev)]
fn motion_test(dir: &std::path::Path) -> Vec<(bool, String)> {
    use windows::Win32::Graphics::Dwm::DwmFlush;
    let mut res = Vec::new();
    let mut log = String::from("mode,variant,step,x,mark_x,mark_y,err_px,blink,native,seam\n");
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let pair = monitor_pair();
        let (a, b) = match pair {
            Some(p) => p,
            None => {
                let m = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
                let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
                let _ = GetMonitorInfoW(m, &mut mi);
                res.push((true, "motion: no two monitors of different scale side by side: one monitor only".into()));
                (mi.rcMonitor, mi.rcMonitor)
            }
        };
        let (ww, wh) = (560, 200);
        let y = a.top.max(b.top) + 120;
        // Fully on the left monitor .. mostly on the right one (or along one monitor).
        let (x0, x1) = if pair.is_some() { (a.right - ww - 60, a.right + 40) } else { (a.left + 100, a.left + 500) };
        for owned in [false, true] {
            OWNED_ONLY.store(owned, SeqCst);
            let mode = if owned { "owned" } else { "child" };
            // Always on top (nothing of the desktop covers it), never activated.
            let Ok(win) = CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOACTIVATE, w!("ArootTrafficCustom"), w!("Motion test"), WS_OVERLAPPEDWINDOW, x0, y, ww, wh, None, None, Some(hinst.into()), None) else {
                res.push((false, format!("{mode}: cannot create the motion window")));
                continue;
            };
            CUSTOM_DARK.store(false, SeqCst);
            CUSTOM_ACTIVE.store(true, SeqCst);
            let _ = SetWindowPos(win, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            let _ = ShowWindow(win, SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(win);
            sync(&[(win, Kind::SelfDrawn, Want { active: true, ..Want::default() })]);
            let _ = wait(|| snapshot(win).is_some_and(|s| s.2.is_some()));
            idle(400);
            let child = snapshot(win).is_some_and(|s| GetWindowLongW(s.0, GWL_STYLE) as u32 & WS_CHILD.0 != 0);
            res.push((child != owned, format!("{mode}: the plate is a {} of its window", if child { "child" } else { "owned popup" })));
            // At rest on each monitor: where the light belongs relative to the mark, and the
            // window's own glyphs.
            let at_rest = |x: i32| -> Option<Rest> {
                let _ = SetWindowPos(win, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                let _ = RedrawWindow(Some(win), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
                idle(450);
                let _ = DwmFlush();
                let dpi = GetDpiForWindow(win) as i32;
                let pt = |v: i32| v * dpi / 96;
                let mut rc = RECT::default();
                let _ = GetClientRect(win, &mut rc);
                let mut wr = RECT::default();
                let _ = GetWindowRect(win, &mut wr);
                let r = RECT { left: wr.left - 40, top: wr.top - 20, right: wr.right + 80, bottom: wr.top + pt(60) };
                let px = screen_px(r, SRCCOPY | CAPTUREBLT)?;
                let f = read_frame(r, &px, &[]);
                let _ = write_crop(&dir.join(format!("traffic-motion-{}-rest-{x}.png", if OWNED_ONLY.load(SeqCst) { "owned" } else { "child" })), &px, r.right - r.left, RECT { left: 0, top: 0, right: r.right - r.left, bottom: r.bottom - r.top }, 1);
                let plate = snapshot(win).map(|s| s.0).unwrap_or_default();
                let mut pr = RECT::default();
                let _ = GetWindowRect(plate, &mut pr);
                if crate::util::debug() {
                    crate::util::log(&format!("motion rest {x}: {f:?} capture {r:?} plate visible {} at {pr:?} ex {:08X}", IsWindowVisible(plate).as_bool(), GetWindowLongW(plate, GWL_EXSTYLE)));
                }
                let (m, l) = (f.right?, f.light?);
                let glyphs = (0..3).map(|i| (rc.right - pt(46) * i - pt(23) - pt(MARK.0), pt(16) - pt(MARK.1))).collect();
                Some(((l.0 - m.0 * 10, l.1 - m.1 * 10), glyphs, r, wr.right - wr.left))
            };
            let ref_a = at_rest(x0);
            let ref_b = at_rest(x1);
            let (Some((ra, ga, shot_a, wa)), Some((rb, gb, _, wb))) = (ref_a.clone(), ref_b) else {
                res.push((false, format!("{mode}: the plate was not found on the screen at rest ({:?})", ref_a.map(|r| r.0))));
                sync(&[]);
                let _ = DestroyWindow(win);
                continue;
            };
            let _ = shot_a;
            for drag in [false, true] {
                let variant = if drag { "drag" } else { "set" };
                let _ = SetWindowPos(win, None, x0, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                idle(450);
                if drag {
                    // The move loop's start, as Windows announces it for a drag (our own window).
                    windows::Win32::UI::Accessibility::NotifyWinEvent(EVENT_SYSTEM_MOVESIZESTART, win, OBJID_WINDOW.0, 0);
                    idle(20);
                }
                let mut path: Vec<i32> = Vec::new();
                for _ in 0..3 {
                    path.extend((0..=(x1 - x0) / 16).map(|k| x0 + k * 16));
                    path.extend((0..=(x1 - x0) / 16).map(|k| x1 - k * 16));
                }
                let (mut frames, mut blinks, mut natives, mut worst, mut sum, mut off, mut unmeasured) = (0, 0, 0, 0f32, 0f32, 0, 0);
                let (mut flashes, mut worst_seam) = (0, 0);
                let mut worst_shot: Option<(RECT, Vec<u32>)> = None;
                for (k, &x) in path.iter().enumerate() {
                    let _ = SetWindowPos(win, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    pump();
                    let _ = DwmFlush();
                    let mut wr = RECT::default();
                    let _ = GetWindowRect(win, &mut wr);
                    // Tall enough for either scale (the screen may still show the last one).
                    let r = RECT { left: wr.left - 60, top: wr.top - 20, right: wr.right + 120, bottom: wr.top + 240 };
                    let Some(px) = screen_px(r, SRCCOPY | CAPTUREBLT) else { continue };
                    // The glyphs of the size the window has now (the screen may lag a frame).
                    let glyphs = if ((wr.right - wr.left) - wa).abs() <= ((wr.right - wr.left) - wb).abs() { &ga } else { &gb };
                    let f = read_frame(r, &px, glyphs);
                    let Some(m) = f.mark else {
                        off += 1;
                        continue;
                    };
                    frames += 1;
                    let err = f.light.zip(f.right).map(|(l, m)| {
                        let d = (l.0 - m.0 * 10, l.1 - m.1 * 10);
                        let e = |q: (i32, i32)| (((d.0 - q.0) as f32).powi(2) + ((d.1 - q.1) as f32).powi(2)).sqrt() / 10.0;
                        e(ra).min(e(rb))
                    });
                    let blink = f.light.is_none();
                    blinks += blink as i32;
                    natives += (f.native > 0) as i32;
                    let e = err.unwrap_or(0.0);
                    unmeasured += (err.is_none() && !blink) as i32;
                    let flash = f.seam.is_some_and(|d| d > 16);
                    flashes += flash as i32;
                    worst_seam = worst_seam.max(f.seam.unwrap_or(0));
                    sum += e;
                    if e > worst || (blink && worst_shot.is_none()) {
                        worst = worst.max(e);
                        worst_shot = Some((r, px));
                    }
                    log.push_str(&format!("{mode},{variant},{k},{x},{},{},{e:.1},{},{},{}\n", m.0, m.1, blink as i32, f.native, f.seam.unwrap_or(-1)));
                }
                if drag {
                    windows::Win32::UI::Accessibility::NotifyWinEvent(EVENT_SYSTEM_MOVESIZEEND, win, OBJID_WINDOW.0, 0);
                }
                idle(450);
                // At rest again: in place.
                let _ = DwmFlush();
                let mut wr = RECT::default();
                let _ = GetWindowRect(win, &mut wr);
                let r = RECT { left: wr.left - 40, top: wr.top - 20, right: wr.right + 80, bottom: wr.top + 240 };
                let end_px = screen_px(r, SRCCOPY | CAPTUREBLT);
                if let Some(px) = &end_px {
                    let _ = write_crop(&dir.join(format!("traffic-motion-{mode}-{variant}-end.png")), px, r.right - r.left, RECT { left: 0, top: 0, right: r.right - r.left, bottom: r.bottom - r.top }, 1);
                }
                let end = end_px.map(|px| read_frame(r, &px, &ga));
                let end_err = end.and_then(|f| Some((f.right?, f.light?))).map(|(m, l)| (((l.0 - m.0 * 10 - ra.0) as f32).powi(2) + ((l.1 - m.1 * 10 - ra.1) as f32).powi(2)).sqrt() / 10.0);
                if let Some((r, px)) = &worst_shot {
                    let _ = write_crop(&dir.join(format!("traffic-motion-{mode}-{variant}-worst.png")), px, r.right - r.left, RECT { left: 0, top: 0, right: r.right - r.left, bottom: r.bottom - r.top }, 1);
                }
                let mean = sum / frames.max(1) as f32;
                // Child: composed with the window (no lag); owned: a frame behind at most.
                let lag_ok = if owned { true } else { worst <= 2.0 };
                res.push((
                    frames > path.len() as i32 / 2 && blinks == 0 && flashes == 0 && lag_ok && end_err.is_some_and(|e| e <= 1.5),
                    format!("{mode} {variant}: {frames} frames ({off} without the window, {unmeasured} without the right mark): blink frames {blinks}, colour flashes {flashes} (largest seam {worst_seam}), frames with Windows' glyphs showing {natives}, light error mean {mean:.1} px max {worst:.1} px, at rest after {end_err:?} px"),
                ));
            }
            sync(&[]);
            let _ = DestroyWindow(win);
            idle(100);
        }
        OWNED_ONLY.store(false, SeqCst);
        let path = dir.join("traffic-motion.csv");
        let _ = std::fs::write(&path, log);
        res.push((true, format!("motion log {}", path.display())));
    }
    res
}
