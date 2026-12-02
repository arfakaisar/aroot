//! `--glass-peek <dir>` (hidden test flag): the DWM half of the glass can only be seen on
//! screen, so this shows a few sample glass shapes for under half a second near the
//! bottom-left screen corner and grabs that region of the screen.
//!
//! Safe to run while the user works: it only starts after 5 s without input, never takes the
//! focus (no-activate, click-through, topmost tool windows), sends no input, leaves the running
//! aroot instance alone, and drops the capture if any input arrives meanwhile.

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::ui::backdrop::{self, Backdrop, GlassHost, Look};
use crate::ui::gfx::*;

const CLASS: PCWSTR = w!("aroot.glasslab");

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    DefWindowProcW(h, m, w, l)
}

fn last_input() -> u32 {
    let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        let _ = GetLastInputInfo(&mut li);
    }
    li.dwTime
}

fn cpu_ms() -> f64 {
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe {
        let _ = GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u);
    }
    let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 10_000.0;
    t(k) + t(u)
}

fn pump(ms: u64) {
    let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while std::time::Instant::now() < end {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            MsgWaitForMultipleObjects(None, false, 10, QS_ALLINPUT);
        }
    }
}

/// Screen pixels (x, y, w, h) as an opaque PNG.
pub(crate) unsafe fn grab(x: i32, y: i32, w: i32, h: i32, path: &std::path::Path) -> Result<()> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    let screen = GetDC(None);
    let mem = CreateCompatibleDC(Some(screen));
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let bmp = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
    let old = SelectObject(mem, bmp.into());
    let _ = BitBlt(mem, 0, 0, w, h, Some(screen), x, y, SRCCOPY | CAPTUREBLT);
    let n = (w * h * 4) as usize;
    let data = std::slice::from_raw_parts_mut(bits as *mut u8, n);
    for px in data.chunks_mut(4) {
        px[3] = 255;
    }
    let copy = data.to_vec();
    SelectObject(mem, old);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(mem);
    ReleaseDC(None, screen);
    let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let b = wic.CreateBitmapFromMemory(w as u32, h as u32, &GUID_WICPixelFormat32bppBGRA, (w * 4) as u32, &copy)?;
    let stream = wic.CreateStream()?;
    stream.InitializeFromFilename(&HSTRING::from(path.as_os_str()), GENERIC_WRITE.0)?;
    let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
    enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
    let mut frame = None;
    enc.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
    let frame = frame.ok_or(Error::from(E_FAIL))?;
    frame.Initialize(None)?;
    frame.WriteSource(&b, std::ptr::null())?;
    frame.Commit()?;
    enc.Commit()
}

struct Sample {
    host: GlassHost,
    fg: HWND,
    surf: Surface,
}

/// Returns a report line per step; the PNGs go to `dir` (`peek-under.png`, `peek-glass.png`).
/// `scale`: draw as if at this DPI scale (100/125/150% checks on any monitor).
pub fn peek(dir: &std::path::Path, scale: Option<f32>, liquid: bool) -> String {
    let mut log = String::new();
    let _ = std::fs::create_dir_all(dir);
    let idle = unsafe { GetTickCount() }.wrapping_sub(last_input());
    if idle < 5000 {
        return format!("user active (idle {idle} ms): skipped\n");
    }
    let r = unsafe { run(dir, scale, liquid, &mut log) };
    if let Err(e) = r {
        log.push_str(&format!("error: {e:?}\n"));
    }
    log
}

