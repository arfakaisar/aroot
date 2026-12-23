//! `--liquid-render <dir> [image…] [--tint T] [--scale S]` (developer builds): the real Liquid
//! Glass shader, off-screen. Each background image gets the Dock, a menu, a Control Center
//! panel, the Spotlight field and a glass menu bar, light and dark, rendered with exactly the
//! constants and shader the live glass uses (`plan`, `SHADER`), plus the software chrome (rim,
//! contour, shadow) and sample labels. No window, no capture, nothing on screen: the GPU work
//! is a one-off D3D11 device for the length of the render.

use std::path::{Path, PathBuf};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::{blob, ensure, mip_count, plan, some, texture, Plan, Tex, FORMAT};
use crate::ui::backdrop::Look;
use crate::ui::gfx::{self, Glass, Gfx, Palette, Surface};

pub(super) struct Gpu {
    pub(super) dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    blur: ID3D11PixelShader,
    glass: ID3D11PixelShader,
    smp: ID3D11SamplerState,
    cbuf: ID3D11Buffer,
}

pub(super) unsafe fn gpu() -> Result<Gpu> {
    let (mut dev, mut ctx) = (None, None);
    let mut made = Err(Error::from(E_FAIL));
    for kind in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        made = D3D11CreateDevice(None, kind, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx));
        if made.is_ok() {
            break;
        }
    }
    made?;
    let (dev, ctx): (ID3D11Device, ID3D11DeviceContext) = (some(dev)?, some(ctx)?);
    let (mut vs, mut pb, mut pg) = (None, None, None);
    dev.CreateVertexShader(blob("vs")?, None, Some(&mut vs))?;
    dev.CreatePixelShader(blob("blur1")?, None, Some(&mut pb))?;
    dev.CreatePixelShader(blob("glass")?, None, Some(&mut pg))?;
    let sd = D3D11_SAMPLER_DESC {
        Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D11_COMPARISON_NEVER,
        MaxLOD: f32::MAX,
        ..Default::default()
    };
    let mut smp = None;
    dev.CreateSamplerState(&sd, Some(&mut smp))?;
    let cd = D3D11_BUFFER_DESC {
        ByteWidth: std::mem::size_of::<super::Cb>() as u32,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        ..Default::default()
    };
    let mut cbuf = None;
    dev.CreateBuffer(&cd, None, Some(&mut cbuf))?;
    Ok(Gpu { dev, ctx, vs: some(vs)?, blur: some(pb)?, glass: some(pg)?, smp: some(smp)?, cbuf: some(cbuf)? })
}

/// One glass shape on the test image (px).
/// One shape of a merged glass: x, y (from the bounds), w, h, radius.
type Part = (i32, i32, u32, u32, f32);

struct Shape {
    look: Look,
    kind: Option<Glass>,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    radius: f32,
    labels: &'static [&'static str],
    /// Two shapes melted together (each rect relative to x, y, then the radius; blend width DIP):
    /// the bounds are x, y, w, h.
    merge: Option<(Part, Part, f32)>,
    /// The pointer over interactive glass (relative to x, y), hover, press, press spread.
    ptr: Option<(f32, f32, f32, f32, f32)>,
}

/// Render one glass through the live shader: `img` = the whole background (BGRA, opaque),
/// returns the w x h face (BGRA).
unsafe fn face(g: &Gpu, img: &ID3D11Texture2D, iw: u32, ih: u32, sh: &Shape, dark: bool, s: f32) -> Result<Vec<u8>> {
    let mut p = match sh.merge {
        Some(((ax, ay, aw, ah, ar), (bx, by, bw, bh, br), k)) => {
            let mut p = plan(sh.look, dark as u8 as f32, aw, ah, ar, s);
            let (bwf, bhf) = (bw as f32, bh as f32);
            p.cb.cen = [ax as f32 + aw as f32 / 2.0, ay as f32 + ah as f32 / 2.0, bx as f32 + bwf / 2.0, by as f32 + bhf / 2.0];
            p.cb.two = [bwf / 2.0, bhf / 2.0, crate::ui::gfx::glass_corner(br, bwf, bhf), crate::ui::gfx::glass_exponent(br, bwf, bhf)];
            p.cb.misc[0] = k * s;
            p
        }
        None => plan(sh.look, dark as u8 as f32, sh.w, sh.h, sh.radius, s),
    };
    if let Some((px, py, hover, press, spread)) = sh.ptr {
        p.cb.ptr = [px, py, hover, press];
        p.cb.misc[2] = spread;
    }
    draw(g, img, iw, ih, p, (sh.x, sh.y, sh.w, sh.h))
}

