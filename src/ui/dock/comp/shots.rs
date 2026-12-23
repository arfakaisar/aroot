//! `--dock-comp-render`: the Dock's software picture next to what the compositor makes of the same
//! frame, read back from the visuals themselves (Windows can capture a visual that is on no
//! window), and how far apart the two are. Nothing is shown. The tests of the compositor path.

use super::*;

#[cfg(aroot_dev)]
/// Off-screen: `over` shows nothing (it may be null), the pictures live on `device`.
pub fn enable_lab(comp: &Compositor, device: &ID3D11Device, owner: HWND, over: HWND) {
    let stage = Stage { lab: Some(device.clone()), ..Stage::new(comp, owner, over) };
    STAGE.with(|s| *s.borrow_mut() = Some(stage));
}

/// The visuals and everything on the device go.
pub fn forget() {
    drop(STAGE.with(|s| s.borrow_mut().take()));
}

#[cfg(aroot_dev)]
pub use dev::render_png;

#[cfg(aroot_dev)]
mod dev {
    use std::time::{Duration, Instant};

    use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
    use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
    use windows::Graphics::SizeInt32;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};

    use super::*;
    use crate::ui::backdrop::{Backdrop, GlassHost};
    use crate::ui::dock::{bench, icons, sample_marks, Item, Kind, Launch};

    /// `v`'s pixels (`w` x `h`) as the compositor draws them.
    unsafe fn capture(device: &ID3D11Device, v: &Visual, w: u32, h: u32) -> Result<Vec<u32>> {
        let item = GraphicsCaptureItem::CreateFromVisual(v)?;
        let wdev: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&wdev, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, SizeInt32 { Width: w as i32, Height: h as i32 })?;
        let session = pool.CreateCaptureSession(&item)?;
        session.StartCapture()?;
        // The last frame that comes within a moment: the first may be from before the commit.
        let (t0, mut last) = (Instant::now(), None);
        while t0.elapsed() < Duration::from_millis(400) {
            bench::pump();
            if let Ok(f) = pool.TryGetNextFrame() {
                last = Some(f);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let frame = some(last)?;
        let tex: ID3D11Texture2D = frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
        let mut d = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut d);
        let desc = D3D11_TEXTURE2D_DESC { MipLevels: 1, ArraySize: 1, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0, ..d };
        let mut st = None;
        device.CreateTexture2D(&desc, None, Some(&mut st))?;
        let st: ID3D11Texture2D = some(st)?;
        let ctx = device.GetImmediateContext()?;
        ctx.CopyResource(&st, &tex);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        let mut px = Vec::with_capacity((w * h) as usize);
        for y in 0..h.min(d.Height) {
            let row = (m.pData as *const u8).add((y * m.RowPitch) as usize) as *const u32;
            px.extend_from_slice(std::slice::from_raw_parts(row, w.min(d.Width) as usize));
        }
        ctx.Unmap(&st, 0);
        let _ = session.Close();
        let _ = pool.Close();
        Ok(px)
    }

    /// (Mean difference per channel, share of pixels off by more than 8, largest difference.)
    fn apart(a: &[u32], b: &[u32]) -> (f64, f64, u32) {
        let (mut sum, mut off, mut most) = (0u64, 0u64, 0u32);
        for (a, b) in a.iter().zip(b) {
            let d = [0, 8, 16].map(|k| (a >> k & 255).abs_diff(b >> k & 255));
            let m = d.into_iter().max().unwrap_or(0);
            sum += d.iter().sum::<u32>() as u64;
            off += (m > 8) as u64;
            most = most.max(m);
        }
        let n = a.len().max(1) as f64;
        (sum as f64 / n / 3.0, off as f64 * 100.0 / n, most)
    }

    pub fn render_png(dir: &std::path::Path) -> String {
        let mut log = String::new();
        if let Err(e) = unsafe { compare(dir, &mut log) } {
            log.push_str(&format!("error: {e:?}\n"));
        }
        log.push_str("\ncosts (`--dock-bench`):\n");
        log.push_str(&bench::run());
        log
    }

    unsafe fn compare(dir: &std::path::Path, log: &mut String) -> Result<()> {
        let g = Gfx::new()?;
        let bd = Backdrop::new()?;
        let device = crate::ui::liquid::create_device()?.0;
        let comp = bd.compositor();
        let bg = col(0.20, 0.27, 0.40, 1.0);
        for (s, dark) in [(1.0f32, true), (1.0, false), (2.0, true), (2.0, false)] {
            let bg = if dark { bg } else { col(0.80, 0.85, 0.92, 1.0) };
            let look = if dark { "dark" } else { "light" };
            let pal = Palette::new(dark, 0.26, crate::config::Accent::Blue);
            let mut d = Dock::new(&g, GlassHost::new(None, HWND::default(), true), HWND::default())?;
            for (i, (name, p)) in bench::apps().into_iter().take(9).enumerate() {
                let mut it = Item::new(Kind::Pinned, format!("k{i}"), name, Launch::Path(p.clone()), p);
                if i % 2 == 0 {
                    it.windows.push(HWND(8 as *mut _));
                }
                d.items.push(it);
            }
            // One that has no icon: its placeholder.
            d.items.push(Item::new(Kind::Pinned, "none".into(), "Missing".into(), Launch::None, "C:\\no\\such.exe".into()));
            d.items.push(Item::new(Kind::Trash, "trash".into(), "Trash".into(), Launch::None, icons::TRASH_EMPTY.into()));
            sample_marks(&mut d.items);
            d.configure(&g, RECT { left: 0, top: 0, right: (1400.0 * s) as i32, bottom: (800.0 * s) as i32 }, s, 48.0, 1.75);
            bench::load(&mut d, &g, &pal);
            let (lefts, ..) = d.layout_by(|_| 1.0);
            let y = d.geo.ov_h as f32 - d.geo.margin - d.geo.pad_bottom - d.geo.base * 0.5;
            let x = lefts[4] + d.geo.base * 0.4;
            for state in ["rest", "magnified", "hop", "drag", "keyboard", "drop", "sliding"] {
                // Each from rest.
                d.on_leave();
                (d.kbd, d.drop_hl, d.drop_gap, d.hide_from, d.hide_to) = (None, None, None, 0.0, 0.0);
                for it in &mut d.items {
                    (it.scale, it.xoff, it.yoff, it.vel, it.bounce) = (1.0, 0.0, 0.0, [0.0; 4], None);
                }
                match state {
                    "magnified" => d.on_move_to(x, y),
                    "hop" => {
                        d.items[2].yoff = d.geo.base * 0.4;
                        d.items[2].attention = true;
                    }
                    "drag" => {
                        d.on_down(x, y);
                        d.on_move(x + 30.0 * s, y - 34.0 * s);
                    }
                    "keyboard" => d.kbd = Some(3),
                    "drop" => (d.drop_hl, d.drop_gap) = (Some(1), Some(6)),
                    // (Part of the way out, at rest there.)
                    "sliding" => (d.hide_from, d.hide_to) = (0.35, 0.35),
                    _ => {}
                }
                d.shot_bg = Some(bg);
                d.redraw_all();
                d.render(&g, &pal);
                let ours = d.surf.pixels();
                d.items[2].attention = state == "hop";
                let (w, h) = (d.surf.w as u32, d.surf.h as u32);
                let f = d.frame(&g, &pal);
                let rt: ID2D1RenderTarget = (*d.surf.rt).clone();
                let sc = d.scene(&g, &pal, &rt, &f);
                let mut tree = Tree::new(&comp, &device, 0, HWND::default())?;
                tree.apply(&g, &sc, (d.geo.ov_x, d.geo.ov_y))?;
                // On the same flat colour.
                let base = comp.CreateContainerVisual()?;
                let size = Vector2 { X: w as f32, Y: h as f32 };
                base.SetSize(size)?;
                let wall = comp.CreateSpriteVisual()?;
                wall.SetSize(size)?;
                let b = |v: f32| (v * 255.0).round() as u8;
                wall.SetBrush(&comp.CreateColorBrushWithColor(windows::UI::Color { A: 255, R: b(bg.r), G: b(bg.g), B: b(bg.b) })?)?;
                base.Children()?.InsertAtTop(&wall)?;
                base.Children()?.InsertAtTop(&tree.root)?;
                let theirs = capture(&device, &base.cast()?, w, h)?;
                base.Children()?.RemoveAll()?;
                d.items[2].attention = false;
                let (mean, off, most) = apart(&ours, &theirs);
                log.push_str(&format!("{:.0} % {look} {state}: mean {mean:.3}, {off:.2} % of the pixels off by more than 8, most {most}; {} pictures\n", s * 100.0, tree.pics.len()));
                let name = |k: &str| dir.join(format!("dock-comp-{:.0}-{look}-{state}-{k}.png", s * 100.0));
                let _ = write_png(&name("software"), w, h, &ours, true);
                let _ = write_png(&name("compositor"), w, h, &theirs, true);
                // Where they differ, eight times as strong.
                let diff: Vec<u32> = ours.iter().zip(&theirs).map(|(a, b)| [0, 8, 16].iter().fold(0xff00_0000, |p, k| p | ((a >> k & 255).abs_diff(b >> k & 255) * 8).min(255) << k)).collect();
                let _ = write_png(&name("diff"), w, h, &diff, true);
            }
        }
        Ok(())
    }

    impl Dock {
        /// The pointer on (x, y) until the icons have settled.
        fn on_move_to(&mut self, x: f32, y: f32) {
            self.reset_clock(1.0 / 165.0);
            for _ in 0..90 {
                self.on_move(x, y);
                self.tick();
                std::thread::sleep(Duration::from_millis(8));
            }
        }
    }
}
