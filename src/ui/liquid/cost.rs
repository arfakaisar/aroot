//! `--liquid-cost-render <dir>` (developer builds): what one glass render costs the UI thread, by
//! section, on the real engine code over a still picture. No window, no capture session, nothing on
//! screen: the composition surfaces belong to no window. Cycles, not seconds: at rest Aroot runs on
//! slow cores whose clock varies.

use super::*;

#[link(name = "kernel32")]
extern "system" {
    fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> BOOL;
}

fn cycles() -> u64 {
    let mut c = 0;
    unsafe {
        let _ = QueryThreadCycleTime(windows::Win32::System::Threading::GetCurrentThread(), &mut c);
    }
    c
}

/// Widgets of the measured scene (px on a 2560 x 1600 picture).
const GLASS: [(i32, i32, i32, i32); 6] = [(40, 60, 256, 256), (320, 60, 256, 256), (600, 60, 540, 256), (40, 340, 256, 256), (320, 340, 256, 256), (600, 340, 540, 256)];
const ROUNDS: u32 = 200;

/// Hand the frame's composition work over, as the app's loop does.
fn pump() {
    let mut m = MSG::default();
    unsafe {
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&m);
        }
    }
}

/// The slow cores and low clock Aroot runs at while nothing moves (EcoQoS).
fn eco(on: bool) {
    use windows::Win32::System::Threading::*;
    let bit = THREAD_POWER_THROTTLING_EXECUTION_SPEED;
    let st = THREAD_POWER_THROTTLING_STATE { Version: THREAD_POWER_THROTTLING_CURRENT_VERSION, ControlMask: bit, StateMask: if on { bit } else { 0 } };
    unsafe {
        let _ = SetThreadInformation(GetCurrentThread(), ThreadPowerThrottling, &st as *const _ as *const _, std::mem::size_of_val(&st) as u32);
    }
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

pub fn cost_report(dir: &std::path::Path) -> String {
    let mut out = String::new();
    let r = unsafe { run(&mut out, dir) };
    if let Err(e) = r {
        out.push_str(&format!("error: {e:?}\n"));
    }
    out
}

/// The picture behind the glass: stripes and fine dots over a gradient, so the lens shows.
fn picture() -> Vec<u32> {
    let mut v = Vec::with_capacity(2560 * 1600);
    for y in 0..1600u32 {
        for x in 0..2560u32 {
            let stripe = if (x + y) / 40 % 2 == 0 { 60 } else { 0 };
            let dot = if x % 24 < 3 && y % 24 < 3 { 70 } else { 0 };
            v.push(0xff00_0000 | ((x * 180 / 2560 + stripe) << 16) | (((y * 180 / 640).min(180) + dot) << 8) | (150 - stripe + dot));
        }
    }
    v
}

/// The scene as the engine draws it, to look at: `liquid-cost.png`. The lower row is drawn a second
/// time 24 px further right from the copy it has (what a moving Dock does).
unsafe fn look(e: &mut Engine, dir: &std::path::Path) -> Result<()> {
    const W: u32 = 1200;
    const H: u32 = 640;
    let all = picture();
    let mut px: Vec<u32> = (0..H as usize).flat_map(|y| all[y * 2560..y * 2560 + W as usize].iter().copied()).collect();
    let dst = texture(&e.device, W, H, 1)?;
    let mut st = None;
    let mut d = D3D11_TEXTURE2D_DESC::default();
    dst.tex.GetDesc(&mut d);
    (d.Usage, d.BindFlags, d.CPUAccessFlags, d.MiscFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32, 0);
    e.device.CreateTexture2D(&d, None, Some(&mut st))?;
    let st = some(st)?;
    e.ctx.ClearRenderTargetView(&dst.rtv, &[0.0; 4]);
    for i in 0..GLASS.len() {
        let _ = e.prepare(i)?;
        if i >= 3 {
            e.surfs[i].rect.0 += 24;
        }
        if let Some(f) = e.prepare(i)? {
            let (x, y, ..) = e.surfs[i].rect;
            e.paint(i, &f, &dst.rtv, (x, y))?;
        }
        e.surfs[i].rect = GLASS[i];
    }
    e.ctx.CopyResource(&st, &dst.tex);
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    e.ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
    for y in 0..H {
        let row = std::slice::from_raw_parts((m.pData as *const u8).add((y * m.RowPitch) as usize), W as usize * 4);
        for x in 0..W as usize {
            let (g, p) = (&row[x * 4..x * 4 + 4], &mut px[y as usize * W as usize + x]);
            let over = |c: usize| (g[c] as u32 + (*p >> (8 * c) & 255) * (255 - g[3] as u32) / 255).min(255) << (8 * c);
            *p = 0xff00_0000 | over(0) | over(1) | over(2);
        }
    }
    e.ctx.Unmap(&st, 0);
    crate::ui::gfx::write_png(&dir.join("liquid-cost.png"), W, H, &px, false)
}

/// An engine with a held picture for a capture and the glass of `GLASS` on it.
unsafe fn scene(bd: &backdrop::Backdrop) -> Result<Engine> {
    let mut e = Engine::new(&bd.compositor(), 90, true)?;
    let (w, h) = (2560u32, 1600u32);
    let px = picture();
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: FORMAT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr() as *const _, SysMemPitch: w * 4, SysMemSlicePitch: 0 };
    let mut t = None;
    e.device.CreateTexture2D(&desc, Some(&init), Some(&mut t))?;
    let mon = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
    let mut c = e.new_cap(mon)?;
    (c.origin, c.white, c.frame) = ((0, 0), None, Some((None, some(t)?)));
    c.size = SizeInt32 { Width: w as i32, Height: h as i32 };
    e.caps.push(c);
    for (k, r) in GLASS.iter().enumerate() {
        let sprite = e.comp.CreateSpriteVisual()?;
        // (No window: a number nobody has.)
        e.attach(HWND((0x7fff_0000 + k as isize) as *mut _), &sprite, Look::Dock, k % 2 == 0, None, 1.0);
        let s = &mut e.surfs[k];
        (s.rect, s.radius, s.shape_h, s.mon, s.under) = (*r, 33.0, r.3, Some(mon), true);
    }
    Ok(e)
}

