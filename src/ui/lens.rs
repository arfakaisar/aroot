//! Liquid edge for the dock: a refracted rim baked from the wallpaper (Liquid Glass Analysis,
//! item 7).
//!
//! DWM can't displace the live backdrop, but while no window lies under the dock only the
//! wallpaper is there, and the wallpaper is static. So the edge band is baked from the image
//! on the CPU, once per (wallpaper, dock rect, scale), and drawn in the dock's software layer
//! under the glass tint and rim, pixel-aligned with the blur window.
//!
//! Bake (a short-lived worker thread, on events only: wallpaper / display / DPI / dock size):
//!  1. `IDesktopWallpaper`: the dock monitor's image, fit mode and background colour.
//!  2. WIC decode at about 1/DS of the screen size, laid out the way Windows lays it out.
//!  3. The strip under the dock (+ margin): box blur x3 (≈ DWM HostBackdrop), then Apple's
//!     *clear* face recipe: luma levels [0.075, 1.15], saturation 1.06, Rec.709 luma.
//!  4. The straight top / bottom band for the whole monitor width. Kyant's displacement
//!     `offset = −amount·(1−√(1−t²))·∇sdf` (t = 1 − depth/edge, amount < 0 = pull from outside)
//!     is vertical there, so the strip stays valid however wide the dock gets.
//!
//! The two rounded ends come from a dock-local displacement map (gradient from a rounded rect
//! with 1.5x the corner radius, so no seam where the arc meets the straight edge); they are
//! re-gathered on the UI thread only when an end moves (magnification): a few thousand taps.
//!
//! Shown only while nothing but the wallpaper is under the dock (no window rect intersects
//! it), the dock rests, transparency is on and no game runs. It fades over 200 ms, then asks
//! for no more frames: 0 CPU idle.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::ui::backdrop;
use crate::ui::gfx::rf;
use crate::ui::motion::smoothstep;

/// Posted to the dock window when a bake finished (call `Lens::collect`).
pub const WM_APP_LENS: u32 = WM_APP + 34;

/// Width of the refracting band, as a fraction of the dock height. Apple: ~20 pt band on
/// glass about 70 pt tall (Tahoe dock); ours is 57 DIP at the default icon size.
const EDGE: f32 = 0.30;
/// Pull at the very rim, fraction of the dock height (Apple: 60 pt over a 20 pt band = 3x).
const PULL: f32 = 0.80;
/// Inner part of the band where it fades out (fraction of the band width): the refraction is
/// ~0 there, so our blur meets DWM's without a visible line.
const SOFT: f32 = 0.55;
/// Gaussian sigma of the backdrop blur (DIP), fitted against DWM's HostBackdrop on this PC
/// (a live capture of the dock at scale 2.0: best fit ~80 px, plausible range 60-100 px).
const BLUR_DIP: f32 = 40.0;
/// Blur at the very rim (DIP): Apple's clear glass blurs little (~1.6 x 4 px radius per
/// backing scale), so the bent wallpaper reads at the edge. The colour blends to the DWM-matched
/// blur across the band (`MIX`) before the band fades out, so its inner end stays seamless.
/// Set it to BLUR_DIP for a band that is blurred like the rest of the glass.
const RIM_BLUR_DIP: f32 = 4.0;
/// Depths (fractions of the band width) over which the rim blur blends into the matched blur.
const MIX: (f32, f32) = (0.12, 0.62);
/// Fade in / out (s).
const FADE_SECS: f32 = 0.2;

/// What a bake depends on (all in physical pixels). The dock width is not part of it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Spec {
    /// The dock's monitor.
    pub mon: RECT,
    /// Screen y of the glass top while the dock rests.
    pub top: i32,
    /// Glass height.
    pub h: i32,
    /// Corner radius of the glass.
    pub radius: f32,
    /// DPI scale.
    pub s: f32,
}

impl Spec {
    fn edge(&self) -> f32 {
        (self.h as f32 * EDGE).max(2.0)
    }
    fn pull(&self) -> f32 {
        self.h as f32 * PULL
    }
    fn sigma(&self) -> f32 {
        BLUR_DIP * self.s
    }
    fn rim_sigma(&self) -> f32 {
        RIM_BLUR_DIP * self.s
    }
    fn hh(&self) -> f32 {
        self.h as f32 / 2.0
    }
    fn shape_radius(&self) -> f32 {
        self.radius.min(self.hh()).max(0.0)
    }
    /// Radius of the rounded rect the refraction direction comes from (Kyant: 1.5x).
    fn grad_radius(&self) -> f32 {
        (self.radius * 1.5).min(self.hh())
    }
    /// Width of a rounded end: beyond it the edge is straight and the strip takes over.
    fn cap_w(&self) -> i32 {
        (self.hh().ceil() as i32).max(self.grad_radius().ceil() as i32).max(self.edge().ceil() as i32 + 1).max(1)
    }
    /// Rows of the top (and of the bottom) band.
    fn rows(&self) -> i32 {
        ((self.edge() + 1.0).ceil() as i32).min(self.h / 2).max(1)
    }
}

// ---------------------------------------------------------------- shape

/// Signed distance to a rounded rect centred on the origin (negative inside).
fn sd_round_rect(px: f32, py: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = px.abs() - hw + r;
    let qy = py.abs() - hh + r;
    let (ox, oy) = (qx.max(0.0), qy.max(0.0));
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// Outward unit normal of that rounded rect's distance field.
fn grad_round_rect(px: f32, py: f32, hw: f32, hh: f32, r: f32) -> (f32, f32) {
    let qx = px.abs() - hw + r;
    let qy = py.abs() - hh + r;
    let (gx, gy) = if qx > 0.0 && qy > 0.0 {
        let l = (qx * qx + qy * qy).sqrt().max(1e-6);
        (qx / l, qy / l)
    } else if qx > qy {
        (1.0, 0.0)
    } else {
        (0.0, 1.0)
    };
    (gx * px.signum(), gy * py.signum())
}

/// Band opacity at `depth` px inside the glass edge (antialiased outer edge, soft inner end).
fn band_alpha(depth: f32, e: f32) -> f32 {
    let shape = (depth + 0.5).clamp(0.0, 1.0);
    shape * (1.0 - smoothstep(e * (1.0 - SOFT), e, depth))
}

/// Share of the DWM-matched blur in the band colour at `depth` (0 = rim blur).
fn soft_mix(depth: f32, e: f32) -> f32 {
    smoothstep(e * MIX.0, e * MIX.1, depth)
}

/// Quarter-circle bend: 1 at the rim, 0 at the band's inner end.
fn bend(depth: f32, e: f32) -> f32 {
    let t = (1.0 - depth / e).clamp(0.0, 1.0);
    1.0 - (1.0 - t * t).max(0.0).sqrt()
}

// ---------------------------------------------------------------- wallpaper

/// What Windows shows on the dock's monitor.
struct Source {
    paths: Vec<String>,
    /// DESKTOP_WALLPAPER_POSITION: 0 center, 1 tile, 2 stretch, 3 fit, 4 fill, 5 span.
    pos: i32,
    bg: [f32; 3],
    /// The area the image is laid out on (the monitor; the whole desktop for span).
    area: RECT,
    info: String,
}

fn colorref_rgb(c: COLORREF) -> [f32; 3] {
    let c = c.0;
    [(c & 0xFF) as f32 / 255.0, ((c >> 8) & 0xFF) as f32 / 255.0, ((c >> 16) & 0xFF) as f32 / 255.0]
}

fn reg_string(sub: PCWSTR, name: PCWSTR) -> Option<String> {
    unsafe {
        let mut buf = [0u16; 520];
        let mut size = (buf.len() * 2) as u32;
        let r = RegGetValueW(HKEY_CURRENT_USER, sub, name, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size));
        (r == ERROR_SUCCESS).then(|| crate::util::from_wide(&buf))
    }
}