/// The passes of `p` over the `x`, `y`, `w`, `h` part of the background: its face (BGRA).
pub(super) unsafe fn draw(g: &Gpu, img: &ID3D11Texture2D, iw: u32, ih: u32, p: Plan, (x, y, w, h): (i32, i32, u32, u32)) -> Result<Vec<u8>> {
    let Plan { mut cb, level, margin } = p;
    let (x0, y0) = ((x - margin).max(0), (y - margin).max(0));
    let x1 = (x + w as i32 + margin).min(iw as i32);
    let y1 = (y + h as i32 + margin).min(ih as i32);
    let (cw, ch) = ((x1 - x0) as u32, (y1 - y0) as u32);
    let mut src: Option<Tex> = None;
    let mut tmp: Option<Tex> = None;
    ensure(&g.dev, &mut src, cw, ch, mip_count(level.max(cb.adapt[0] as u32), cw, ch))?;
    let (lw, lh) = ((cw >> level).max(1), (ch >> level).max(1));
    ensure(&g.dev, &mut tmp, lw, lh, 1)?;
    let out_level = some(src.as_mut())?.level_rtv(&g.dev, level)?;
    let (src, tmp) = (some(src.as_ref())?, some(tmp.as_ref())?);
    let dst = texture(&g.dev, w, h, 1)?;
    let ctx = &g.ctx;
    let bx = D3D11_BOX { left: x0 as u32, top: y0 as u32, front: 0, right: x1 as u32, bottom: y1 as u32, back: 1 };
    ctx.CopySubresourceRegion(&src.tex, 0, 0, 0, 0, img, 0, Some(&bx));
    ctx.GenerateMips(&src.srv);
    cb.src = [(x - x0) as f32, (y - y0) as f32, 1.0 / src.w as f32, 1.0 / src.h as f32];
    cb.blur[0] = 1.0 / lw as f32;
    ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ctx.VSSetShader(&g.vs, None);
    ctx.PSSetSamplers(0, Some(&[Some(g.smp.clone())]));
    ctx.PSSetConstantBuffers(0, Some(&[Some(g.cbuf.clone())]));
    let upload = |cb: &super::Cb| -> Result<()> {
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&g.cbuf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
        std::ptr::copy_nonoverlapping(cb as *const super::Cb, m.pData as *mut super::Cb, 1);
        ctx.Unmap(&g.cbuf, 0);
        Ok(())
    };
    let pass = |rtv: &ID3D11RenderTargetView, srv: &ID3D11ShaderResourceView, ps: &ID3D11PixelShader, w: u32, h: u32| {
        ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
        ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: w as f32, Height: h as f32, MaxDepth: 1.0, ..Default::default() }]));
        ctx.PSSetShader(ps, None);
        ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
        ctx.Draw(3, 0);
        ctx.PSSetShaderResources(0, Some(&[None]));
        ctx.OMSetRenderTargets(None, None);
    };
    upload(&cb)?;
    pass(&tmp.rtv, &src.srv, &g.blur, lw, lh);
    cb.blur = [0.0, 1.0 / lh as f32, cb.blur[2], 0.0];
    upload(&cb)?;
    pass(&out_level, &tmp.srv, &g.blur, lw, lh);
    cb.blur = [lw as f32, lh as f32, 0.0, level as f32];
    upload(&cb)?;
    pass(&dst.rtv, &src.srv, &g.glass, w, h);
    // Read back.
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: FORMAT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        ..Default::default()
    };
    let mut st = None;
    g.dev.CreateTexture2D(&desc, None, Some(&mut st))?;
    let st = some(st)?;
    ctx.CopySubresourceRegion(&st, 0, 0, 0, 0, &dst.tex, 0, None);
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
    let mut px = vec![0u8; (w * h * 4) as usize];
    for y in 0..h as usize {
        let row = std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), w as usize * 4);
        px[y * w as usize * 4..(y + 1) * w as usize * 4].copy_from_slice(row);
    }
    ctx.Unmap(&st, 0);
    Ok(px)
}

