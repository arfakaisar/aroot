//! The Dock's icons moved by Windows' compositor (`dock_compositor`, ADR-049): an experiment, off
//! by default.
//!
//! Every baked picture (icon tiles, plate, label, badges, dots) goes into a composition surface
//! once; a frame of the animation then only sets where each one is, how large and how visible.
//! The visuals belong to a click-through window of their own above the Dock's. The Dock's layered
//! window stays under it: it takes the mouse and still shows the pill and the bottom edge.
//!
//! The surfaces live on Liquid Glass's Direct3D device; there is never one of our own. Without
//! Liquid Glass (switched off, a game, Remote Desktop, a lost device) the Dock is drawn in
//! software as always. Software and compositor overlap by one frame when one takes over from the
//! other, so an icon is never missing. (Only when the device itself goes, `release`, the visuals
//! end first and the software picture follows with the next message.)

use std::cell::RefCell;
use std::collections::HashMap;

use windows::core::*;
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::System::WinRT::Composition::{ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::*;
use windows_numerics::{Vector2, Vector3};

use super::{dockmark, Dock, Fp, Frame, Pose, ICON_INSET};
use crate::ui::gfx::*;

/// Posted to the Dock's window when the compositor's picture is gone: draw it in software now.
pub const WM_APP_DOCK_COMP: u32 = WM_APP + 620;

/// A picture, where it goes (overlay px) and its opacity.
type Layer = (ID2D1Bitmap, D2D_RECT_F, f32);

/// The layers of one item, bottom to top: its placeholder, its tile, what is drawn over it (drop
/// highlight, focus ring), badge and progress, running dot.
const LAYERS: usize = 5;

/// `--dock-comp-render`: both ways of showing the Dock side by side. No window.
#[cfg(any(test, aroot_dev))]
pub(super) mod shots;
#[cfg(aroot_dev)]
pub use shots::render_png;
#[cfg(test)]
mod tests;

struct Cell {
    key: u64,
    layers: [Option<Layer>; LAYERS],
    /// Both tiles: uploaded ahead, so the first magnification waits for nothing.
    warm: [Option<ID2D1Bitmap>; 2],
}

/// One frame, as the compositor needs it.
struct Scene {
    /// The Dock's display and the overlay on it.
    mon: RECT,
    ov: RECT,
    alpha: f32,
    /// The plate's picture, where it goes, and its ends that aren't stretched (px).
    plate: Option<(ID2D1Bitmap, D2D_RECT_F, f32)>,
    sep: Option<(D2D_RECT_F, D2D1_COLOR_F)>,
    /// In drawing order.
    cells: Vec<Cell>,
    /// The slot a dropped app would take, the name label.
    top: [Option<Layer>; 2],
}

/// What the Dock keeps for it.
#[derive(Default)]
pub(super) struct Link {
    /// The compositor shows the icons, plate and label: the software surface leaves them out.
    pub on: bool,
    /// Where the software surface takes the mouse meanwhile.
    pub touch: Option<D2D_RECT_F>,
    /// Small pictures only this path needs baked, the last used first.
    stamps: Vec<(u64, ID2D1Bitmap)>,
}

/// Dots, placeholders, rings: more than a full Dock shows at once.
const STAMPS_MAX: usize = 48;

/// The mouse area `want` with room around it (`slack` px), kept as long as it fits: it grows and
/// shrinks with the plate on every frame, and each change is a picture sent to the window.
fn hold(last: Option<D2D_RECT_F>, want: D2D_RECT_F, slack: f32) -> D2D_RECT_F {
    if let Some(l) = last {
        let room = [want.left - l.left, want.top - l.top, l.right - want.right];
        if l.bottom == want.bottom && room.iter().all(|r| (0.0..=slack * 2.0).contains(r)) {
            return l;
        }
    }
    rf((want.left - slack).floor(), (want.top - slack).floor(), (want.right + slack).ceil(), want.bottom)
}

impl Dock {
    /// This frame for the compositor. true = it shows the Dock now; false = draw all of it.
    pub(super) fn compose(&mut self, g: &Gfx, pal: &Palette, rt: &ID2D1RenderTarget, f: &Frame) -> bool {
        if !enabled() {
            return false;
        }
        let shown = (offscreen() || unsafe { IsWindowVisible(self.fg).as_bool() }) && !self.fully_hidden();
        if self.shot_bg.is_some() || self.lens.visible() {
            lower();
            return false;
        }
        if !ready_for(shown) {
            self.comp.stamps.clear();
            return false;
        }
        self.comp.touch = self.touch_zone(f);
        let scene = unsafe { self.scene(g, pal, rt, f) };
        apply(g, &scene, shown)
    }

    /// Where the pointer is on the Dock: the plate, up to the magnified icons' top while it is
    /// there. Always at its place on the screen, also while the Dock slides in.
    fn touch_zone(&self, f: &Frame) -> Option<D2D_RECT_F> {
        if self.wants_hidden() {
            return None;
        }
        let geo = &self.geo;
        let bb = geo.ov_h as f32 - geo.margin;
        let top = if self.mouse.is_some() { bb - geo.pad_bottom - geo.base * f.maxs - 6.0 * geo.s } else { bb - geo.bg_h };
        Some(hold(self.comp.touch, rf(f.bg_left, top, f.bg_left + f.total, geo.ov_h as f32), 6.0 * geo.s))
    }

    /// The picture for `key`, `w` x `h` px: baked by `draw` the first time.
    unsafe fn stamp(&mut self, rt: &ID2D1RenderTarget, key: u64, w: f32, h: f32, draw: impl FnOnce(&Dock, &ID2D1RenderTarget, &ID2D1SolidColorBrush)) -> Option<ID2D1Bitmap> {
        if let Some(i) = self.comp.stamps.iter().position(|s| s.0 == key) {
            self.comp.stamps[..=i].rotate_right(1);
            return Some(self.comp.stamps[0].1.clone());
        }
        let size = D2D_SIZE_F { width: w.ceil(), height: h.ceil() };
        let brt = rt.CreateCompatibleRenderTarget(Some(&size), None, None, D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE).ok()?;
        brt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let brush = brt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, 0.0), None).ok()?;
        brt.BeginDraw();
        brt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
        draw(self, &brt, &brush);
        brt.EndDraw(None, None).ok()?;
        let b = brt.GetBitmap().ok()?;
        self.comp.stamps.truncate(STAMPS_MAX - 1);
        self.comp.stamps.insert(0, (key, b.clone()));
        Some(b)
    }

    /// What `paint` would draw, as pictures and places.
    unsafe fn scene(&mut self, g: &Gfx, pal: &Palette, rt: &ID2D1RenderTarget, f: &Frame) -> Scene {
        let geo = self.geo;
        let look = pal.look_key();
        let big = (geo.base * geo.mag).round();
        let mut cells = Vec::with_capacity(self.items.len());
        for i in self.order(f) {
            let mut layers: [Option<Layer>; LAYERS] = Default::default();
            let key = Fp::new(20).s(&self.items[i].key).done();
            let warm = [self.items[i].tile_small.clone(), self.items[i].tile_big.clone()];
            let Some(Pose { dest, size, opacity, op }) = self.pose(f, i) else {
                cells.push(Cell { key, layers, warm });
                continue;
            };
            let appear = self.items[i].appear.min(1.0);
            // Baked at the resting size (as it is) or the magnified one, scaled with the icon.
            let at = if size > geo.base + 0.5 { big } else { geo.base };
            let k = size / at;
            let fade = self.items[i].fade(f.now);
            let tile = self.tile_at(&self.items[i], size).cloned();
            if tile.is_none() || fade < 1.0 {
                let failed = self.items[i].icon_failed.is_some();
                let id = Fp::new(21).s(&self.items[i].name).u(failed as u32).f(at).w(look).done();
                let b = self.stamp(rt, id, at, at, |d, rt, brush| d.draw_placeholder(g, rt, brush, pal, &d.items[i], rf(0.0, 0.0, at, at), at, 1.0));
                layers[0] = b.map(|b| (b, dest, if tile.is_some() { opacity * (1.0 - fade) } else { opacity }));
            }
            if let Some(b) = tile {
                let m = self.tile_margin(&b, size);
                layers[1] = Some((b, rf(dest.left - m, dest.top - m, dest.right + m, dest.bottom + m), opacity * fade));
            }
            let (hl, ring) = (self.drop_hl == Some(i), self.kbd == Some(i));
            if hl || ring {
                // (The ring's width doesn't grow with the icon: baked for the size it has.)
                let at = if ring { size.round() } else { at };
                let m = (5.5 * geo.s + 1.0).ceil();
                let id = Fp::new(22).u(hl as u32 | (ring as u32) << 1).f(at).f(geo.s).w(look).done();
                let b = self.stamp(rt, id, at + 2.0 * m, at + 2.0 * m, |d, rt, brush| d.draw_over(g, rt, brush, pal, rf(m, m, m + at, m + at), hl, ring));
                let m = m * size / at;
                layers[2] = b.map(|b| (b, rf(dest.left - m, dest.top - m, dest.right + m, dest.bottom + m), 1.0));
            }
            if dockmark::bounds(&dest, ICON_INSET, &self.items[i].mark).is_some() {
                let p = self.marks.piece(g, pal, rt, at, ICON_INSET, &self.items[i].mark);
                layers[3] = p.map(|(b, r)| (b, rf(dest.left + r.left * k, dest.top + r.top * k, dest.left + r.right * k, dest.top + r.bottom * k), appear * op));
            }
            if let Some((cx, cy, r, c)) = self.dot(pal, f, i, size) {
                let h = r.ceil() + 1.0;
                let b = self.stamp(rt, Fp::new(23).f(r).col(&c).done(), h * 2.0, h * 2.0, |_, rt, brush| {
                    brush.SetColor(&c);
                    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(h, h), radiusX: r, radiusY: r }, brush);
                });
                layers[4] = b.map(|b| (b, rf(cx - h, cy - h, cx + h, cy + h), appear));
            }
            cells.push(Cell { key, layers, warm });
        }
        let gap = self.gap_bar(f).and_then(|z| {
            let (w, h) = (z.right - z.left, z.bottom - z.top);
            let (cw, ch) = (w.ceil() + 2.0, h.ceil() + 2.0);
            let b = self.stamp(rt, Fp::new(24).f(w).f(h).col(&pal.accent).done(), cw, ch, |_, rt, brush| {
                brush.SetColor(&pal.accent);
                rt.FillRoundedRectangle(&rr(1.0, 1.0, 1.0 + w, 1.0 + h, w / 2.0), brush);
            })?;
            Some((b, rf(z.left - 1.0, z.top - 1.0, z.left - 1.0 + cw, z.top - 1.0 + ch), 1.0))
        });
        let label = self.label(f).map(|(b, z)| (b.clone(), z, 1.0));
        Scene {
            mon: geo.mon,
            ov: RECT { left: geo.ov_x, top: geo.ov_y, right: geo.ov_x + geo.ov_w, bottom: geo.ov_y + geo.ov_h },
            alpha: self.fade_alpha() as f32 / 255.0,
            plate: self.bg_cache.as_ref().map(|(b, pad, cap, _)| (b.clone(), rf(f.bg_left - pad, f.bt - pad, f.bg_left + f.total + pad, f.bb + pad), pad + cap)),
            sep: self.separator(pal, f).map(|(x, y0, y1, w, c)| (rf(x - w / 2.0, y0, x + w / 2.0, y1), c)),
            cells,
            top: [gap, label],
        }
    }
}