fn take_pwstr(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = unsafe { p.to_string().unwrap_or_default() };
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    s
}

fn union(a: RECT, b: RECT) -> RECT {
    RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) }
}

fn overlap(a: RECT, b: RECT) -> i64 {
    let w = (a.right.min(b.right) - a.left.max(b.left)).max(0) as i64;
    let h = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0) as i64;
    w * h
}

/// The current wallpaper of the monitor `mon` (needs COM on the calling thread).
fn resolve(mon: RECT) -> std::result::Result<Source, String> {
    let transcoded = std::env::var_os("APPDATA")
        .map(|a| std::path::PathBuf::from(a).join("Microsoft\\Windows\\Themes\\TranscodedWallpaper").to_string_lossy().into_owned());
    let spi = crate::system::shell::wallpaper_path().unwrap_or_default();
    let sys_bg = colorref_rgb(COLORREF(unsafe { windows::Win32::Graphics::Gdi::GetSysColor(windows::Win32::Graphics::Gdi::COLOR_DESKTOP) }));
    let via_api = unsafe {
        (|| -> windows::core::Result<(String, i32, [f32; 3], RECT, String)> {
            let dw: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)?;
            let n = dw.GetMonitorDevicePathCount()?;
            let (mut best, mut best_ov, mut all) = (None::<String>, 0i64, None::<RECT>);
            for i in 0..n {
                let Ok(id) = dw.GetMonitorDevicePathAt(i) else { continue };
                let id = take_pwstr(id);
                let Ok(r) = dw.GetMonitorRECT(&HSTRING::from(id.as_str())) else { continue };
                all = Some(all.map(|a| union(a, r)).unwrap_or(r));
                let ov = overlap(r, mon);
                if ov > best_ov {
                    best_ov = ov;
                    best = Some(id);
                }
            }
            let path = match &best {
                Some(id) => take_pwstr(dw.GetWallpaper(&HSTRING::from(id.as_str()))?),
                None => take_pwstr(dw.GetWallpaper(PCWSTR::null())?),
            };
            let pos = dw.GetPosition().map(|p| p.0).unwrap_or(4);
            let bg = dw.GetBackgroundColor().map(colorref_rgb).unwrap_or(sys_bg);
            let slideshow = dw.GetStatus().map(|s| s.0 & DSS_SLIDESHOW.0 != 0).unwrap_or(false);
            let info = format!("IDesktopWallpaper monitor={} slideshow={slideshow}", best.as_deref().unwrap_or("(all)"));
            Ok((path, pos, bg, all.unwrap_or(mon), info))
        })()
    };
    let (path, pos, bg, desktop, info) = match via_api {
        Ok(v) => v,
        Err(e) => {
            // No IDesktopWallpaper: the classic per-user settings.
            let style = reg_string(w!("Control Panel\\Desktop"), w!("WallpaperStyle")).and_then(|v| v.trim().parse::<i32>().ok()).unwrap_or(10);
            let tile = reg_string(w!("Control Panel\\Desktop"), w!("TileWallpaper")).is_some_and(|v| v.trim() == "1");
            let pos = match (style, tile) {
                (0, true) => 1,
                (0, false) => 0,
                (2, _) => 2,
                (6, _) => 3,
                (22, _) => 5,
                _ => 4,
            };
            (spi.clone(), pos, sys_bg, mon, format!("registry (IDesktopWallpaper: {e})"))
        }
    };
    if path.trim().is_empty() && spi.trim().is_empty() {
        return Err("solid colour background (nothing to refract)".into());
    }
    let mut paths = Vec::new();
    for p in [Some(path), Some(spi), transcoded].into_iter().flatten() {
        if !p.trim().is_empty() && !paths.contains(&p) {
            paths.push(p);
        }
    }
    let area = if pos == 5 { desktop } else { mon };
    Ok(Source { paths, pos, bg, area, info })
}

/// The wallpaper decoded at reduced size, with the screen -> image mapping Windows uses.
struct Wall {
    /// Premultiplied BGRA (wallpapers are opaque).
    px: Vec<u8>,
    w: usize,
    h: usize,
    /// Decoded pixel u = (screen x - ax) * sx (same for y).
    ax: f32,
    ay: f32,
    sx: f32,
    sy: f32,
    tile: bool,
    bg: [f32; 3],
    path: String,
    /// Original image size.
    iw: u32,
    ih: u32,
}

