//! `--pour-render <dir>` (developer builds): glass pouring out of the Dock at 0, 30 ... 180 ms, through
//! the live shader, the live motion (`ui::pour`) and the real Dock, menu and preview card, put
//! together as DWM stacks their windows: the Dock's glass, the glass between, the Dock's icons, the
//! popup's glass, its content. No window, no capture, nothing on screen.

use std::path::Path;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::offline::{draw, gpu, Gpu};
use super::{plan, plan_pour, some, FORMAT};
use crate::ui::backdrop::Look;
use crate::ui::gfx::{self, Gfx, Palette, Surface};
use crate::ui::menu::MenuItem;
use crate::ui::pour::{Run, Source};

const MOMENTS: [f32; 8] = [0.0, 15.0, 30.0, 60.0, 90.0, 120.0, 150.0, 180.0];

/// The display in DIP.
const W: f32 = 760.0;
const H: f32 = 420.0;

/// A page of text (or our own wallpaper) as opaque pixels.
fn wall(g: &Gfx, w: u32, h: u32, s: f32, dark: bool, photo: bool) -> Option<Vec<u32>> {
    if photo {
        return Some(crate::system::look::wallpaper::render(w as usize, h as usize, dark).into_iter().map(|p| p | 0xFF00_0000).collect());
    }
    let surf = Surface::new(g, w as i32, h as i32).ok()?;
    let f = g.text_format(14.0 * s, DWRITE_FONT_WEIGHT_REGULAR).ok()?;
    unsafe {
        let rt = &surf.rt;
        rt.BeginDraw();
        let (page, ink) = if dark { (0.13, 0.82) } else { (1.0, 0.12) };
        rt.Clear(Some(&gfx::col(page, page, page, 1.0)));
        let b = rt.CreateSolidColorBrush(&gfx::col(ink, ink, ink, 1.0), None).ok()?;
        let line = "The water rises from the still surface as a round drop, hangs on to it by a thin neck for a moment and then parts from it. ";
        let v: Vec<u16> = line.repeat(2).encode_utf16().collect();
        let mut y = 8.0 * s;
        while y < h as f32 {
            rt.DrawText(&v, &f, &gfx::rf(12.0 * s, y, 4000.0 * s, y + 22.0 * s), &b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
            y += 21.0 * s;
        }
        rt.EndDraw(None, None).ok()?;
    }
    Some(surf.pixels().into_iter().map(|p| p | 0xFF00_0000).collect())
}

/// Premultiplied `src` (its place `at`) over `dst` (`w` wide), at opacity `a`.
fn over(dst: &mut [u32], w: i32, h: i32, src: &[u32], at: RECT, a: f32) {
    let sw = at.right - at.left;
    for y in at.top.max(0)..at.bottom.min(h) {
        for x in at.left.max(0)..at.right.min(w) {
            let (s, d) = (src[((y - at.top) * sw + x - at.left) as usize].to_le_bytes(), &mut dst[(y * w + x) as usize]);
            let mut o = d.to_le_bytes();
            let k = 1.0 - s[3] as f32 / 255.0 * a;
            for c in 0..3 {
                o[c] = (s[c] as f32 * a + o[c] as f32 * k).round().min(255.0) as u8;
            }
            *d = u32::from_le_bytes(o);
        }
    }
}

struct Scene<'a> {
    g: &'a Gpu,
    tex: ID3D11Texture2D,
    w: u32,
    h: u32,
    s: f32,
    dark: bool,
    /// The wall with the Dock's glass on it.
    base: Vec<u32>,
    gx: &'a Gfx,
    pal: Palette,
    dock: crate::ui::dock::Dock,
    run: Run,
    popup: (Vec<u32>, RECT, RECT),
}