// ---------------------------------------------------------------- the visuals

fn some<T>(v: Option<T>) -> Result<T> {
    v.ok_or_else(|| Error::from(E_FAIL))
}

/// One picture on the screen. Only what changed is set.
struct Part {
    v: SpriteVisual,
    pic: usize,
    rect: D2D_RECT_F,
    alpha: f32,
    on: bool,
}

impl Part {
    fn new(comp: &Compositor, parent: &ContainerVisual) -> Result<Part> {
        let v = comp.CreateSpriteVisual()?;
        v.SetIsVisible(false)?;
        parent.Children()?.InsertAtTop(&v)?;
        Ok(Part { v, pic: 0, rect: rf(0.0, 0.0, 0.0, 0.0), alpha: 1.0, on: false })
    }

    /// `pic` names the brush: the same one isn't set again.
    fn show(&mut self, pic: usize, brush: &CompositionBrush, r: D2D_RECT_F, alpha: f32) -> Result<()> {
        if self.pic != pic {
            self.v.SetBrush(brush)?;
            self.pic = pic;
        }
        if (r.left, r.top) != (self.rect.left, self.rect.top) {
            self.v.SetOffset(Vector3 { X: r.left, Y: r.top, Z: 0.0 })?;
        }
        let (size, old) = ((r.right - r.left, r.bottom - r.top), (self.rect.right - self.rect.left, self.rect.bottom - self.rect.top));
        if size != old {
            self.v.SetSize(Vector2 { X: size.0, Y: size.1 })?;
        }
        self.rect = r;
        if self.alpha != alpha {
            self.v.SetOpacity(alpha)?;
            self.alpha = alpha;
        }
        if !self.on {
            self.v.SetIsVisible(true)?;
            self.on = true;
        }
        Ok(())
    }