impl Wall {
    /// Colour at screen position (x, y) (a pixel centre), bilinear.
    fn at(&self, x: f32, y: f32) -> [f32; 3] {
        let (mut u, mut v) = ((x - self.ax) * self.sx, (y - self.ay) * self.sy);
        let (w, h) = (self.w as f32, self.h as f32);
        if self.tile {
            u = u.rem_euclid(w);
            v = v.rem_euclid(h);
        } else if u < 0.0 || v < 0.0 || u >= w || v >= h {
            return self.bg;
        }
        let (u, v) = ((u - 0.5).clamp(0.0, w - 1.0), (v - 0.5).clamp(0.0, h - 1.0));
        let (x0, y0) = (u.floor() as usize, v.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (fx, fy) = (u - x0 as f32, v - y0 as f32);
        let p = |x: usize, y: usize| {
            let i = (y * self.w + x) * 4;
            [self.px[i + 2] as f32, self.px[i + 1] as f32, self.px[i] as f32]
        };
        let (a, b, c, d) = (p(x0, y0), p(x1, y0), p(x0, y1), p(x1, y1));
        let mut o = [0.0; 3];
        for k in 0..3 {
            let top = a[k] + (b[k] - a[k]) * fx;
            let bot = c[k] + (d[k] - c[k]) * fx;
            o[k] = (top + (bot - top) * fy) / 255.0;
        }
        o
    }
}

/// Decode `src` laid out on its area, at about 1/`ds` of the size it is shown at.
fn load_wall(src: &Source, ds: f32) -> std::result::Result<Wall, String> {
    let mut last = String::from("no wallpaper file");
    for path in &src.paths {
        match decode(path, src, ds) {
            Ok(w) => return Ok(w),
            Err(e) => last = format!("{path}: {e}"),
        }
    }
    Err(last)
}

fn decode(path: &str, src: &Source, ds: f32) -> std::result::Result<Wall, String> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
        let dec = wic.CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).map_err(|e| e.to_string())?;
        let frame = dec.GetFrame(0).map_err(|e| e.to_string())?;
        let (mut iw, mut ih) = (0u32, 0u32);
        frame.GetSize(&mut iw, &mut ih).map_err(|e| e.to_string())?;
        if iw == 0 || ih == 0 {
            return Err("empty image".into());
        }
        let (aw, ah) = ((src.area.right - src.area.left).max(1) as f32, (src.area.bottom - src.area.top).max(1) as f32);
        let (fw, fh) = (iw as f32, ih as f32);
        // Screen size of one image pixel (kx, ky) and the image origin on the area (ox, oy).
        let (kx, ky, ox, oy, tile) = match src.pos {
            0 => (1.0, 1.0, ((aw - fw) / 2.0).floor(), ((ah - fh) / 2.0).floor(), false),
            1 => (1.0, 1.0, 0.0, 0.0, true),
            2 => (aw / fw, ah / fh, 0.0, 0.0, false),
            3 => {
                let k = (aw / fw).min(ah / fh);
                (k, k, (aw - fw * k) / 2.0, (ah - fh * k) / 2.0, false)
            }
            // 4 fill, 5 span (fill over the whole desktop), anything else.
            _ => {
                let k = (aw / fw).max(ah / fh);
                (k, k, (aw - fw * k) / 2.0, (ah - fh * k) / 2.0, false)
            }
        };
        let dw = ((fw * kx / ds).round() as u32).clamp(1, iw.min(8192));
        let dh = ((fh * ky / ds).round() as u32).clamp(1, ih.min(8192));
        let scaler = wic.CreateBitmapScaler().map_err(|e| e.to_string())?;
        scaler.Initialize(&frame, dw, dh, WICBitmapInterpolationModeFant).map_err(|e| e.to_string())?;
        let conv = wic.CreateFormatConverter().map_err(|e| e.to_string())?;
        conv.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)
            .map_err(|e| e.to_string())?;
        let mut px = vec![0u8; (dw * dh * 4) as usize];
        conv.CopyPixels(std::ptr::null(), dw * 4, &mut px).map_err(|e| e.to_string())?;
        Ok(Wall {
            px,
            w: dw as usize,
            h: dh as usize,
            ax: src.area.left as f32 + ox,
            ay: src.area.top as f32 + oy,
            sx: dw as f32 / (fw * kx),
            sy: dh as f32 / (fh * ky),
            tile,
            bg: src.bg,
            path: path.to_string(),
            iw,
            ih,
        })
    }
}

// ---------------------------------------------------------------- blurred field

/// The blurred, face-mapped backdrop under the dock (+ margin), at 1/`ds` resolution.
pub struct Field {
    /// Screen position of the field's top-left corner.
    x0: f32,
    y0: f32,
    ds: f32,
    w: usize,
    h: usize,
    /// sRGB 8-bit (the blur is done in f32 first).
    px: Vec<[u8; 3]>,
}

impl Field {
    /// Wallpaper under the dock blurred with `sigma` (px), sampled every `ds` px (each sample
    /// the mean of `ss` x `ss` taps, so a coarse field doesn't alias). Past the monitor edge
    /// the image repeats its edge pixels (`mirror` = false, like DWM's blur) or is mirrored
    /// (the rim: a bent view past the screen edge shows a reflection, not smeared streaks).
    fn build(spec: &Spec, wall: &Wall, sigma: f32, ds: f32, ss: usize, recipe: bool, mirror: bool) -> Field {
        let m = (spec.pull() + 3.0 * sigma).ceil() + 2.0;
        let mon = spec.mon;
        let (x0, y0) = (mon.left as f32 - m, spec.top as f32 - m);
        let w = (((mon.right - mon.left) as f32 + 2.0 * m) / ds).ceil() as usize;
        let h = ((spec.h as f32 + 2.0 * m) / ds).ceil() as usize;
        let mut px = vec![[0.0f32; 3]; w * h];
        let (lx, hx) = (mon.left as f32 + 0.5, mon.right as f32 - 0.5);
        let (ly, hy) = (mon.top as f32 + 0.5, mon.bottom as f32 - 0.5);
        let fold = |v: f32, lo: f32, hi: f32| {
            let v = if !mirror {
                v
            } else if v > hi {
                2.0 * hi - v
            } else if v < lo {
                2.0 * lo - v
            } else {
                v
            };
            v.clamp(lo, hi)
        };
        let ss = ss.max(1);
        let inv = 1.0 / (ss * ss) as f32;
        for j in 0..h {
            for i in 0..w {
                let mut acc = [0.0f32; 3];
                for sj in 0..ss {
                    let y = fold(y0 + (j as f32 + (sj as f32 + 0.5) / ss as f32) * ds, ly, hy);
                    for si in 0..ss {
                        let x = fold(x0 + (i as f32 + (si as f32 + 0.5) / ss as f32) * ds, lx, hx);
                        let c = wall.at(x, y);
                        for k in 0..3 {
                            acc[k] += c[k];
                        }
                    }
                }
                px[j * w + i] = acc.map(|v| v * inv);
            }
        }
        // Box blur x3 ≈ Gaussian: n passes of width b give sigma² = n(b²−1)/12.
        let sw = sigma / ds;
        let r = (((4.0 * sw * sw + 1.0).sqrt() - 1.0) / 2.0).round().max(0.0) as usize;
        if r > 0 {
            blur(&mut px, w, h, r);
        }
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let px = px.into_iter().map(|c| if recipe { face(c) } else { c }).map(|c| c.map(q)).collect();
        Field { x0, y0, ds, w, h, px }
    }

