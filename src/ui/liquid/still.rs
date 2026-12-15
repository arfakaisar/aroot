//! Liquid Glass off-screen (developer renders only): the live shader run over a still picture
//! instead of a screen capture, so glass can be checked by eye over any wallpaper without a
//! window on screen. The numbers follow `Engine::render_inner` (same optics, face, passes).

use super::*;

/// One glass on the picture: its rect (pixels), corner radius (pixels), kind, light/dark,
/// opacity and the display scale (DIP -> pixels).
pub struct StillGlass {
    pub rect: (i32, i32, i32, i32),
    pub radius: f32,
    pub look: Look,
    pub dark: bool,
    pub opacity: f32,
    pub scale: f32,
}

/// `bg` (`w` x `h` BGRA, opaque) with every glass of `glasses` rendered on it as the live
/// renderer would over that screen, clipped to its rounded rect (antialiased) at its opacity.
/// `layer` = only the glass, premultiplied on a transparent picture (to lay over other layers).
pub fn render_still(bg: &[u8], w: u32, h: u32, glasses: &[StillGlass], layer: bool) -> Result<Vec<u8>> {
    unsafe { run(bg, w, h, glasses, layer) }
}

unsafe fn run(bg: &[u8], w: u32, h: u32, glasses: &[StillGlass], layer: bool) -> Result<Vec<u8>> {
    if bg.len() < (w * h * 4) as usize {
        return Err(Error::from(E_INVALIDARG));
    }
    let (mut device, mut ctx) = (None, None);
    let made = D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx));
    if made.is_err() {
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx))?;
    }
    let (dev, ctx): (ID3D11Device, ID3D11DeviceContext) = (some(device)?, some(ctx)?);
    let (mut vs, mut pb, mut pg) = (None, None, None);
    dev.CreateVertexShader(blob("vs")?, None, Some(&mut vs))?;
    dev.CreatePixelShader(blob("blur1")?, None, Some(&mut pb))?;
    dev.CreatePixelShader(blob("glass")?, None, Some(&mut pg))?;
    let (vs, ps_blur, ps_glass) = (some(vs)?, some(pb)?, some(pg)?);
    let sd = D3D11_SAMPLER_DESC {
        Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
        MipLODBias: 0.0,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D11_COMPARISON_NEVER,
        BorderColor: [0.0; 4],
        MinLOD: 0.0,
        MaxLOD: f32::MAX,
    };
    let mut smp = None;
    dev.CreateSamplerState(&sd, Some(&mut smp))?;
    let smp = some(smp)?;
    let cd = D3D11_BUFFER_DESC {
        ByteWidth: std::mem::size_of::<Cb>() as u32,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let mut cbuf = None;
    dev.CreateBuffer(&cd, None, Some(&mut cbuf))?;
    let cbuf = some(cbuf)?;
    // The "frame": the picture as a texture.
    let fdesc = D3D11_TEXTURE2D_DESC {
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
    let init = D3D11_SUBRESOURCE_DATA { pSysMem: bg.as_ptr() as *const _, SysMemPitch: w * 4, SysMemSlicePitch: 0 };
    let mut ftex = None;
    dev.CreateTexture2D(&fdesc, Some(&init), Some(&mut ftex))?;
    let ftex = some(ftex)?;
    let mut out = if layer { vec![0u8; (w * h * 4) as usize] } else { bg[..(w * h * 4) as usize].to_vec() };

    for g in glasses {
        let (x, y, gw, gh) = g.rect;
        if gw < 2 || gh < 2 {
            continue;
        }
        let (gw, gh) = (gw as u32, gh as u32);
        let s = g.scale.max(1.0);
        let Plan { mut cb, level, margin } = plan(g.look, g.dark, gw, gh, g.radius, s);
        let radius = g.radius.clamp(0.0, gw.min(gh) as f32 / 2.0);
        let (nx0, ny0) = (x - margin, y - margin);
        let (nw, nh) = (gw + 2 * margin as u32, gh + 2 * margin as u32);
        let cw = up(nw, 64).min(w);
        let ch = up(nh, 64).min(h);
        let ox = (nx0 - (cw as i32 - nw as i32) / 2).clamp(0, (w - cw) as i32);
        let oy = (ny0 - (ch as i32 - nh as i32) / 2).clamp(0, (h - ch) as i32);
        let mut src = texture(&dev, cw, ch, mip_count(level, cw, ch))?;
        let (lw, lh) = ((cw >> level).max(1), (ch >> level).max(1));
        let t1 = texture(&dev, lw, lh, 1)?;
        let dst = texture(&dev, gw, gh, 1)?;
        let lvl = src.level_rtv(&dev, level)?;
        let bx = D3D11_BOX { left: ox as u32, top: oy as u32, front: 0, right: ox as u32 + cw, bottom: oy as u32 + ch, back: 1 };
        ctx.CopySubresourceRegion(&src.tex, 0, 0, 0, 0, &ftex, 0, Some(&bx));
        ctx.GenerateMips(&src.srv);
        cb.src = [(x - ox) as f32, (y - oy) as f32, 1.0 / cw as f32, 1.0 / ch as f32];
        cb.blur[0] = 1.0 / lw as f32;
        ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.IASetInputLayout(None);
        ctx.VSSetShader(&vs, None);
        ctx.PSSetSamplers(0, Some(&[Some(smp.clone())]));
        ctx.PSSetConstantBuffers(0, Some(&[Some(cbuf.clone())]));
        let upload = |cb: &Cb| -> Result<()> {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&cbuf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
            std::ptr::copy_nonoverlapping(cb as *const Cb, m.pData as *mut Cb, 1);
            ctx.Unmap(&cbuf, 0);
            Ok(())
        };
        let pass = |rtv: &ID3D11RenderTargetView, srv: &ID3D11ShaderResourceView, ps: &ID3D11PixelShader, vw: u32, vh: u32| {
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: vw as f32, Height: vh as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));
            ctx.PSSetShader(ps, None);
            ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);
        };
        upload(&cb)?;
        pass(&t1.rtv, &src.srv, &ps_blur, lw, lh);
        cb.blur = [0.0, 1.0 / lh as f32, cb.blur[2], 0.0];
        upload(&cb)?;
        pass(&lvl, &t1.srv, &ps_blur, lw, lh);
        cb.blur[3] = level as f32;
        upload(&cb)?;
        pass(&dst.rtv, &src.srv, &ps_glass, gw, gh);
        // Read it back.
        let sdesc = D3D11_TEXTURE2D_DESC {
            Width: gw,
            Height: gh,
            MipLevels: 1,
            ArraySize: 1,
            Format: FORMAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut st = None;
        dev.CreateTexture2D(&sdesc, None, Some(&mut st))?;
        let st = some(st)?;
        ctx.CopyResource(&st, &dst.tex);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        // Clipped to the rounded rect (the composition clip), at the glass's opacity.
        let (hw, hh) = (gw as f32 / 2.0, gh as f32 / 2.0);
        for py in 0..gh {
            let sy = y + py as i32;
            if sy < 0 || sy >= h as i32 {
                continue;
            }
            let row = std::slice::from_raw_parts((m.pData as *const u8).add(py as usize * m.RowPitch as usize), gw as usize * 4);
            for px in 0..gw {
                let sx = x + px as i32;
                if sx < 0 || sx >= w as i32 {
                    continue;
                }
                let (qx, qy) = (px as f32 + 0.5 - hw, py as f32 + 0.5 - hh);
                let (dx, dy) = (qx.abs() - hw + radius, qy.abs() - hh + radius);
                let d = dx.max(dy).min(0.0) + (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() - radius;
                let a = (0.5 - d).clamp(0.0, 1.0) * g.opacity;
                if a <= 0.0 {
                    continue;
                }
                let k = ((sy as u32 * w + sx as u32) * 4) as usize;
                if layer {
                    for c in 0..3 {
                        out[k + c] = (row[px as usize * 4 + c] as f32 * a).round() as u8;
                    }
                    out[k + 3] = (a * 255.0).round() as u8;
                    continue;
                }
                for c in 0..3 {
                    let v = out[k + c] as f32 * (1.0 - a) + row[px as usize * 4 + c] as f32 * a;
                    out[k + c] = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        ctx.Unmap(&st, 0);
    }
    Ok(out)
}