fn shapes(w: u32, h: u32, s: f32) -> Vec<Shape> {
    let r = |v: f32| (v * s).round();
    let base = r(48.0);
    let dh = base + (base * 0.075).round() + (base * 0.10).round();
    let dw = ((base * 0.10).round() * 2.0 + 11.0 * base + 10.0 * (base * 0.035).round() + (base * 0.28).round()) as u32;
    let mut v = vec![
        Shape { look: Look::Bar, kind: None, x: 0, y: 0, w, h: r(30.0) as u32, radius: 0.0, labels: &[], merge: None, ptr: None },
        Shape { look: Look::Dock, kind: Some(Glass::Clear), x: (w as i32 - dw as i32) / 2, y: h as i32 - r(6.0) as i32 - dh as i32, w: dw, h: dh as u32, radius: (dh * 0.34).round(), labels: &[], merge: None, ptr: None },
        Shape {
            look: Look::Regular,
            kind: Some(Glass::Regular),
            x: (w as f32 * 0.08) as i32,
            y: (h as f32 * 0.2) as i32,
            w: r(250.0) as u32,
            h: r(200.0) as u32,
            radius: r(crate::ui::menu::MENU_RADIUS),
            labels: &["Battery", "Power Source: Power Adapter", "Energy Mode", "Low Power", "Battery Settings…"], merge: None, ptr: None },
        Shape {
            look: Look::Regular,
            kind: Some(Glass::Regular),
            x: (w as f32 * 0.08) as i32 + r(270.0) as i32,
            y: (h as f32 * 0.2) as i32,
            w: r(300.0) as u32,
            h: r(150.0) as u32,
            radius: r(24.0),
            labels: &["Wi-Fi", "Bluetooth", "Focus"], merge: None, ptr: None },
        Shape { look: Look::Large, kind: Some(Glass::Regular), x: (w as i32 - r(560.0) as i32) / 2, y: (h as f32 * 0.42) as i32, w: r(560.0) as u32, h: r(54.0) as u32, radius: r(27.0), labels: &["Spotlight Search"], merge: None, ptr: None },
    ];
    // Spotlight's results coming out of its field (Liquid Glass melts the two), and a pressed
    // panel (interactive glass: the light turns toward the pointer, a press blooms).
    let (fw, fh, gap) = (r(560.0) as u32, r(54.0) as u32, r(5.0) as i32);
    let (pw, ph) = (r(520.0) as u32, r(46.0) as u32);
    let fy = (h as f32 * 0.62) as i32;
    v.push(Shape {
        look: Look::Large,
        kind: Some(Glass::Regular),
        x: (w as i32 - fw as i32) / 2,
        y: fy,
        w: fw,
        h: fh + gap as u32 + ph,
        radius: r(27.0),
        labels: &["Spotlight results melting out"],
        merge: Some(((0, 0, fw, fh, r(27.0)), (((fw - pw) / 2) as i32, fh as i32 + gap, pw, ph, r(22.0)), 26.0)),
        ptr: None,
    });
    v.push(Shape {
        look: Look::Regular,
        kind: Some(Glass::Regular),
        x: (w as f32 * 0.70) as i32,
        y: (h as f32 * 0.2) as i32,
        w: r(240.0) as u32,
        h: r(150.0) as u32,
        radius: r(24.0),
        labels: &["Pressed"],
        merge: None,
        ptr: Some((r(150.0), r(60.0), 1.0, 1.0, 0.6)),
    });
    // A desktop widget, and three Control Center modules (each its own piece of glass).
    let y0 = (h as f32 * 0.42) as i32;
    let clear = |look, x: f32, y: f32, w: f32, h: f32, rad: f32| Shape { look, kind: Some(Glass::Clear), x: r(x) as i32, y: y0 + r(y) as i32, w: r(w) as u32, h: r(h) as u32, radius: r(rad), labels: &[], merge: None, ptr: None };
    v.push(clear(Look::Widget, 24.0, 0.0, 158.0, 158.0, 22.0));
    v.push(clear(Look::Tile, 24.0, 176.0, 140.0, 64.0, 32.0));
    v.push(clear(Look::Tile, 176.0, 176.0, 64.0, 64.0, 32.0));
    v.push(clear(Look::Tile, 24.0, 252.0, 216.0, 64.0, 24.0));
    v.retain(|s| s.x >= 0 && s.y >= 0 && s.x as u32 + s.w <= w && s.y as u32 + s.h <= h);
    v
}