    /// Colour at screen position (x, y), bilinear, clamped to the field.
    fn sample(&self, x: f32, y: f32) -> [f32; 3] {
        let u = ((x - self.x0) / self.ds - 0.5).clamp(0.0, (self.w - 1) as f32);
        let v = ((y - self.y0) / self.ds - 0.5).clamp(0.0, (self.h - 1) as f32);
        let (x0, y0) = (u as usize, v as usize);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (fx, fy) = (u - x0 as f32, v - y0 as f32);
        let (a, b) = (self.px[y0 * self.w + x0], self.px[y0 * self.w + x1]);
        let (c, d) = (self.px[y1 * self.w + x0], self.px[y1 * self.w + x1]);
        let mut o = [0.0; 3];
        for k in 0..3 {
            let top = a[k] as f32 + (b[k] as f32 - a[k] as f32) * fx;
            let bot = c[k] as f32 + (d[k] as f32 - c[k] as f32) * fx;
            o[k] = (top + (bot - top) * fy) / 255.0;
        }
        o
    }
}

/// The two backdrops the band is made of: lightly blurred (rim) and DWM-matched (inner end).
pub struct Fields {
    rim: Field,
    soft: Field,
}

impl Fields {
    /// Band colour at screen (x, y); `mix` = share of the DWM-matched blur.
    fn at(&self, x: f32, y: f32, mix: f32) -> [f32; 3] {
        if mix >= 1.0 {
            return self.soft.sample(x, y);
        }
        let a = self.rim.sample(x, y);
        if mix <= 0.0 {
            return a;
        }
        let b = self.soft.sample(x, y);
        [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * mix)
    }
}

/// Apple's face recipe (clear): luma levels into [black, white], then saturation, Rec.709 luma.
fn face(c: [f32; 3]) -> [f32; 3] {
    // Same as the DWM face matrix (backdrop.rs): black + (white - black)·Y + sat·(c - Y).
    let f = backdrop::CLEAR;
    let y = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let l = f.black + (f.white - f.black) * y;
    c.map(|v| (l + f.sat * (v - y)).clamp(0.0, 1.0))
}

/// Separable box blur, 3 passes per axis, edges clamped.
fn blur(px: &mut [[f32; 3]], w: usize, h: usize, r: usize) {
    let mut tmp = vec![[0.0f32; 3]; w.max(h)];
    for _ in 0..3 {
        for j in 0..h {
            box_line(px, j * w, 1, w, r, &mut tmp);
        }
        for i in 0..w {
            box_line(px, i, w, h, r, &mut tmp);
        }
    }
}

fn box_line(px: &mut [[f32; 3]], start: usize, stride: usize, n: usize, r: usize, tmp: &mut [[f32; 3]]) {
    let get = |px: &[[f32; 3]], k: isize| px[start + (k.clamp(0, n as isize - 1) as usize) * stride];
    let inv = 1.0 / (2 * r + 1) as f32;
    let ri = r as isize;
    let mut acc = [0.0f32; 3];
    for k in -ri..=ri {
        let v = get(px, k);
        for c in 0..3 {
            acc[c] += v[c];
        }
    }
    for k in 0..n as isize {
        tmp[k as usize] = acc.map(|a| a * inv);
        let (add, sub) = (get(px, k + ri + 1), get(px, k - ri));
        for c in 0..3 {
            acc[c] += add[c] - sub[c];
        }
    }
    for k in 0..n {
        px[start + k * stride] = tmp[k];
    }
}