    fn hide(&mut self) -> Result<()> {
        if std::mem::take(&mut self.on) {
            self.v.SetIsVisible(false)?;
        }
        Ok(())
    }
}

/// A picture in a composition surface. The bitmap is kept: its address names the picture, so no
/// other one may get it.
struct Pic {
    _bmp: ID2D1Bitmap,
    brush: CompositionBrush,
    /// The frame that used it last.
    used: u64,
}

/// Pictures no frame needed for this long go (labels, old badges).
const PIC_FRAMES: u64 = 240;

struct Group {
    key: u64,
    v: ContainerVisual,
    parts: Vec<Part>,
}

/// The Dock's visuals, on one device.
struct Tree {
    /// `liquid::generation` of the device.
    gen: u32,
    comp: Compositor,
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    gdev: CompositionGraphicsDevice,
    target: Option<DesktopWindowTarget>,
    root: ContainerVisual,
    plate: Part,
    /// The plate's brush: its two ends keep their shape, the middle stretches.
    nine: Option<(usize, CompositionBrush)>,
    sep: Part,
    sep_color: Option<(D2D1_COLOR_F, CompositionBrush)>,
    row: ContainerVisual,
    groups: Vec<Group>,
    top: [Part; 2],
    pics: HashMap<usize, Pic>,
    frame: u64,
    alpha: f32,
    origin: (f32, f32),
}