impl Scene<'_> {
    unsafe fn glass(&self, px: &mut [u32], p: super::Plan, r: (i32, i32, i32, i32)) -> Result<()> {
        // (Kept on the display, as the live copy is.)
        let f = draw(self.g, &self.tex, self.w, self.h, p, (r.0, r.1, r.2 as u32, r.3 as u32))?;
        let f: Vec<u32> = f.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect();
        over(px, self.w as i32, self.h as i32, &f, super::rect_of(r), 1.0);
        Ok(())
    }

    /// The display `ms` after it started (`rest` = the popup without any of this).
    unsafe fn frame(&mut self, ms: f32, rest: bool) -> Result<Vec<u32>> {
        let (iw, ih) = (self.w as i32, self.h as i32);
        let mut px = self.base.clone();
        let st = self.run.moment(ms);
        let tone = self.dark as u8 as f32;
        let gone = self.run.closing() && !st.running;
        if st.running && !rest {
            let (x, y, w, h) = self.run.gap_rect();
            let (x1, y1) = ((x + w).min(iw), (y + h).min(ih));
            let x = x.max(0);
            self.glass(&mut px, plan_pour(Look::Regular, tone, &self.run.shape(st.at, 1.0), (x, y)), (x, y, x1 - x, y1 - y))?;
        }
        self.dock.mouth = if st.running && !rest { self.run.mouth(st.at) } else { None };
        self.dock.render(self.gx, &self.pal);
        let (surf, pic) = self.dock.picture();
        over(&mut px, iw, ih, &surf.pixels(), pic, 1.0);
        if !gone {
            let to = self.popup.2;
            let (w, h) = (to.right - to.left, to.bottom - to.top);
            let p = if st.running && !rest { plan_pour(Look::Regular, tone, &self.run.shape(st.at, 1.0 - st.solid), (to.left, to.top)) } else { plan(Look::Regular, tone, w as u32, h as u32, self.run.radius(), self.s) };
            self.glass(&mut px, p, (to.left, to.top, w, h))?;
            over(&mut px, iw, ih, &self.popup.0, self.popup.1, if rest { 1.0 } else { st.solid });
        }
        Ok(px)
    }
}

unsafe fn texture_of(g: &Gpu, px: &[u32], w: u32, h: u32) -> Result<ID3D11Texture2D> {
    let init = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr() as *const _, SysMemPitch: w * 4, SysMemSlicePitch: 0 };
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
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
    some(tex)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// A menu of an icon at rest, a preview card over a magnified one, a stack at the screen's edge.
    Menu,
    Card,
    Edge,
}