#[inline]
fn put(out: &mut [u8], i: usize, c: [f32; 3], a: f32) {
    let q = |v: f32| (v * a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    out[i] = q(c[2]);
    out[i + 1] = q(c[1]);
    out[i + 2] = q(c[0]);
    out[i + 3] = (a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
}

/// The straight top and bottom bands across the whole monitor (premultiplied BGRA): rows
/// `0..rows` are the top band, `rows..2*rows` the bottom band.
fn bake_strip(spec: &Spec, fields: &Fields) -> Vec<u8> {
    let (e, pull, rows) = (spec.edge(), spec.pull(), spec.rows());
    let mw = (spec.mon.right - spec.mon.left).max(1) as usize;
    let mut out = vec![0u8; mw * 2 * rows as usize * 4];
    for k in 0..2 * rows {
        // Dock-local y of the row's centre, its depth inside the edge, and the outward normal.
        let (y, depth, dir) = if k < rows {
            let y = k as f32 + 0.5;
            (y, y, -1.0)
        } else {
            let y = (spec.h - 2 * rows + k) as f32 + 0.5;
            (y, spec.h as f32 - y, 1.0)
        };
        let a = band_alpha(depth, e);
        if a <= 0.0 {
            continue;
        }
        let sy = spec.top as f32 + y + dir * pull * bend(depth, e);
        let mix = soft_mix(depth, e);
        let row = k as usize * mw * 4;
        for x in 0..mw {
            let c = fields.at(spec.mon.left as f32 + x as f32 + 0.5, sy, mix);
            put(&mut out, row + x * 4, c, a);
        }
    }
    out
}

/// Displacement map of the left rounded end, dock-local: (dx, dy, alpha, blur mix) per pixel,
/// `cap_w` columns by `h` rows. The right end is its mirror image.
fn cap_map(spec: &Spec) -> Vec<[f32; 4]> {
    let (cw, h) = (spec.cap_w() as usize, spec.h.max(1) as usize);
    let (e, pull) = (spec.edge(), spec.pull());
    // Any width works as long as the far end is out of reach.
    let hw = (cw as f32 * 2.0 + spec.h as f32) * 2.0;
    let hh = spec.hh();
    let (rs, rg) = (spec.shape_radius(), spec.grad_radius());
    let mut m = vec![[0.0f32; 4]; cw * h];
    for j in 0..h {
        for i in 0..cw {
            let (px, py) = (i as f32 + 0.5 - hw, j as f32 + 0.5 - hh);
            let depth = -sd_round_rect(px, py, hw, hh, rs);
            let a = band_alpha(depth, e);
            if a <= 0.0 {
                continue;
            }
            let (nx, ny) = grad_round_rect(px, py, hw, hh, rg);
            let k = pull * bend(depth, e);
            m[j * cw + i] = [nx * k, ny * k, a, soft_mix(depth, e)];
        }
    }
    m
}

/// The result of a bake (made on a worker thread).
pub struct Bake {
    spec: Spec,
    fields: Fields,
    strip: Vec<u8>,
    pub info: String,
    pub ms: f32,
}

/// Decode, blur and bake the straight bands for `spec`. Needs COM on the calling thread.
fn bake(spec: &Spec, recipe: bool) -> std::result::Result<Bake, String> {
    let t0 = Instant::now();
    if spec.h < 4 || spec.mon.right <= spec.mon.left {
        return Err("no dock".into());
    }
    let src = resolve(spec.mon)?;
    // Rim field at 1/2..1/4 resolution (sigma ~3 work px); the matched one coarser (sigma
    // ~8 work px, each sample averaging the rim-resolution taps under it).
    let ds_rim = (spec.rim_sigma() / 3.0).round().clamp(2.0, 4.0);
    let ss = ((spec.sigma() / 8.0) / ds_rim).round().clamp(1.0, 6.0);
    let ds_soft = ds_rim * ss;
    let wall = load_wall(&src, ds_rim)?;
    let t1 = t0.elapsed().as_secs_f32() * 1000.0;
    let rim = Field::build(spec, &wall, spec.rim_sigma(), ds_rim, 1, recipe, true);
    let soft = Field::build(spec, &wall, spec.sigma(), ds_soft, ss as usize, recipe, false);
    let fields = Fields { rim, soft };
    let t2 = t0.elapsed().as_secs_f32() * 1000.0;
    let strip = bake_strip(spec, &fields);
    let ms = t0.elapsed().as_secs_f32() * 1000.0;
    let info = format!(
        "{} | {} {}x{} pos={} area=({},{},{},{}) | rim {}x{} @1/{}, soft {}x{} @1/{} | decode {t1:.1} ms, blur {:.1} ms, strip {:.1} ms",
        src.info,
        wall.path,
        wall.iw,
        wall.ih,
        src.pos,
        src.area.left,
        src.area.top,
        src.area.right,
        src.area.bottom,
        fields.rim.w,
        fields.rim.h,
        ds_rim,
        fields.soft.w,
        fields.soft.h,
        ds_soft,
        t2 - t1,
        ms - t2
    );
    Ok(Bake { spec: *spec, fields, strip, info, ms })
}

// ---------------------------------------------------------------- baked band (UI thread)

struct Cur {
    spec: Spec,
    fields: Fields,
    /// Strip pixels until they are made into `strip`.
    strip_px: Vec<u8>,
    strip: Option<ID2D1Bitmap>,
    cap: Vec<[f32; 4]>,
    /// Left / right end bitmaps and the screen x they were gathered for.
    caps: Option<(ID2D1Bitmap, ID2D1Bitmap)>,
    caps_at: (i32, i32),
    buf: Vec<u8>,
}

fn bitmap(rt: &ID2D1RenderTarget, w: i32, h: i32, px: &[u8]) -> Option<ID2D1Bitmap> {
    let props = D2D1_BITMAP_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0,
        dpiY: 96.0,
    };
    unsafe { rt.CreateBitmap(D2D_SIZE_U { width: w as u32, height: h as u32 }, Some(px.as_ptr() as *const _), (w * 4) as u32, &props).ok() }
}

impl Cur {
    fn new(b: Bake) -> Cur {
        let cap = cap_map(&b.spec);
        Cur { spec: b.spec, fields: b.fields, strip_px: b.strip, strip: None, cap, caps: None, caps_at: (i32::MIN, i32::MIN), buf: Vec::new() }
    }

    /// Gather one end at screen x `left` into `buf` (premultiplied BGRA).
    fn gather(&mut self, left: i32, mirror: bool) {
        let (cw, h) = (self.spec.cap_w() as usize, self.spec.h as usize);
        self.buf.clear();
        self.buf.resize(cw * h * 4, 0);
        let top = self.spec.top as f32;
        for j in 0..h {
            for i in 0..cw {
                let mi = if mirror { cw - 1 - i } else { i };
                let [dx, dy, a, mix] = self.cap[j * cw + mi];
                if a <= 0.0 {
                    continue;
                }
                let dx = if mirror { -dx } else { dx };
                let c = self.fields.at(left as f32 + i as f32 + 0.5 + dx, top + j as f32 + 0.5 + dy, mix);
                put(&mut self.buf, (j * cw + i) * 4, c, a);
            }
        }
    }

    /// Draw the band for the glass at (l, t) .. (l + w, t + h) in `rt` coordinates; `origin_x` =
    /// screen x of the target's x = 0.
    unsafe fn draw(&mut self, rt: &ID2D1RenderTarget, l: f32, t: f32, w: f32, origin_x: i32, opacity: f32) {
        let spec = self.spec;
        let (cw, h, rows) = (spec.cap_w(), spec.h, spec.rows());
        let (li, wi) = (l.round() as i32, w.round() as i32);
        if wi < 2 * cw {
            return;
        }
        let mw = spec.mon.right - spec.mon.left;
        if self.strip.is_none() && !self.strip_px.is_empty() {
            self.strip = bitmap(rt, mw, 2 * rows, &self.strip_px);
            self.strip_px = Vec::new();
        }
        // The rounded ends, gathered where they are now (only when they moved).
        let at = (origin_x + li, origin_x + li + wi - cw);
        if self.caps.is_none() || self.caps_at != at {
            self.gather(at.0, false);
            let lb = match &self.caps {
                Some((b, _)) => b.CopyFromMemory(None, self.buf.as_ptr() as *const _, (cw * 4) as u32).ok().map(|_| b.clone()),
                None => bitmap(rt, cw, h, &self.buf),
            };
            self.gather(at.1, true);
            let rb = match &self.caps {
                Some((_, b)) => b.CopyFromMemory(None, self.buf.as_ptr() as *const _, (cw * 4) as u32).ok().map(|_| b.clone()),
                None => bitmap(rt, cw, h, &self.buf),
            };
            self.caps = lb.zip(rb);
            self.caps_at = at;
        }
        let near = D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR;
        let (lf, tf, cwf, hf, rf_) = (li as f32, t.round(), cw as f32, h as f32, rows as f32);
        if let Some(strip) = &self.strip {
            // Straight part: the same screen columns of the monitor-wide strip.
            let sx0 = (origin_x + li + cw - spec.mon.left).clamp(0, mw);
            let sx1 = (origin_x + li + wi - cw - spec.mon.left).clamp(0, mw);
            if sx1 > sx0 {
                let dx0 = (sx0 + spec.mon.left - origin_x) as f32;
                let dx1 = (sx1 + spec.mon.left - origin_x) as f32;
                let (a, b) = (sx0 as f32, sx1 as f32);
                rt.DrawBitmap(strip, Some(&rf(dx0, tf, dx1, tf + rf_)), opacity, near, Some(&rf(a, 0.0, b, rf_)));
                rt.DrawBitmap(strip, Some(&rf(dx0, tf + hf - rf_, dx1, tf + hf)), opacity, near, Some(&rf(a, rf_, b, 2.0 * rf_)));
            }
        }
        if let Some((lb, rb)) = &self.caps {
            rt.DrawBitmap(lb, Some(&rf(lf, tf, lf + cwf, tf + hf)), opacity, near, None);
            let rx = (li + wi - cw) as f32;
            rt.DrawBitmap(rb, Some(&rf(rx, tf, rx + cwf, tf + hf)), opacity, near, None);
        }
    }
}

type Slot = Arc<Mutex<Option<(u64, std::result::Result<Bake, String>)>>>;

/// The dock's liquid edge: bake requests, the baked band, visibility and its fade.
pub struct Lens {
    notify: HWND,
    enabled: bool,
    /// Game mode: no bakes (a request made meanwhile runs when it ends).
    paused: bool,
    deferred: bool,
    covered: bool,
    spec: Option<Spec>,
    gen: u64,
    slot: Slot,
    /// A bake thread is at work (it clears this as it ends).
    busy: Arc<AtomicBool>,
    /// Asked again meanwhile: the next bake starts when that one is collected.
    again: bool,
    cur: Option<Cur>,
    alpha: f32,
}

impl Lens {
    pub fn new(notify: HWND) -> Lens {
        Lens {
            notify,
            enabled: false,
            paused: false,
            deferred: false,
            covered: true,
            spec: None,
            gen: 0,
            slot: Arc::new(Mutex::new(None)),
            busy: Arc::new(AtomicBool::new(false)),
            again: false,
            cur: None,
            alpha: 0.0,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Enabled and a band is baked (otherwise there is nothing to show or hide: no checks).
    pub fn active(&self) -> bool {
        self.enabled && self.cur.is_some()
    }

    /// `dock_lens` and real glass (not Reduce Transparency / solid / contrast). true = changed.
    pub fn set_enabled(&mut self, on: bool) -> bool {
        if on == self.enabled {
            return false;
        }
        self.enabled = on;
        if on {
            self.request();
        } else {
            // Free everything (the field and bitmaps are ~1-2 MB).
            self.gen += 1;
            self.again = false;
            self.cur = None;
            self.alpha = 0.0;
        }
        true
    }

    pub fn set_paused(&mut self, on: bool) {
        self.paused = on;
        if !on && std::mem::take(&mut self.deferred) {
            self.request();
        }
    }

    /// The dock was laid out: bake again if its monitor, height, rest line or scale changed.
    pub fn configure(&mut self, spec: Spec) {
        if self.spec == Some(spec) {
            return;
        }
        self.spec = Some(spec);
        self.request();
    }

    /// WM_SETTINGCHANGE / SPI_SETDESKWALLPAPER (also a slideshow step or a new Spotlight image).
    pub fn wallpaper_changed(&mut self) {
        self.request();
    }

    fn request(&mut self) {
        let Some(spec) = self.spec.filter(|_| self.enabled) else { return };
        if self.paused {
            self.deferred = true;
            return;
        }
        self.gen += 1;
        // One bake at a time: dragging the icon size asks once per step, and every bake decodes
        // the wallpaper on its own thread. The running one is out of date now (its result is
        // dropped by `gen`); `collect` starts the newest request when it ends.
        if self.busy.swap(true, Ordering::AcqRel) {
            self.again = true;
            return;
        }
        self.again = false;
        let (gen, slot, target, busy) = (self.gen, self.slot.clone(), self.notify.0 as isize, self.busy.clone());
        let spawned = std::thread::Builder::new().name("aroot-lens".into()).spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let r = bake(&spec, true);
            unsafe { CoUninitialize() };
            if let Ok(mut s) = slot.lock() {
                // An older bake that finishes late never replaces a newer one.
                if s.as_ref().is_none_or(|(g, _)| *g < gen) {
                    *s = Some((gen, r));
                }
            }
            busy.store(false, Ordering::Release);
            unsafe {
                let _ = PostMessageW(Some(HWND(target as *mut _)), WM_APP_LENS, WPARAM(0), LPARAM(0));
            }
        });
        if spawned.is_err() {
            self.busy.store(false, Ordering::Release);
        }
    }

    /// Take a finished bake. true = something changed (render the dock and run the animation).
    pub fn collect(&mut self) -> bool {
        // Asked again while that bake ran (see `request`): the newest one starts now.
        if self.again && !self.busy.load(Ordering::Acquire) {
            self.request();
        }
        let Some((gen, r)) = self.slot.lock().ok().and_then(|mut s| s.take()) else { return false };
        if gen != self.gen || !self.enabled {
            return false;
        }
        match r {
            Ok(b) if Some(b.spec) == self.spec => {
                crate::util::log(&format!("lens: baked in {:.1} ms ({})", b.ms, b.info));
                self.cur = Some(Cur::new(b));
            }
            Ok(_) => return false,
            Err(e) => {
                crate::util::log(&format!("lens: off ({e})"));
                self.cur = None;
            }
        }
        true
    }

    /// A window lies over the dock (or no longer). true = changed (run the animation).
    pub fn set_covered(&mut self, covered: bool) -> bool {
        std::mem::replace(&mut self.covered, covered) != covered
    }

    fn ready(&self) -> bool {
        self.enabled && !self.covered && self.cur.as_ref().is_some_and(|c| Some(c.spec) == self.spec)
    }

    /// Advance the fade; `rest` = the dock is shown and not sliding. true = still moving.
    pub fn step(&mut self, dt: f32, rest: bool) -> bool {
        let target = if rest && self.ready() { 1.0 } else { 0.0 };
        if self.alpha == target {
            return false;
        }
        let d = dt / FADE_SECS;
        self.alpha = if target > self.alpha { (self.alpha + d).min(target) } else { (self.alpha - d).max(target) };
        true
    }

    /// Draw the band under the glass at overlay (l, t) with width `w`; `ov_x` = screen x of the
    /// overlay. Call inside BeginDraw, before the glass bitmap.
    /// Anything to draw this frame (the caller sets up a clip only then).
    pub fn visible(&self) -> bool {
        self.alpha > 0.0 && self.enabled && self.cur.is_some()
    }

    pub fn draw(&mut self, rt: &ID2D1RenderTarget, l: f32, t: f32, w: f32, ov_x: i32) {
        if self.alpha <= 0.0 || !self.enabled {
            return;
        }
        let a = self.alpha * self.alpha * (3.0 - 2.0 * self.alpha);
        let spec = self.spec;
        // A band baked for an older layout (scale / size changed) would not line up: never drawn.
        if let Some(c) = self.cur.as_mut().filter(|c| Some(c.spec) == spec) {
            unsafe { c.draw(rt, l, t, w, ov_x, a) };
        }
    }
}

// ---------------------------------------------------------------- what is under the dock

/// Window `h` covers some of `zone` (screen px): visible, not minimized or cloaked, not ours,
/// not the desktop, not a click-through overlay, and its visible frame intersects.
pub fn window_over(h: HWND, zone: RECT) -> bool {
    unsafe {
        if h.is_invalid() || !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_err() || overlap(r, zone) == 0 {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            return false;
        }
        let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
        if ex.contains(WS_EX_LAYERED) {
            // Click-through overlays (GPU overlays, Game Bar) draw nothing most of the time.
            if ex.contains(WS_EX_TRANSPARENT) {
                return false;
            }
            let (mut a, mut f) = (255u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
            if GetLayeredWindowAttributes(h, None, Some(&mut a), Some(&mut f)).is_ok() && f.contains(LWA_ALPHA) && a == 0 {
                return false;
            }
        }
        if crate::system::sysinfo::is_desktop_class(&crate::system::sysinfo::class_name(h)) || crate::system::sysinfo::is_cloaked(h) {
            return false;
        }
        // The visible frame, without the invisible resize borders.
        let mut fr = r;
        let _ = DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut fr as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32);
        overlap(fr, zone) > 0
    }
}

/// Any top-level window other than `except` covering some of `zone`. Cheap: only windows
/// whose rect intersects get the DWM queries.
pub fn windows_over(zone: RECT, except: HWND) -> bool {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<HWND>);
        v.push(h);
        TRUE
    }
    let mut all: Vec<HWND> = Vec::with_capacity(256);
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut all as *mut _ as isize));
    }
    live_wallpaper(zone) || all.into_iter().any(|h| h != except && window_over(h, zone))
}