unsafe fn run(out: &mut String, dir: &std::path::Path) -> Result<()> {
    let bd = backdrop::Backdrop::new()?;
    let mut e = scene(&bd)?;
    look(&mut e, dir)?;
    out.push_str(&format!("{} widgets, median of {ROUNDS} frames; per glass: thousand cycles of the UI thread and microseconds, then handing the frame to DWM\n", GLASS.len()));
    for slow in [false, true] {
        out.push_str(if slow { "\nat rest (EcoQoS)\n" } else { "while frames run\n" });
        eco(slow);
        sections(&mut e, out)?;
    }
    // The walk down the window list for desktop glass, over the windows there are right now (glass
    // that is never found: the whole list).
    let glass: Vec<(HWND, RECT)> = GLASS.iter().enumerate().map(|(k, r)| (HWND((0x7fff_0000 + k as isize) as *mut _), rect_of(*r))).collect();
    let mut v = Vec::new();
    for _ in 0..50 {
        let (c0, t0) = (cycles(), Instant::now());
        let _ = cover::above(&glass);
        v.push((t0.elapsed().as_secs_f64() * 1e6, (cycles() - c0) as f64 / 1000.0));
        std::thread::sleep(Duration::from_millis(16));
    }
    out.push_str(&format!("  one look at the windows over desktop glass: {:.0} k, {:.0} us\n", median(v.iter().map(|x| x.1).collect()), median(v.iter().map(|x| x.0).collect())));
    eco(false);
    out.push_str(&format!("(drawn: {}, failed: {})\n", e.surfs.iter().filter(|s| s.surface.is_some()).count(), e.surfs.iter().map(|s| s.fails).sum::<u32>()));
    e.close();
    Ok(())
}

unsafe fn sections(e: &mut Engine, out: &mut String) -> Result<()> {
    let n = GLASS.len();
    let atlas = e.gdev.CreateDrawingSurface(windows::Foundation::Size { Width: 1280.0, Height: 640.0 }, DirectXPixelFormat::B8G8R8A8UIntNormalized, DirectXAlphaMode::Premultiplied)?;
    let ai: ICompositionDrawingSurfaceInterop = atlas.cast()?;
    let mut view: Option<(ID3D11Texture2D, ID3D11RenderTargetView)> = None;
    for (name, what) in [("whole render", 0), ("glass pass only (it moves over the same picture)", 1), ("copy and blur only", 2), ("open and close its surface only", 3), ("whole render, all in one shared surface", 4)] {
        let (mut c, mut t, mut hand) = (Vec::new(), Vec::new(), Vec::new());
        for round in 0..ROUNDS + 20 {
            if what != 1 || round == 0 {
                e.caps[0].seq = next_seq();
            }
            let (c0, t0) = (cycles(), Instant::now());
            match what {
                0 | 1 => (0..n).for_each(|i| e.render(i)),
                2 => {
                    for i in 0..n {
                        let _ = e.prepare(i)?;
                    }
                    e.ctx.Flush();
                }
                3 => {
                    for s in &e.surfs {
                        let Some((_, i, ..)) = &s.surface else { continue };
                        let mut off = POINT::default();
                        let _t: ID3D11Texture2D = i.BeginDraw(Some(&RECT { left: 0, top: 0, right: s.rect.2, bottom: s.rect.3 }), &mut off)?;
                        i.EndDraw()?;
                    }
                }
                _ => {
                    let faces: Vec<Option<Face>> = (0..n).map(|i| e.prepare(i)).collect::<Result<_>>()?;
                    let mut off = POINT::default();
                    let dst: ID3D11Texture2D = ai.BeginDraw(None, &mut off)?;
                    if view.as_ref().is_none_or(|v| v.0 != dst) {
                        let mut v = None;
                        e.device.CreateRenderTargetView(&dst, None, Some(&mut v))?;
                        view = Some((dst, some(v)?));
                    }
                    let v = some(view.as_ref())?;
                    for (i, f) in faces.iter().enumerate() {
                        if let Some(f) = f {
                            e.paint(i, f, &v.1, (off.x + GLASS[i].0, off.y + GLASS[i].1))?;
                        }
                    }
                    ai.EndDraw()?;
                }
            }
            let (c1, t1) = (cycles(), t0.elapsed());
            pump();
            if round >= 20 {
                let per = 1.0 / n as f64;
                c.push((c1 - c0) as f64 * per / 1000.0);
                t.push(t1.as_secs_f64() * 1e6 * per);
                hand.push((cycles() - c1) as f64 * per / 1000.0);
            }
            // (As at rest: about 10 a second would take too long to measure, 60 comes close.)
            std::thread::sleep(Duration::from_millis(16));
        }
        out.push_str(&format!("  {name}: {:.0} k, {:.0} us; handing over {:.0} k\n", median(c), median(t), median(hand)));
    }
    Ok(())
}