unsafe fn sheets(g: &Gpu, gx: &Gfx, dir: &Path, kind: Kind, dark: bool, photo: bool, s: f32) -> Result<String> {
    let bad = |w: &str| Error::new(E_FAIL, w);
    let (w, h) = ((W * s) as u32, (H * s) as u32);
    let pal = Palette::new(dark, crate::config::Config::default().glass_tint, crate::config::Accent::Blue);
    // (The Dock of a narrow display starts near its edge.)
    let narrow = if kind == Kind::Edge { 0.56 } else { 1.0 };
    let mon = RECT { left: 0, top: 0, right: (w as f32 * narrow) as i32, bottom: h as i32 };
    let (mag, at) = match kind {
        Kind::Menu => (1.0, 3),
        Kind::Card => (1.75, 2),
        Kind::Edge => (1.0, 0),
    };
    let dock = crate::ui::dock::pour_sample(gx, &pal, mon, s, mag, at).ok_or_else(|| bad("dock"))?;
    let ((plate, radius), (x, iw)) = (dock.plate(), (dock.item_anchor(at).0 as f32, dock.geo.base * dock.items[at].scale * 0.9));
    let (popup, r) = match kind {
        Kind::Card => {
            let lift = 48.0 * s * (mag - 1.0) * 0.6;
            (crate::ui::preview::pour_sample(gx, &pal, x as i32, plate.top - (lift + 8.0 * s) as i32, mon, s), crate::ui::radii::POPOVER)
        }
        Kind::Menu => {
            let v = vec![MenuItem::new("Trip notes", 1), MenuItem::new("Packing list", 1), MenuItem::sep(), MenuItem::submenu("Options", vec![MenuItem::new("x", 1)]), MenuItem::sep(), MenuItem::new("Show All Windows", 1), MenuItem::new("Hide", 1), MenuItem::new("Quit", 1)];
            (crate::ui::menu::pour_sample(gx, &pal, v, (x as i32, plate.top - (10.0 * s) as i32), mon, s), crate::ui::menu::MENU_RADIUS)
        }
        Kind::Edge => {
            let v = (1..8).map(|k| MenuItem::new(format!("A photograph with a long name {k}.jpg"), 1)).collect();
            (crate::ui::menu::pour_sample(gx, &pal, v, (x as i32, plate.top - (10.0 * s) as i32), mon, s), crate::ui::menu::MENU_RADIUS)
        }
    };
    let popup = popup.ok_or_else(|| bad("popup"))?;
    let base = wall(gx, w, h, s, dark, photo).ok_or_else(|| bad("wall"))?;
    let tex = texture_of(g, &base, w, h)?;
    let src = Source { plate, radius, x, w: iw, s, contour: crate::ui::gfx::side_dark(gfx::Glass::Regular, pal.dark) };
    let open = Run::open(src, popup.2, r * s, None).ok_or_else(|| bad("no pour"))?;
    let close = Run::close(src, popup.2, r * s).ok_or_else(|| bad("no pour back"))?;
    let mut sc = Scene { g, tex, w, h, s, dark, base, gx, pal, dock, run: open, popup };
    let (pw, ph) = (plate.right - plate.left, plate.bottom - plate.top);
    let mut px = sc.base.clone();
    sc.glass(&mut px, plan(Look::Dock, dark as u8 as f32, pw as u32, ph as u32, radius, s), (plate.left, plate.top, pw, ph))?;
    sc.base = px;
    // Each frame cut to what moves.
    let to = sc.popup.2;
    let pad = (26.0 * s) as i32;
    let (cl, ct) = ((to.left.min((x - iw) as i32) - pad).max(0), (to.top - pad).max(0));
    let (cr, cb) = ((to.right.max((x + iw) as i32) + pad).min(w as i32), h as i32);
    let (cw, ch) = (cr - cl, cb - ct);
    let mut rep = String::new();
    let name = format!("{kind:?}-{}-{}-{}x", if dark { "dark" } else { "light" }, if photo { "photo" } else { "text" }, s).to_lowercase();
    for (run, tag) in [(open, "open"), (close, "close")] {
        sc.run = run;
        let cols = 4;
        let rows = (MOMENTS.len() as i32 + cols - 1) / cols;
        let gap = 6;
        let (tw, th) = (cols * (cw + gap), rows * (ch + gap));
        let mut sheet = vec![0xFF80_2080u32; (tw * th) as usize];
        for (i, ms) in MOMENTS.iter().enumerate() {
            let f = sc.frame(*ms, false)?;
            let (ox, oy) = ((i as i32 % cols) * (cw + gap), (i as i32 / cols) * (ch + gap));
            for y in 0..ch {
                let (a, b) = ((y + ct) * w as i32 + cl, (y + oy) * tw + ox);
                sheet[b as usize..(b + cw) as usize].copy_from_slice(&f[a as usize..(a + cw) as usize]);
            }
        }
        let file = dir.join(format!("pour-{name}-{tag}.png"));
        gfx::write_png(&file, tw as u32, th as u32, &sheet, false)?;
        rep.push_str(&format!("{}\r\n", file.display()));
    }
    // Its last moment is the popup at rest, to the pixel.
    sc.run = open;
    let (a, b) = (sc.frame(1000.0, false)?, sc.frame(1000.0, true)?);
    let off = a.iter().zip(&b).filter(|(a, b)| a != b).count();
    rep.push_str(&format!("  {off} px differ from the popup at rest at the end\r\n"));
    Ok(rep)
}

/// See the module comment. Returns the report (also written to `pour-render.txt`).
pub fn render_png(dir: &Path) -> String {
    let _ = std::fs::create_dir_all(dir);
    let mut rep = String::new();
    let Ok(gx) = Gfx::new() else { return "no Direct2D".into() };
    let g = match unsafe { gpu() } {
        Ok(g) => g,
        Err(e) => return format!("no D3D11 device: {e:?}"),
    };
    crate::ui::backdrop::pretend_face(true);
    for s in [1.0, 2.0] {
        for kind in [Kind::Menu, Kind::Card, Kind::Edge] {
            for (dark, photo) in [(false, false), (false, true), (true, false), (true, true)] {
                match unsafe { sheets(&g, &gx, dir, kind, dark, photo, s) } {
                    Ok(r) => rep.push_str(&r),
                    Err(e) => rep.push_str(&format!("{kind:?} {s}x failed: {e:?}\r\n")),
                }
            }
        }
    }
    crate::ui::backdrop::pretend_face(false);
    let _ = std::fs::write(dir.join("pour-render.txt"), &rep);
    rep
}