/// `h` lives inside the desktop (its parent is Progman or a WorkerW): a live wallpaper window.
pub fn desktop_child(h: HWND) -> bool {
    unsafe {
        let p = GetAncestor(h, GA_PARENT);
        !p.is_invalid() && p != GetDesktopWindow() && matches!(crate::system::sysinfo::class_name(p).as_str(), "WorkerW" | "Progman")
    }
}

/// A live wallpaper (Wallpaper Engine, Lively, ...) draws in a window inside the desktop's
/// WorkerW / Progman over `zone`: then the wallpaper file is not what is on screen. The icon
/// view (SHELLDLL_DefView) is not one.
pub fn live_wallpaper(zone: RECT) -> bool {
    // The desktop hosts: Progman and the top-level WorkerW windows (found by class, cheap).
    let mut hosts: Vec<HWND> = Vec::new();
    unsafe {
        if let Ok(p) = FindWindowW(w!("Progman"), PCWSTR::null()) {
            hosts.push(p);
        }
        let mut prev: Option<HWND> = None;
        while let Ok(h) = FindWindowExW(None, prev, w!("WorkerW"), PCWSTR::null()) {
            if h.is_invalid() || hosts.len() > 64 {
                break;
            }
            hosts.push(h);
            prev = Some(h);
        }
    }
    // Direct children (and grandchildren under a WorkerW) that are visible and over the zone.
    let shows = |h: HWND| unsafe {
        let mut r = RECT::default();
        IsWindowVisible(h).as_bool() && GetWindowRect(h, &mut r).is_ok() && overlap(r, zone) > 0
    };
    let children = |h: HWND| unsafe {
        let mut v = Vec::new();
        let mut c = GetWindow(h, GW_CHILD).unwrap_or_default();
        while !c.is_invalid() && v.len() < 64 {
            v.push(c);
            c = GetWindow(c, GW_HWNDNEXT).unwrap_or_default();
        }
        v
    };
    let found = hosts.into_iter().filter(|&h| unsafe { IsWindowVisible(h).as_bool() }).any(|host| {
        children(host).into_iter().any(|c| match crate::system::sysinfo::class_name(c).as_str() {
            "SHELLDLL_DefView" => false,
            "WorkerW" => shows(c) && children(c).into_iter().any(|g| crate::system::sysinfo::class_name(g) != "SHELLDLL_DefView" && shows(g)),
            _ => shows(c),
        })
    });
    // Say so once per change (why the lens is off).
    static LAST: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    let v = if found { 2 } else { 1 };
    if LAST.swap(v, std::sync::atomic::Ordering::Relaxed) != v && found {
        crate::util::log("lens: a live wallpaper is on screen, the liquid edge stays off");
    }
    found
}