impl Drop for Tree {
    fn drop(&mut self) {
        // The window's composition target goes with it, so a new tree can have one.
        let _ = self.root.Children().and_then(|c| c.RemoveAll());
        if let Some(t) = &self.target {
            let _ = t.Close();
        }
    }
}

impl Tree {
    /// `hwnd` null: visuals of no window (off-screen checks).
    unsafe fn new(comp: &Compositor, device: &ID3D11Device, gen: u32, hwnd: HWND) -> Result<Tree> {
        let ctx = device.GetImmediateContext()?;
        let gdev = comp.cast::<ICompositorInterop>()?.CreateGraphicsDevice(device)?;
        let root = comp.CreateContainerVisual()?;
        // Antialiased edges: the separator lies between pixels while the plate grows.
        root.SetBorderMode(CompositionBorderMode::Soft)?;
        let plate = Part::new(comp, &root)?;
        let sep = Part::new(comp, &root)?;
        let row = comp.CreateContainerVisual()?;
        root.Children()?.InsertAtTop(&row)?;
        let top = [Part::new(comp, &root)?, Part::new(comp, &root)?];
        let target = if hwnd.is_invalid() {
            None
        } else {
            let t = comp.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, false)?;
            t.SetRoot(&root)?;
            Some(t)
        };
        Ok(Tree {
            gen,
            comp: comp.clone(),
            device: device.clone(),
            ctx,
            gdev,
            target,
            root,
            plate,
            nine: None,
            sep,
            sep_color: None,
            row,
            groups: Vec::new(),
            top,
            pics: HashMap::new(),
            frame: 0,
            alpha: 1.0,
            origin: (0.0, 0.0),
        })
    }

    /// `bmp` as a brush: uploaded the first time.
    unsafe fn pic(&mut self, g: &Gfx, bmp: &ID2D1Bitmap) -> Result<(usize, CompositionBrush)> {
        let id = bmp.as_raw() as usize;
        if let Some(p) = self.pics.get_mut(&id) {
            p.used = self.frame;
            return Ok((id, p.brush.clone()));
        }
        let size = bmp.GetPixelSize();
        let (w, h) = (size.width, size.height);
        // Through a software surface of its size: there Direct2D's pixels can be read.
        let flat = Surface::new(g, w as i32, h as i32)?;
        flat.rt.BeginDraw();
        flat.rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
        flat.rt.DrawBitmap(bmp, Some(&rf(0.0, 0.0, w as f32, h as f32)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
        flat.rt.EndDraw(None, None)?;
        let px = flat.pixels();
        let s = self.gdev.CreateDrawingSurface(windows::Foundation::Size { Width: w as f32, Height: h as f32 }, DirectXPixelFormat::B8G8R8A8UIntNormalized, DirectXAlphaMode::Premultiplied)?;
        let i: ICompositionDrawingSurfaceInterop = s.cast()?;
        let mut off = POINT::default();
        let dst: ID3D11Texture2D = i.BeginDraw(None, &mut off)?;
        let (x, y) = (off.x as u32, off.y as u32);
        let area = D3D11_BOX { left: x, top: y, front: 0, right: x + w, bottom: y + h, back: 1 };
        self.ctx.UpdateSubresource(&dst, 0, Some(&area), px.as_ptr() as *const _, w * 4, 0);
        i.EndDraw()?;
        let b = self.comp.CreateSurfaceBrushWithSurface(&s)?;
        b.SetStretch(CompositionStretch::Fill)?;
        b.SetBitmapInterpolationMode(CompositionBitmapInterpolationMode::Linear)?;
        let brush: CompositionBrush = b.cast()?;
        self.pics.insert(id, Pic { _bmp: bmp.clone(), brush: brush.clone(), used: self.frame });
        Ok((id, brush))
    }

    /// Show `sc`; the window's top left corner is `at` (screen px).
    unsafe fn apply(&mut self, g: &Gfx, sc: &Scene, at: (i32, i32)) -> Result<()> {
        // A lost device empties the pictures and nothing below would say so: a frame that uploads
        // nothing never talks to it.
        self.device.GetDeviceRemovedReason()?;
        self.frame += 1;
        let origin = ((sc.ov.left - at.0) as f32, (sc.ov.top - at.1) as f32);
        if origin != self.origin {
            self.root.SetOffset(Vector3 { X: origin.0, Y: origin.1, Z: 0.0 })?;
            self.origin = origin;
        }
        if sc.alpha != self.alpha {
            self.root.SetOpacity(sc.alpha)?;
            self.alpha = sc.alpha;
        }
        match &sc.plate {
            Some((b, r, end)) => {
                let (id, src) = self.pic(g, b)?;
                let nine = match self.nine.take().filter(|n| n.0 == id) {
                    Some(n) => n,
                    None => {
                        let n = self.comp.CreateNineGridBrush()?;
                        n.SetSource(&src)?;
                        n.SetLeftInset(*end)?;
                        n.SetRightInset(*end)?;
                        (id, n.cast()?)
                    }
                };
                self.plate.show(id, &nine.1, *r, 1.0)?;
                self.nine = Some(nine);
            }
            None => self.plate.hide()?,
        }
        match &sc.sep {
            Some((r, c)) => {
                let same = self.sep_color.as_ref().is_some_and(|(o, _)| (o.r, o.g, o.b, o.a) == (c.r, c.g, c.b, c.a));
                if !same {
                    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                    let brush = self.comp.CreateColorBrushWithColor(windows::UI::Color { A: b(c.a), R: b(c.r), G: b(c.g), B: b(c.b) })?;
                    self.sep_color = Some((*c, brush.cast()?));
                    self.sep.pic = 0;
                }
                let b = some(self.sep_color.as_ref())?.1.clone();
                self.sep.show(1, &b, *r, 1.0)?;
            }
            None => self.sep.hide()?,
        }
        self.arrange(&sc.cells)?;
        for (i, c) in sc.cells.iter().enumerate() {
            for b in c.warm.iter().flatten() {
                self.pic(g, b)?;
            }
            for (k, l) in c.layers.iter().enumerate() {
                match l {
                    Some((b, r, a)) => {
                        let (id, brush) = self.pic(g, b)?;
                        self.groups[i].parts[k].show(id, &brush, *r, *a)?;
                    }
                    None => self.groups[i].parts[k].hide()?,
                }
            }
        }
        for (k, l) in sc.top.iter().enumerate() {
            match l {
                Some((b, r, a)) => {
                    let (id, brush) = self.pic(g, b)?;
                    self.top[k].show(id, &brush, *r, *a)?;
                }
                None => self.top[k].hide()?,
            }
        }
        if self.frame.is_multiple_of(64) {
            let old = self.frame.saturating_sub(PIC_FRAMES);
            self.pics.retain(|_, p| p.used >= old);
        }
        Ok(())
    }

    /// One group per item, stacked in the scene's order.
    fn arrange(&mut self, cells: &[Cell]) -> Result<()> {
        if self.groups.iter().map(|g| g.key).eq(cells.iter().map(|c| c.key)) {
            return Ok(());
        }
        let mut old = std::mem::take(&mut self.groups);
        for c in cells {
            let group = match old.iter().position(|g| g.key == c.key) {
                Some(i) => old.swap_remove(i),
                None => {
                    let v = self.comp.CreateContainerVisual()?;
                    let parts = (0..LAYERS).map(|_| Part::new(&self.comp, &v)).collect::<Result<_>>()?;
                    Group { key: c.key, v, parts }
                }
            };
            self.groups.push(group);
        }
        let row = self.row.Children()?;
        row.RemoveAll()?;
        for g in &self.groups {
            row.InsertAtTop(&g.v)?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- the window, and who shows the Dock

struct Stage {
    comp: Compositor,
    /// The visuals' window (click-through, owned by the Dock's `owner`).
    hwnd: HWND,
    owner: HWND,
    tree: Option<Tree>,
    /// It failed on this device (`liquid::generation`): not tried again until there is another.
    failed: Option<u32>,
    /// Where the window is.
    rect: RECT,
    /// On the screen (while the Dock's own window is).
    up: bool,
    /// More frames until the software picture is gone.
    settling: bool,
    /// What `settle` does once the software picture is sent: the window goes, and to where.
    leaves: bool,
    goes: Option<RECT>,
    /// Off-screen checks: a device of their own, and the window is never shown.
    #[cfg(any(test, aroot_dev))]
    lab: Option<ID3D11Device>,
}

impl Stage {
    fn new(comp: &Compositor, owner: HWND, hwnd: HWND) -> Stage {
        Stage {
            comp: comp.clone(),
            hwnd,
            owner,
            tree: None,
            failed: None,
            rect: RECT::default(),
            up: false,
            settling: false,
            leaves: false,
            goes: None,
            #[cfg(any(test, aroot_dev))]
            lab: None,
        }
    }

    fn device(&self) -> Option<(ID3D11Device, u32)> {
        #[cfg(any(test, aroot_dev))]
        if let Some(d) = &self.lab {
            return Some((d.clone(), crate::ui::liquid::generation()));
        }
        crate::ui::liquid::device()
    }
}

thread_local! {
    static STAGE: RefCell<Option<Stage>> = const { RefCell::new(None) };
    /// The window while the option is off: there is only ever one.
    static SPARE: RefCell<Option<HWND>> = const { RefCell::new(None) };
}

fn offscreen() -> bool {
    #[cfg(any(test, aroot_dev))]
    return with(|s| s.lab.is_some()).unwrap_or(false);
    #[cfg(not(any(test, aroot_dev)))]
    false
}

fn with<R>(f: impl FnOnce(&mut Stage) -> R) -> Option<R> {
    STAGE.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.as_mut().map(f)))
}

fn show(hwnd: HWND, on: bool) {
    if !hwnd.is_invalid() && !offscreen() {
        unsafe {
            let _ = ShowWindow(hwnd, if on { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
    }
}

/// `dock_compositor` is on: `hwnd` (click-through, no redirection bitmap, owned by the Dock's
/// window `owner`) shows the visuals.
pub fn enable(comp: &Compositor, owner: HWND, hwnd: HWND) {
    STAGE.with(|s| *s.borrow_mut() = Some(Stage::new(comp, owner, hwnd)));
}

/// Switched off. The window waits, hidden and empty, for the next time.
pub fn disable() {
    release();
    let h = STAGE.with(|s| s.borrow_mut().take()).map(|s| s.hwnd);
    SPARE.with(|s| *s.borrow_mut() = h);
}

/// The window of the last time.
pub fn spare() -> Option<HWND> {
    SPARE.with(|s| s.borrow_mut().take())
}

pub fn enabled() -> bool {
    STAGE.with(|s| s.try_borrow().is_ok_and(|s| s.is_some()))
}

pub fn owns(h: HWND) -> bool {
    !h.is_invalid() && with(|s| s.hwnd == h).unwrap_or(false)
}

/// More frames are needed until the compositor shows the Dock alone.
pub fn settling() -> bool {
    with(|s| s.settling).unwrap_or(false)
}

/// The device goes (a game, Liquid Glass off, device lost): so does everything on it, at once.
pub fn release() {
    let gone = with(|s| {
        s.settling = false;
        s.leaves = false;
        let up = std::mem::take(&mut s.up);
        s.tree.take().map(|t| (t, s.hwnd, s.owner, up))
    })
    .flatten();
    if let Some((tree, hwnd, owner, up)) = gone {
        drop(tree);
        show(hwnd, false);
        if up && !owner.is_invalid() {
            unsafe {
                let _ = PostMessageW(Some(owner), WM_APP_DOCK_COMP, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// The Dock's own window is shown or hidden (by whoever): the visuals go with it.
pub fn follow(shown: bool) {
    if let Some(h) = with(|s| s.up.then_some(s.hwnd)).flatten() {
        show(h, shown);
    }
}

/// Is there anything to show it with? (`shown`: a hidden Dock starts nothing.)
fn ready_for(shown: bool) -> bool {
    let gen = crate::ui::liquid::generation();
    let ok = with(|s| {
        if s.tree.as_ref().is_some_and(|t| t.gen == gen) {
            return true;
        }
        s.tree = None;
        let device = s.device().filter(|_| shown && s.failed != Some(gen));
        let Some((device, gen)) = device else { return false };
        match unsafe { Tree::new(&s.comp, &device, gen, s.hwnd) } {
            Ok(t) => {
                s.tree = Some(t);
                true
            }
            Err(e) => {
                crate::util::log(&format!("dock compositor: {e:?}, drawn in software"));
                s.failed = Some(gen);
                false
            }
        }
    })
    .unwrap_or(false);
    if !ok {
        lower();
    }
    ok
}

/// The software picture is whole again from this frame on: the visuals' window goes (`settle`).
fn lower() {
    with(|s| {
        s.settling = false;
        s.leaves |= std::mem::take(&mut s.up);
    });
}

/// The frame's software picture was sent: only now the visuals' window goes away or somewhere
/// else, so there is no moment without icons. (The visuals change later still, with the thread's
/// next look at its queue.)
pub(super) fn settle() {
    let Some((hwnd, leaves, goes)) = with(|s| (s.hwnd, std::mem::take(&mut s.leaves), s.goes.take())) else { return };
    if leaves {
        show(hwnd, false);
    }
    if let Some(r) = goes.filter(|_| !hwnd.is_invalid() && !offscreen()) {
        unsafe {
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER);
        }
    }
}

/// Where the window goes: the bottom of the Dock's display, all the way across. The overlay
/// changes its size with every app; the window doesn't, or it would be a frame ahead of its
/// visuals.
fn place(old: RECT, mon: RECT, top: i32) -> RECT {
    let same = (old.left, old.right, old.bottom) == (mon.left, mon.right, mon.bottom);
    RECT { left: mon.left, top: if same { old.top.min(top) } else { top }, right: mon.right, bottom: mon.bottom }
}

/// Who shows the Dock after a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Turn {
    /// The visuals' window is on the screen.
    up: bool,
    /// It was there before this frame already: the software picture may go.
    alone: bool,
    /// Another frame, please.
    settling: bool,
}

/// `was`: the window was on the screen before this frame; `shown`: the Dock is; `moved`: its window
/// goes somewhere else in this frame. The window moves at once, its visuals only with the
/// compositor's next look: it stays away until they are there.
fn turn(was: bool, shown: bool, moved: bool) -> Turn {
    let up = shown && !moved;
    Turn { up, alone: was && up, settling: shown && !(was && up) }
}

/// Hand `sc` to the compositor. true = it was on the screen before this frame, so the software
/// picture may go; until then both show the same.
fn apply(g: &Gfx, sc: &Scene, shown: bool) -> bool {
    let done = with(|s| {
        let r = place(s.rect, sc.mon, sc.ov.top);
        let moved = r != s.rect;
        unsafe { some(s.tree.as_mut())?.apply(g, sc, (r.left, r.top)) }?;
        let (was, t) = (s.up, turn(s.up, shown, moved));
        (s.rect, s.up, s.settling) = (r, t.up, t.settling);
        s.leaves |= was && !t.up;
        if moved {
            s.goes = Some(r);
        }
        Ok::<_, Error>((s.hwnd, was, t))
    });
    match done {
        Some(Ok((hwnd, was, t))) => {
            if t.up && !was {
                show(hwnd, true);
            }
            t.alone
        }
        Some(Err(e)) => {
            // A lost device comes back with a new generation; anything else stays in software.
            crate::util::log(&format!("dock compositor: {e:?}, drawn in software"));
            with(|s| s.failed = s.tree.take().map(|t| t.gen));
            lower();
            false
        }
        None => false,
    }
}