unsafe fn run(dir: &std::path::Path, scale: Option<f32>, liquid: bool, log: &mut String) -> Result<()> {
    let hinst = GetModuleHandleW(None)?;
    let wc = WNDCLASSEXW { cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: CLASS, ..Default::default() };
    RegisterClassExW(&wc);
    let bd = Backdrop::new()?;
    // Liquid: one frozen capture per monitor (taken before our windows show), no exclusion, so
    // the screen grab below sees the glass.
    if liquid {
        let ok = crate::ui::liquid::start(&bd.compositor(), 60, true);
        log.push_str(&format!("liquid: {ok}\n"));
    }
    log.push_str(&format!("dwm face: {}\n", backdrop::dwm_face()));
    let g = Gfx::new()?;
    let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = GetMonitorInfoW(mon, &mut mi);
    let (mut dx, mut dy) = (96u32, 96u32);
    let _ = windows::Win32::UI::HiDpi::GetDpiForMonitor(mon, windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
    let s = scale.unwrap_or(dx as f32 / 96.0);
    log.push_str(&format!("monitor {:?} scale {s}\n", mi.rcMonitor));
    // Samples (DIP): menu-size regular glass, the dock's clear glass, a Spotlight capsule and
    // the glass menu bar strip; light column, dark column.
    let specs: [(Look, Glass, f32, f32, f32); 4] = [
        (Look::Regular, Glass::Regular, 240.0, 132.0, 12.0),
        (Look::Dock, Glass::Clear, 300.0, 64.0, (64.0f32 * 0.34).round()),
        (Look::Large, Glass::Regular, 300.0, 48.0, 24.0),
        (Look::Bar, Glass::Regular, 300.0, 24.0, 0.0),
    ];
    let m = (26.0 * s).ceil();
    let gap = (18.0 * s).round();
    let col_w = (300.0 * s).round() + gap;
    let total_h: f32 = specs.iter().map(|sp| (sp.3 * s).round() + gap).sum();
    let x0 = mi.rcMonitor.left + (40.0 * s) as i32;
    let y0 = mi.rcMonitor.bottom - (130.0 * s) as i32 - total_h as i32;
    let region = (x0 - m as i32, y0 - m as i32, (2.0 * col_w + 2.0 * m) as i32, (total_h + 2.0 * m) as i32);
    let mut samples = Vec::new();
    for (ci, dark) in [false, true].into_iter().enumerate() {
        let pal = Palette::new(dark, 0.25, crate::config::Accent::Blue);
        let mut y = y0 as f32;
        for (look, kind, w, h, rad) in specs {
            let (w, h) = ((w * s).round(), (h * s).round());
            let x = x0 as f32 + ci as f32 * col_w;
            let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
            let bg = CreateWindowExW(ex | backdrop::EX_STYLE, CLASS, w!("glass peek"), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None)?;
            let fg = CreateWindowExW(ex | WS_EX_LAYERED, CLASS, w!("glass peek fg"), WS_POPUP, 0, 0, 1, 1, Some(bg), None, Some(hinst.into()), None)?;
            let mut host = GlassHost::new(Some(&bd), bg, dark);
            host.set_look(look);
            host.place(x as i32, y as i32, w as i32, h as i32, rad * s, true);
            let surf = Surface::new(&g, (w + 2.0 * m) as i32, (h + 2.0 * m) as i32)?;
            let rt: &ID2D1RenderTarget = &surf.rt;
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            let r = rf(m, m, m + w, m + h);
            if look == Look::Bar {
                // The bar draws no glass shape, only its (clickable) fill.
                if let Ok(b) = rt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, 1.0 / 255.0), None) {
                    rt.FillRectangle(&r, &b);
                }
            } else {
                let tint = if look == Look::Large { with_a(pal.menu_glass, pal.menu_glass.a + 0.06) } else if kind == Glass::Clear { pal.glass } else { pal.menu_glass };
                draw_glass_as(kind, &g, rt, r, rad * s, s, &pal, tint, true);
            }
            if let (Ok(f1), Ok(f2)) = (g.text_format_scaled(13.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL), g.text_format_scaled(11.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)) {
                if let Ok(b) = rt.CreateSolidColorBrush(&pal.text, None) {
                    let lines: &[(&str, &IDWriteTextFormat, D2D1_COLOR_F)] = if h > 60.0 * s {
                        &[("Primary label text", &f1, pal.text), ("Secondary text · 12:45", &f2, pal.text2), ("Disabled item", &f1, pal.text3)]
                    } else {
                        &[("Primary label text", &f1, pal.text)]
                    };
                    let lh = 20.0 * s;
                    let top = m + (h - lh * lines.len() as f32) / 2.0;
                    for (k, (t, f, c)) in lines.iter().enumerate() {
                        b.SetColor(c);
                        let tw: Vec<u16> = t.encode_utf16().collect();
                        let ly = (top + k as f32 * lh).round();
                        rt.DrawText(&tw, *f, &rf(m + 16.0 * s, ly, m + w - 8.0, ly + lh), &b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                    }
                }
            }
            let end = rt.EndDraw(None, None);
            if end.is_err() {
                log.push_str(&format!("draw failed: {end:?}\n"));
            }
            let _ = surf.save_png(&dir.join(format!("peek-layer-{}{}.png", samples.len(), if dark { "d" } else { "l" })));
            surf.present(fg, x as i32 - m as i32, y as i32 - m as i32, 255);
            samples.push(Sample { host, fg, surf });
            y += h + gap;
        }
    }
    log.push_str(&format!("region {:?}\n", region));
    // Software cost of the material (menus re-render it on hover changes): a menu-size and a
    // Control Center-size regular glass, light theme, 20 draws each.
    {
        let pal = Palette::new(false, 0.25, crate::config::Accent::Blue);
        for (w, h, rad) in [(240.0f32, 300.0f32, 12.0f32), (340.0, 480.0, 26.0)] {
            let (w, h) = ((w * s).round(), (h * s).round());
            let surf = Surface::new(&g, (w + 2.0 * m) as i32, (h + 2.0 * m) as i32)?;
            let rt: &ID2D1RenderTarget = &surf.rt;
            let t0 = std::time::Instant::now();
            for _ in 0..20 {
                rt.BeginDraw();
                rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
                draw_glass(&g, rt, rf(m, m, m + w, m + h), rad * s, s, &pal, pal.menu_glass, true);
                let _ = rt.EndDraw(None, None);
            }
            log.push_str(&format!("draw_glass {w}x{h}px: {:.2} ms per draw\n", t0.elapsed().as_secs_f64() * 1000.0 / 20.0));
        }
    }
    grab(region.0, region.1, region.2, region.3, &dir.join("peek-under.png"))?;
    // The frozen frame arrives and every sample renders from it.
    pump(300);
    let before = last_input();
    // On screen: ~450 ms in all (effects compile inside DWM on first use).
    for sm in &samples {
        let _ = ShowWindow(sm.host.hwnd, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(sm.fg, SW_SHOWNOACTIVATE);
        // Content above its blur window (`GlassHost::place` raises the blur on its own).
        let _ = SetWindowPos(sm.fg, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
    pump(200);
    let c0 = cpu_ms();
    pump(200);
    let c1 = cpu_ms();
    let shot = grab(region.0, region.1, region.2, region.3, &dir.join("peek-glass.png"));
    for sm in &samples {
        let _ = ShowWindow(sm.fg, SW_HIDE);
        let _ = ShowWindow(sm.host.hwnd, SW_HIDE);
    }
    log.push_str(&format!("cpu while shown and at rest (200 ms): {:.3} ms\n", c1 - c0));
    if last_input() != before {
        let _ = std::fs::remove_file(dir.join("peek-glass.png"));
        log.push_str("input arrived while shown: capture dropped\n");
    } else {
        shot?;
        log.push_str("captured\n");
    }
    for sm in samples {
        let _ = DestroyWindow(sm.fg);
        let _ = DestroyWindow(sm.host.hwnd);
        drop(sm.surf);
    }
    crate::ui::liquid::shutdown();
    Ok(())
}



// ---------------------------------------------------------------- --liquid-bench

static PAINTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

unsafe extern "system" fn anim_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_PAINT => {
            PAINTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let t = GetTickCount() as f32 / 1000.0;
            let c = |p: f32| ((0.5 + 0.5 * (t * 3.0 + p).sin()) * 255.0) as u32;
            let br = CreateSolidBrush(COLORREF(c(0.0) | (c(2.1) << 8) | (c(4.2) << 16)));
            let mut r = RECT::default();
            let _ = GetClientRect(h, &mut r);
            FillRect(dc, &r, br);
            // A moving bar: something with edges for the refraction to bend.
            let x = ((t * 200.0) as i32).rem_euclid(r.right.max(1));
            let white = CreateSolidBrush(COLORREF(0xFFFFFF));
            FillRect(dc, &RECT { left: x, top: 0, right: x + 12, bottom: r.bottom }, white);
            let _ = DeleteObject(white.into());
            let _ = DeleteObject(br.into());
            let _ = EndPaint(h, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}

/// `--liquid-bench <dir>`: the cost of the liquid glass while something animates (1) under the
/// glass, (2) away from it, (3) nowhere. ~13 s near the bottom-left corner; only after 5 s
/// without input, stops early on input. Report: frames, renders and CPU per phase.
pub fn bench(dir: &std::path::Path) -> String {
    let _ = std::fs::create_dir_all(dir);
    let idle = unsafe { GetTickCount() }.wrapping_sub(last_input());
    if idle < 5000 {
        return format!("user active (idle {idle} ms): skipped
");
    }
    let mut log = String::new();
    if let Err(e) = unsafe { bench_run(&mut log) } {
        log.push_str(&format!("error: {e:?}
"));
    }
    crate::ui::liquid::shutdown();
    log
}

unsafe fn bench_run(log: &mut String) -> Result<()> {
    let hinst = GetModuleHandleW(None)?;
    let wc = WNDCLASSEXW { cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: CLASS, ..Default::default() };
    RegisterClassExW(&wc);
    let ac = w!("aroot.liquidbench");
    let wc2 = WNDCLASSEXW { cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(anim_proc), hInstance: hinst.into(), lpszClassName: ac, ..Default::default() };
    RegisterClassExW(&wc2);
    let bd = Backdrop::new()?;
    let ok = crate::ui::liquid::start(&bd.compositor(), 30, false);
    log.push_str(&format!("liquid: {ok}
"));
    let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = GetMonitorInfoW(mon, &mut mi);
    let (bx, by) = (mi.rcMonitor.left + 80, mi.rcMonitor.bottom - 420);
    let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
    let anim = CreateWindowExW(ex, ac, w!("liquid bench anim"), WS_POPUP, bx, by, 420, 160, None, None, Some(hinst.into()), None)?;
    let bg = CreateWindowExW(ex | backdrop::EX_STYLE, CLASS, w!("liquid bench glass"), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None)?;
    let mut host = GlassHost::new(Some(&bd), bg, true);
    host.set_look(Look::Dock);
    let _ = ShowWindow(anim, SW_SHOWNOACTIVATE);
    let _ = ShowWindow(bg, SW_SHOWNOACTIVATE);
    host.place(bx + 40, by + 40, 340, 80, 24.0, true);
    let before = last_input();
    let phase = |name: &str, ms: u64, log: &mut String| -> bool {
        let _ = crate::ui::liquid::take_stats();
        let c0 = cpu_ms();
        let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < end {
            if name != "3 still" {
                let _ = InvalidateRect(Some(anim), None, false);
            }
            pump(16);
        }
        let (f, r) = crate::ui::liquid::take_stats();
        let p = PAINTS.swap(0, std::sync::atomic::Ordering::Relaxed);
        log.push_str(&format!("{name}: {ms} ms, {p} paints, {f} frames, {r} renders, cpu {:.0} ms
", cpu_ms() - c0));
        last_input() == before
    };
    pump(300);
    let mut ok = phase("1 under glass", 5000, log);
    if ok {
        let _ = SetWindowPos(anim, None, bx + 900, by, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        ok = phase("2 away from glass", 5000, log);
    }
    if ok {
        ok = phase("3 still", 3000, log);
    }
    if !ok {
        log.push_str("input arrived: stopped
");
    }
    let _ = DestroyWindow(anim);
    drop(host);
    let _ = DestroyWindow(bg);
    Ok(())
}