// ---------------------------------------------------------------- off-screen check

#[cfg(aroot_dev)]
/// `aroot --lens-render <dir>`: bake the band from this PC's real wallpaper at scale 1.0,
/// 1.25 and 1.5 (dock laid out as `Dock::configure` does, 10 icons + Trash) and write PNGs:
/// `1-wallpaper` (what lies under the dock), `2-band` (the band alone), `3-band-over-blur`
/// (band over the blurred backdrop), `4-glass` (+ the current glass drawing), `5-nolens`
/// (the same without the band), `6-calib` (blur only, no face recipe, as DWM draws today),
/// plus lens-report.txt with timings. No window, no running instance touched.
pub fn render_png(dir: &std::path::Path) {
    use crate::ui::gfx::*;
    let _ = std::fs::create_dir_all(dir);
    let mut rep = String::new();
    let (mon, real_s) = unsafe {
        use windows::Win32::Graphics::Gdi::*;
        use windows::Win32::UI::HiDpi::*;
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(hmon, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (mi.rcMonitor, dx as f32 / 96.0)
    };
    rep.push_str(&format!("monitor ({},{},{},{}) scale {real_s}\r\n", mon.left, mon.top, mon.right, mon.bottom));
    let cfg = crate::config::Config::load();
    let dark = match cfg.theme {
        crate::config::Theme::Dark => true,
        crate::config::Theme::Light => false,
        crate::config::Theme::Auto => crate::system::shell::system_dark_mode(),
    };
    let pal = Palette::new(dark, cfg.glass_tint, cfg.accent);
    let Ok(g) = Gfx::new() else { return };
    rep.push_str(&format!("live wallpaper over the dock area: {}
", live_wallpaper(RECT { top: mon.bottom - 200, ..mon })));
    let mut scales = vec![1.0f32, 1.25, 1.5];
    if !scales.contains(&real_s) {
        scales.push(real_s);
    }
    for s in scales {
        // Dock::configure's layout.
        let base = (cfg.icon_size * s).round().max(8.0);
        let (pad_top, pad_bottom, padx) = ((base * 0.075).round(), (base * 0.10).round(), (base * 0.10).round());
        let (spacing, sep_w) = ((base * 0.035).round(), (base * 0.28).round());
        let h = base + pad_top + pad_bottom;
        let radius = (h * 0.34).round();
        let margin = (6.0 * s).round();
        let n = 11.0;
        let w = (padx * 2.0 + n * base + (n - 1.0) * spacing + sep_w).round() as i32;
        let top = mon.bottom - margin as i32 - h as i32;
        let spec = Spec { mon, top, h: h as i32, radius, s };
        let tag = format!("lens-{s:.2}");
        let (b, raw) = match (bake(&spec, true), bake(&spec, false)) {
            (Ok(b), Ok(r)) => (b, r),
            (Err(e), _) | (_, Err(e)) => {
                rep.push_str(&format!("{tag}: no lens: {e}\r\n"));
                continue;
            }
        };
        rep.push_str(&format!(
            "{tag}: dock h={} radius={radius} w={w} top={top} edge={:.1} pull={:.1} sigma={:.1} rim sigma={:.1}\r\n",
            spec.h,
            spec.edge(),
            spec.pull(),
            spec.sigma(),
            spec.rim_sigma()
        ));
        rep.push_str(&format!("  bake {:.1} ms: {}\r\n", b.ms, b.info));
        let Ok(src) = resolve(mon) else { continue };
        let Ok(full) = load_wall(&src, 1.0) else { continue };
        let dl = mon.left + ((mon.right - mon.left) - w) / 2;
        let pad = (28.0 * s).round() as i32;
        let reg = RECT { left: (dl - pad).max(mon.left), top: (top - pad * 2).max(mon.top), right: (dl + w + pad).min(mon.right), bottom: mon.bottom };
        let (rw, rh) = (reg.right - reg.left, reg.bottom - reg.top);
        let (l, t) = ((dl - reg.left) as f32, (top - reg.top) as f32);
        // Backdrop: the wallpaper, with the blurred (DWM) backdrop inside the glass.
        let backdrop = |field: &Field| -> Vec<u8> {
            let mut px = vec![0u8; (rw * rh * 4) as usize];
            let (hw, hh) = (w as f32 / 2.0, spec.hh());
            for y in 0..rh {
                for x in 0..rw {
                    let (sx, sy) = ((reg.left + x) as f32 + 0.5, (reg.top + y) as f32 + 0.5);
                    let sd = sd_round_rect(sx - dl as f32 - hw, sy - top as f32 - hh, hw, hh, spec.shape_radius());
                    let k = (0.5 - sd).clamp(0.0, 1.0);
                    let (o, i) = (full.at(sx, sy), field.sample(sx, sy));
                    let c = [0, 1, 2].map(|j| o[j] * (1.0 - k) + i[j] * k);
                    put(&mut px, ((y * rw + x) * 4) as usize, c, 1.0);
                }
            }
            px
        };
        let blurred = backdrop(&b.fields.soft);
        let calib = backdrop(&raw.fields.soft);
        let wall_only: Vec<u8> = {
            let mut px = vec![0u8; (rw * rh * 4) as usize];
            for y in 0..rh {
                for x in 0..rw {
                    let c = full.at((reg.left + x) as f32 + 0.5, (reg.top + y) as f32 + 0.5);
                    put(&mut px, ((y * rw + x) * 4) as usize, c, 1.0);
                }
            }
            px
        };
        // Bitmaps belong to one render target: every shot gets fresh ones from these pixels.
        let strip_copy = b.strip.clone();
        let mut cur = Cur::new(b);
        let shot = |name: &str, bg: Option<&[u8]>, band: bool, glass: bool, cur: &mut Cur| -> Option<f32> {
            let surf = Surface::new(&g, rw, rh).ok()?;
            let rt: &ID2D1RenderTarget = &surf.rt;
            let mut gather_ms = 0.0;
            unsafe {
                rt.BeginDraw();
                rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
                if let Some(px) = bg {
                    if let Some(bmp) = bitmap(rt, rw, rh, px) {
                        rt.DrawBitmap(&bmp, None, 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
                    }
                }
                if band {
                    cur.caps = None;
                    cur.strip = None;
                    cur.strip_px = strip_copy.clone();
                    let t0 = Instant::now();
                    cur.draw(rt, l, t, w as f32, reg.left, 1.0);
                    gather_ms = t0.elapsed().as_secs_f32() * 1000.0;
                }
                if glass {
                    draw_glass(&g, rt, rf(l, t, l + w as f32, t + spec.h as f32), radius, s, &pal, pal.glass, true);
                }
                let _ = rt.EndDraw(None, None);
            }
            surf.save_png(&dir.join(format!("{tag}-{name}.png"))).ok()?;
            Some(gather_ms)
        };
        shot("1-wallpaper", Some(&wall_only), false, false, &mut cur);
        shot("2-band", None, true, false, &mut cur);
        let gather = shot("3-band-over-blur", Some(&blurred), true, false, &mut cur);
        shot("4-glass", Some(&blurred), true, true, &mut cur);
        shot("5-nolens", Some(&blurred), false, true, &mut cur);
        shot("6-calib", Some(&calib), false, true, &mut cur);
        // What a magnification frame costs: both ends re-gathered at a new x (warm buffers).
        let t0 = Instant::now();
        for k in 0..10 {
            cur.gather(dl + k, false);
            cur.gather(dl + w - spec.cap_w() + k, true);
        }
        let warm = t0.elapsed().as_secs_f32() * 100.0;
        rep.push_str(&format!("  ends + strip draw (cold, bitmaps created): {:.2} ms; per moved frame (2 end gathers): {warm:.3} ms\r\n", gather.unwrap_or(-1.0)));
        rep.push_str(&format!("  region ({},{},{},{}) dock at ({l},{t}) in it\r\n", reg.left, reg.top, reg.right, reg.bottom));
    }
    let _ = std::fs::write(dir.join("lens-report.txt"), rep);
}