unsafe fn one(g: &Gpu, gx: &Gfx, path: &Path, out: &Path, dark: bool, tint: f32, s: f32) -> Result<String> {
    let (pix, _, _) = crate::ui::icons::load_image_ex(&path.to_string_lossy(), 2560, 1600).ok_or_else(|| Error::new(E_FAIL, "load image"))?;
    let (iw, ih) = (pix.w, pix.h);
    let mut img = pix.data.clone();
    let init = D3D11_SUBRESOURCE_DATA { pSysMem: img.as_ptr() as *const _, SysMemPitch: iw * 4, SysMemSlicePitch: 0 };
    let desc = D3D11_TEXTURE2D_DESC {
        Width: iw,
        Height: ih,
        MipLevels: 1,
        ArraySize: 1,
        Format: FORMAT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        ..Default::default()
    };
    let mut tex = None;
    g.dev.CreateTexture2D(&desc, Some(&init), Some(&mut tex))?;
    let tex = some(tex)?;
    let list = shapes(iw, ih, s);
    let mut rep = String::new();
    for sh in &list {
        let f = face(g, &tex, iw, ih, sh, dark, s)?;
        let mut sum = [0f64; 3];
        for y in 0..sh.h {
            for x in 0..sh.w {
                let si = ((y * sh.w + x) * 4) as usize;
                // The glass's own coverage; its colour is premultiplied by it.
                let c = f[si + 3] as f32 / 255.0;
                if c <= 0.0 {
                    continue;
                }
                let di = (((sh.y as u32 + y) * iw + sh.x as u32 + x) * 4) as usize;
                for k in 0..3 {
                    let v = f[si + k] as f32 + img[di + k] as f32 * (1.0 - c);
                    img[di + k] = v.round() as u8;
                    sum[k] += f[si + k] as f64;
                }
            }
        }
        let n = (sh.w * sh.h) as f64;
        rep.push_str(&format!("{:?} {}x{} r{} mean face #{:02X}{:02X}{:02X}\r\n", sh.look, sh.w, sh.h, sh.radius, (sum[2] / n) as u8, (sum[1] / n) as u8, (sum[0] / n) as u8));
    }
    // Software half: chrome and labels over the faces.
    let pal = Palette::new(dark, tint, crate::config::Accent::Blue);
    let surf = Surface::new(gx, iw as i32, ih as i32)?;
    let rt = &surf.rt;
    rt.BeginDraw();
    let props = D2D1_BITMAP_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0 };
    let bmp = rt.CreateBitmap(D2D_SIZE_U { width: iw, height: ih }, Some(img.as_ptr() as *const _), iw * 4, &props)?;
    rt.DrawBitmap(&bmp, None, 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
    let fmt = gx.text_format(13.0 * s, DWRITE_FONT_WEIGHT_REGULAR)?;
    let ink = rt.CreateSolidColorBrush(&pal.text, None)?;
    for sh in &list {
        let rect = gfx::rf(sh.x as f32, sh.y as f32, (sh.x + sh.w as i32) as f32, (sh.y + sh.h as i32) as f32);
        if let Some(kind) = sh.kind {
            match sh.merge {
                // Each shape's own chrome (the neck has none, as live).
                Some((a, b, _)) => {
                    for (px, py, pw, ph, pr) in [a, b] {
                        let r = gfx::rf((sh.x + px) as f32, (sh.y + py) as f32, (sh.x + px + pw as i32) as f32, (sh.y + py + ph as i32) as f32);
                        gfx::draw_glass_uncached(kind, gx, rt, r, pr, s, &pal, gfx::col(0.0, 0.0, 0.0, 0.0), true);
                    }
                }
                None => gfx::draw_glass_uncached(kind, gx, rt, rect, sh.radius, s, &pal, gfx::col(0.0, 0.0, 0.0, 0.0), true),
            }
        }
        for (k, t) in sh.labels.iter().enumerate() {
            let w: Vec<u16> = t.encode_utf16().collect();
            let ty = sh.y as f32 + (14.0 + 34.0 * k as f32) * s;
            let ty = if sh.h < (80.0 * s) as u32 { sh.y as f32 + (sh.h as f32 - 18.0 * s) / 2.0 } else { ty };
            rt.DrawText(&w, &fmt, &gfx::rf(sh.x as f32 + 16.0 * s, ty, (sh.x + sh.w as i32) as f32 - 12.0 * s, ty + 20.0 * s), &ink, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
    }
    // Switches on the pressed panel: off, on, and held (the knob a lens over the track).
    if let Some(sh) = list.iter().find(|sh| sh.ptr.is_some()) {
        let brush = rt.CreateSolidColorBrush(&pal.text, None)?;
        for (k, (on, press)) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].into_iter().enumerate() {
            let x = sh.x as f32 + 16.0 * s + k as f32 * 52.0 * s;
            let y = sh.y as f32 + sh.h as f32 - 44.0 * s;
            let st = crate::ui::widgets::switch::State { on, press, pending: false, enabled: true };
            crate::ui::widgets::switch::draw(rt, &brush, &gfx::rf(x, y, x + 40.0 * s, y + 22.0 * s), st, &pal, s);
        }
    }
    rt.EndDraw(None, None)?;
    surf.save_png(out)?;
    Ok(rep)
}

/// See the module comment. Returns the report (also written to `liquid-render.txt`).
pub fn render_png(dir: &Path, images: &[PathBuf], tint: f32, s: f32) -> String {
    let _ = std::fs::create_dir_all(dir);
    crate::ui::backdrop::pretend_face(true);
    let mut rep = format!("liquid-render tint {tint} scale {s}\r\n");
    unsafe {
        let g = match gpu() {
            Ok(g) => g,
            Err(e) => return format!("no D3D11 device: {e:?}"),
        };
        let Ok(gx) = Gfx::new() else { return "no Direct2D".into() };
        for img in images {
            let stem = img.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "bg".into());
            for dark in [false, true] {
                let out = dir.join(format!("liquid-{stem}-{}.png", if dark { "dark" } else { "light" }));
                rep.push_str(&format!("{}\r\n", out.display()));
                let cc = dir.join(format!("cc-{stem}-{}.png", if dark { "dark" } else { "light" }));
                if let Some((pix, _, _)) = crate::ui::icons::load_image_ex(&img.to_string_lossy(), 2560, 1600) {
                    if let Err(e) = crate::ui::panel::render_cc_over(&gx, &pix.data, (pix.w, pix.h), dark, s, &cc) {
                        rep.push_str(&format!("  control center failed: {e:?}\r\n"));
                    }
                }
                match one(&g, &gx, img, &out, dark, tint, s) {
                    Ok(r) => rep.push_str(&r),
                    Err(e) => rep.push_str(&format!("  failed: {e:?}\r\n")),
                }
            }
        }
    }
    let _ = std::fs::write(dir.join("liquid-render.txt"), &rep);
    rep
}
