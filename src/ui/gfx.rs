//! Rendering: Direct2D *software* render target -> DIB -> UpdateLayeredWindow.
//!
//! Software rendering on purpose: the surfaces are small, drawn only when something
//! changes, and never touch the GPU, so they never compete with games.
//!
//! Also holds the software half of the Liquid Glass "material": continuous-corner outline,
//! two-light specular rim, dark contour and Gaussian drop shadow (the face itself is drawn by
//! DWM, see `backdrop.rs`).

use std::mem::ManuallyDrop;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Vector2};

pub struct Gfx {
    pub d2d: ID2D1Factory,
    pub dw: IDWriteFactory,
    pub round: ID2D1StrokeStyle,
    /// "Segoe Fluent Icons" (Windows 11) or "Segoe MDL2 Assets".
    pub icon_font: PCWSTR,
    /// Icon formats drawn every frame (bar chevron, menu glyphs), by size: shared, never changed.
    icon_formats: std::cell::RefCell<Vec<(u32, IDWriteTextFormat)>>,
    /// Text widths by (format, text): every bar render measured every title and status text
    /// again (one DirectWrite layout each). The format is kept so its address can't be reused.
    widths: std::cell::RefCell<std::collections::HashMap<(usize, String), (IDWriteTextFormat, f32)>>,
}

impl Gfx {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 1.0,
                dashStyle: D2D1_DASH_STYLE_SOLID,
                dashOffset: 0.0,
            };
            let round = d2d.CreateStrokeStyle(&props, None)?;
            let mut icon_font = w!("Segoe MDL2 Assets");
            let mut coll = None;
            if dw.GetSystemFontCollection(&mut coll, false).is_ok() {
                if let Some(c) = coll {
                    let (mut idx, mut exists) = (0u32, BOOL(0));
                    if c.FindFamilyName(w!("Segoe Fluent Icons"), &mut idx, &mut exists).is_ok() && exists.as_bool() {
                        icon_font = w!("Segoe Fluent Icons");
                    }
                }
            }
            Ok(Gfx { d2d, dw, round, icon_font, icon_formats: Default::default(), widths: Default::default() })
        }
    }

    /// Aroot's UI font in the optical size made for `size` (HIG: SF Pro Text below 20 pt,
    /// Display from 20). Inter (bundled, `font = inter`): its `opsz` axis at Text (14) or
    /// Display (32). Segoe UI Variable: Small below ~12.5 DIP, Display from 20. `size` is in
    /// pixels, so the DPI scale is taken out first.
    pub fn text_format_scaled(&self, size: f32, s: f32, weight: DWRITE_FONT_WEIGHT) -> Result<IDWriteTextFormat> {
        let dip = size / s.max(0.5);
        if let Some(f) = self.inter_format(size, if dip >= 20.0 { 32.0 } else { 14.0 }, weight) {
            return Ok(f);
        }
        let family = if dip < 12.5 {
            w!("Segoe UI Variable Small")
        } else if dip >= 20.0 {
            w!("Segoe UI Variable Display")
        } else {
            w!("Segoe UI Variable Text")
        };
        self.format(family, size, weight)
    }

    pub fn text_format(&self, size: f32, weight: DWRITE_FONT_WEIGHT) -> Result<IDWriteTextFormat> {
        if let Some(f) = self.inter_format(size, 14.0, weight) {
            return Ok(f);
        }
        self.format(w!("Segoe UI Variable Text"), size, weight)
    }

    /// Inter at this optical size and weight (variable axes), with Segoe UI Variable and then
    /// Windows' own fallback for what Inter lacks (CJK, emoji, symbols). None = `font = segoe`
    /// or the font could not be loaded (then Segoe UI Variable, as before).
    fn inter_format(&self, size: f32, opsz: f32, weight: DWRITE_FONT_WEIGHT) -> Option<IDWriteTextFormat> {
        if !FONT_INTER.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        let ui = ui_font(&self.dw)?;
        unsafe {
            let axes = [
                DWRITE_FONT_AXIS_VALUE { axisTag: DWRITE_FONT_AXIS_TAG_WEIGHT, value: weight.0 as f32 },
                DWRITE_FONT_AXIS_VALUE { axisTag: DWRITE_FONT_AXIS_TAG_OPTICAL_SIZE, value: opsz },
            ];
            let f = ui.factory.CreateTextFormat(PCWSTR(ui.family.as_ptr()), &ui.coll, &axes, size, w!("")).ok()?;
            f.SetFontFallback(&ui.fallback).ok()?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP).ok()?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER).ok()?;
            f.cast().ok()
        }
    }

    pub fn icon_format(&self, size: f32) -> Result<IDWriteTextFormat> {
        let f = self.format(self.icon_font, size, DWRITE_FONT_WEIGHT_NORMAL)?;
        unsafe { f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)? };
        Ok(f)
    }

    /// Another handle on the same factories (own small caches).
    pub fn handle(&self) -> Gfx {
        Gfx { d2d: self.d2d.clone(), dw: self.dw.clone(), round: self.round.clone(), icon_font: self.icon_font, icon_formats: Default::default(), widths: Default::default() }
    }

    /// `icon_format` for per-frame drawing: one shared object per size. Callers must not change
    /// it (alignment etc.); for one to change, use `icon_format`.
    pub fn icon_format_shared(&self, size: f32) -> Result<IDWriteTextFormat> {
        let key = size.to_bits();
        if let Some((_, f)) = self.icon_formats.borrow().iter().find(|(k, _)| *k == key) {
            return Ok(f.clone());
        }
        let f = self.icon_format(size)?;
        let mut v = self.icon_formats.borrow_mut();
        if v.len() >= 24 {
            v.clear();
        }
        v.push((key, f.clone()));
        Ok(f)
    }

    fn format(&self, family: PCWSTR, size: f32, weight: DWRITE_FONT_WEIGHT) -> Result<IDWriteTextFormat> {
        unsafe {
            let f = self.dw.CreateTextFormat(family, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!(""))?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            Ok(f)
        }
    }

    pub fn rounded(&self, r: D2D_RECT_F, radius: f32) -> Option<ID2D1Geometry> {
        unsafe {
            let rad = radius.min((r.right - r.left) / 2.0).min((r.bottom - r.top) / 2.0);
            self.d2d.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT { rect: r, radiusX: rad, radiusY: rad }).ok()?.cast().ok()
        }
    }

    /// The area OUTSIDE a glass shape (for shadows that don't darken the glass itself).
    pub fn outside(&self, r: D2D_RECT_F, radius: f32, spread: f32) -> Option<ID2D1Geometry> {
        let (l, t, rr, b) = (r.left - spread, r.top - spread, r.right + spread, r.bottom + spread);
        let outer = vec![(l, t), (rr, t), (rr, b), (l, b)];
        path_from_points(&self.d2d, &[outer, glass_outline(r.left, r.top, r.right, r.bottom, radius)])?.cast().ok()
    }

    /// Text width in pixels.
    pub fn measure(&self, fmt: &IDWriteTextFormat, text: &str) -> f32 {
        let key = (fmt.as_raw() as usize, text.to_string());
        if let Some((_, w)) = self.widths.borrow().get(&key) {
            return *w;
        }
        let w = self.measure_now(fmt, text);
        let mut m = self.widths.borrow_mut();
        if m.len() >= 512 {
            m.clear();
        }
        m.insert(key, (fmt.clone(), w));
        w
    }

    fn measure_now(&self, fmt: &IDWriteTextFormat, text: &str) -> f32 {
        let w: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            match self.dw.CreateTextLayout(&w, fmt, 10000.0, 1000.0) {
                Ok(layout) => {
                    let mut m = DWRITE_TEXT_METRICS::default();
                    if layout.GetMetrics(&mut m).is_ok() {
                        m.widthIncludingTrailingWhitespace
                    } else {
                        0.0
                    }
                }
                Err(_) => 0.0,
            }
        }
    }

    pub fn squircle(&self, l: f32, t: f32, r: f32, b: f32, radius: f32) -> Option<ID2D1PathGeometry> {
        path_from_points(&self.d2d, &[squircle_points(l, t, r, b, radius)])
    }

    /// Outline of a glass surface: exactly the shape the DWM blur is clipped with
    /// (`backdrop::GlassHost` builds its `CompositionPath` from the same points).
    pub fn glass_shape(&self, rect: D2D_RECT_F, radius: f32) -> Option<ID2D1PathGeometry> {
        path_from_points(&self.d2d, &[glass_outline(rect.left, rect.top, rect.right, rect.bottom, radius)])
    }

    /// A band between the glass outline moved by `a` and by `b` pixels (negative = inwards).
    pub fn glass_ring(&self, rect: D2D_RECT_F, radius: f32, a: f32, b: f32) -> Option<ID2D1PathGeometry> {
        path_from_points(&self.d2d, &[glass_offset(rect, radius, a), glass_offset(rect, radius, b)])
    }
}

// ---------------------------------------------------------------- UI font (Inter)

/// Inter (rsms/inter v4.1, SIL Open Font License 1.1, `assets/fonts/OFL.txt`): the closest
/// open font to SF Pro, which is licensed for Apple platforms only. Variable (`wght`, `opsz`),
/// loaded from memory: never installed into Windows, no file written.
static INTER_TTF: &[u8] = include_bytes!("../../assets/fonts/InterVariable.ttf");

/// `font = inter` (default) or `segoe`: read by every new text format. Set once at startup
/// (`set_font`); changing it in Settings restarts Aroot so every cached format follows.
static FONT_INTER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_font(inter: bool) {
    FONT_INTER.store(inter, std::sync::atomic::Ordering::Relaxed);
}

/// The loaded UI font: a one-font collection and the fallback chain behind it.
struct UiFont {
    factory: IDWriteFactory6,
    coll: IDWriteFontCollection,
    family: Vec<u16>,
    fallback: IDWriteFontFallback,
}

thread_local! {
    /// Per thread (COM objects are not Send); built on the first text format, once.
    static UI_FONT: std::cell::OnceCell<Option<std::rc::Rc<UiFont>>> = const { std::cell::OnceCell::new() };
}

fn ui_font(dw: &IDWriteFactory) -> Option<std::rc::Rc<UiFont>> {
    UI_FONT.with(|c| c.get_or_init(|| load_ui_font(dw).map(std::rc::Rc::new)).clone())
}

fn load_ui_font(dw: &IDWriteFactory) -> Option<UiFont> {
    unsafe {
        let factory: IDWriteFactory6 = dw.cast().ok()?;
        let loader = factory.CreateInMemoryFontFileLoader().ok()?;
        factory.RegisterFontFileLoader(&loader).ok()?;
        // Static bytes: no owner object needed, DirectWrite reads them in place.
        let file = loader.CreateInMemoryFontFileReference(dw, INTER_TTF.as_ptr() as *const _, INTER_TTF.len() as u32, None).ok()?;
        let builder = factory.CreateFontSetBuilder().ok()?;
        // IDWriteFontSetBuilder1::AddFontFile (the font file object; v2 adds the path overload).
        (*builder).AddFontFile(&file).ok()?;
        let set = builder.CreateFontSet().ok()?;
        let coll2 = factory.CreateFontCollectionFromFontSet(&set, DWRITE_FONT_FAMILY_MODEL_TYPOGRAPHIC).ok()?;
        let coll: IDWriteFontCollection = coll2.cast().ok()?;
        // The typographic family name (Inter v4's variable font calls itself "Inter Variable").
        let family = ["Inter Variable", "Inter"].into_iter().find_map(|n| {
            let w: Vec<u16> = n.encode_utf16().chain([0]).collect();
            let (mut i, mut ok) = (0u32, BOOL(0));
            (coll.FindFamilyName(PCWSTR(w.as_ptr()), &mut i, &mut ok).is_ok() && ok.as_bool()).then_some(w)
        })?;
        // What Inter lacks: Segoe UI Variable for the Latin/Greek/Cyrillic extras, punctuation,
        // arrows and maths it has; then Windows' own chain (CJK, emoji, other scripts).
        let fb = factory.CreateFontFallbackBuilder().ok()?;
        let ranges = [
            DWRITE_UNICODE_RANGE { first: 0x0000, last: 0x058F },
            DWRITE_UNICODE_RANGE { first: 0x1D00, last: 0x1FFF },
            DWRITE_UNICODE_RANGE { first: 0x2000, last: 0x22FF },
            DWRITE_UNICODE_RANGE { first: 0x2C60, last: 0x2C7F },
            DWRITE_UNICODE_RANGE { first: 0xA720, last: 0xA7FF },
        ];
        let segoe: Vec<u16> = "Segoe UI Variable Text".encode_utf16().chain([0]).collect();
        let _ = fb.AddMapping(&ranges, &[segoe.as_ptr()], None, PCWSTR::null(), PCWSTR::null(), 1.0);
        if let Ok(sys) = factory.GetSystemFontFallback() {
            let _ = fb.AddMappings(&sys);
        }
        let fallback = fb.CreateFontFallback().ok()?;
        Some(UiFont { factory, coll, family, fallback })
    }
}

/// A closed polygon path (several figures fill with the alternate rule: a ring when one lies
/// inside the other). CPU only: works on any (software) factory.
pub fn path_from_points(f: &ID2D1Factory, figures: &[Vec<(f32, f32)>]) -> Option<ID2D1PathGeometry> {
    unsafe {
        let path = f.CreatePathGeometry().ok()?;
        let sink = path.Open().ok()?;
        sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
        for pts in figures.iter().filter(|p| p.len() > 2) {
            sink.BeginFigure(pt(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_FILLED);
            let rest: Vec<Vector2> = pts[1..].iter().map(|p| pt(p.0, p.1)).collect();
            sink.AddLines(&rest);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
        sink.Close().ok()?;
        Some(path)
    }
}

/// Superellipse corners are this much bigger than the circular radius they replace, so they
/// look about as round (`squircle_points`).
const SQUIRCLE_K: f32 = 1.28;

/// One quadrant per corner, clockwise from the top edge: |x|^n + |y|^n = rad^n
/// (n = 2: a circular arc).
fn corner_points(l: f32, t: f32, r: f32, b: f32, rad: f32, n: f32, steps: usize) -> Vec<(f32, f32)> {
    let corner = |cx: f32, cy: f32, sx: f32, sy: f32, rev: bool, out: &mut Vec<(f32, f32)>| {
        for k in 0..=steps {
            let k = if rev { steps - k } else { k };
            let th = k as f32 / steps as f32 * std::f32::consts::FRAC_PI_2;
            let x = rad * th.cos().max(0.0).powf(2.0 / n);
            let y = rad * th.sin().max(0.0).powf(2.0 / n);
            out.push((cx + sx * x, cy + sy * y));
        }
    };
    let mut v = Vec::with_capacity(steps * 4 + 4);
    corner(r - rad, t + rad, 1.0, -1.0, true, &mut v); // top-right: top -> right
    corner(r - rad, b - rad, 1.0, 1.0, false, &mut v); // bottom-right: right -> bottom
    corner(l + rad, b - rad, -1.0, 1.0, true, &mut v); // bottom-left: bottom -> left
    corner(l + rad, t + rad, -1.0, -1.0, false, &mut v); // top-left: left -> top
    v
}

/// Apple-style "continuous corner" outline: every corner is a superellipse quadrant
/// (n = 4.6), so the curve flows smoothly into the straight sides (not a circular arc).
pub fn squircle_points(l: f32, t: f32, r: f32, b: f32, radius: f32) -> Vec<(f32, f32)> {
    let rad = (radius * SQUIRCLE_K).min((r - l) / 2.0).min((b - t) / 2.0).max(0.5);
    let steps = ((rad / 1.5) as usize).clamp(6, 22);
    corner_points(l, t, r, b, rad, 4.6, steps)
}

/// Size of the curved part of a glass corner (pixels from the shape's edge).
pub fn glass_corner(radius: f32, w: f32, h: f32) -> f32 {
    let half = (w.min(h) / 2.0).max(0.0);
    if radius < 0.5 {
        0.0
    } else if radius * SQUIRCLE_K >= half {
        radius.min(half)
    } else {
        radius * SQUIRCLE_K
    }
}

/// Superellipse exponent of a glass corner (`glass_outline`): 4.6, or 2 (a circular arc) when the
/// corner reaches half the short side (capsules).
pub fn glass_exponent(radius: f32, w: f32, h: f32) -> f32 {
    if radius * SQUIRCLE_K >= w.min(h) / 2.0 {
        2.0
    } else {
        4.6
    }
}

/// Outline of every glass surface (glass layer, its shadow and rim, and the DWM blur clip):
/// - continuous (superellipse) corners, like Apple's;
/// - a radius that reaches half the height or more stays a circular arc, so capsules (Spotlight's
///   field, dock labels) keep round ends;
/// - radius 0: a plain rectangle (the glass menu bar).
pub fn glass_outline(l: f32, t: f32, r: f32, b: f32, radius: f32) -> Vec<(f32, f32)> {
    let (w, h) = (r - l, b - t);
    let rad = glass_corner(radius, w, h);
    if rad < 0.5 || w < 1.0 || h < 1.0 {
        return vec![(l, t), (r, t), (r, b), (l, b)];
    }
    let circle = radius * SQUIRCLE_K >= w.min(h) / 2.0;
    let steps = ((rad / 1.5) as usize).clamp(8, 48);
    corner_points(l, t, r, b, rad, if circle { 2.0 } else { 4.6 }, steps)
}

/// The glass outline moved outwards by `d` pixels (negative = inwards), keeping the corners
/// concentric with the original ones.
pub fn glass_offset(rect: D2D_RECT_F, radius: f32, d: f32) -> Vec<(f32, f32)> {
    let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
    let circle = radius * SQUIRCLE_K >= w.min(h) / 2.0;
    let rad = if radius < 0.5 { radius } else if circle { (radius + d).max(0.0) } else { (radius + d / SQUIRCLE_K).max(0.0) };
    glass_outline(rect.left - d, rect.top - d, rect.right + d, rect.bottom + d, rad)
}

pub struct Surface {
    hdc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    pub w: i32,
    pub h: i32,
    pub rt: ID2D1DCRenderTarget,
    /// The render target covers only this rect of the DIB (`bind`); None = all of it.
    part: Option<RECT>,
}

impl Surface {
    pub fn new(g: &Gfx, w: i32, h: i32) -> Result<Self> {
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = g.d2d.CreateDCRenderTarget(&props)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let hdc = CreateCompatibleDC(None);
            let mut s = Surface { hdc, bmp: HBITMAP::default(), old: HGDIOBJ::default(), w: 0, h: 0, rt, part: None };
            s.resize(w, h)?;
            Ok(s)
        }
    }

    pub fn resize(&mut self, w: i32, h: i32) -> Result<()> {
        let (w, h) = (w.max(1), h.max(1));
        if w == self.w && h == self.h && !self.bmp.is_invalid() {
            return Ok(());
        }
        unsafe {
            if !self.bmp.is_invalid() {
                SelectObject(self.hdc, self.old);
                let _ = DeleteObject(self.bmp.into());
                self.bmp = HBITMAP::default();
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(self.hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            self.old = SelectObject(self.hdc, bmp.into());
            self.bmp = bmp;
            self.w = w;
            self.h = h;
            self.part = None;
            self.rt.BindDC(self.hdc, &RECT { left: 0, top: 0, right: w, bottom: h })?;
            self.rt.SetTransform(&Matrix3x2::identity());
        }
        Ok(())
    }

    /// Draw into `part` of the DIB only (surface pixels; None = all of it) until bound again.
    /// BeginDraw and EndDraw copy the whole bound area between the DIB and Direct2D, so a small
    /// change drawn this way costs only its own pixels. Drawing stays in surface coordinates (a
    /// translation is set; don't replace the transform). The rest of the DIB keeps its pixels.
    pub fn bind(&mut self, part: Option<RECT>) {
        let part = part.filter(|r| *r != RECT { left: 0, top: 0, right: self.w, bottom: self.h });
        if part == self.part {
            return;
        }
        let r = part.unwrap_or(RECT { left: 0, top: 0, right: self.w, bottom: self.h });
        unsafe {
            if self.rt.BindDC(self.hdc, &r).is_ok() {
                self.part = part;
            } else {
                self.part = None;
                let _ = self.rt.BindDC(self.hdc, &RECT { left: 0, top: 0, right: self.w, bottom: self.h });
            }
            let o = self.part.map_or((0.0, 0.0), |r| (-r.left as f32, -r.top as f32));
            self.rt.SetTransform(&Matrix3x2::translation(o.0, o.1));
        }
    }

    /// Change only the window's global opacity, keeping the pixels it already has (fades): no
    /// DIB copy. The window must have been presented with this surface before.
    pub fn set_alpha(hwnd: HWND, alpha: u8) {
        unsafe {
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: AC_SRC_ALPHA as u8 };
            crate::ui::motion::prof_phase(crate::ui::motion::PH_PRESENT, || {
                let _ = UpdateLayeredWindow(hwnd, None, None, None, None, None, COLORREF(0), Some(&blend), ULW_ALPHA);
            });
        }
    }

    /// Give the pixel memory back while the window is hidden (the next show resizes first).
    pub fn release(&mut self) {
        let _ = self.resize(1, 1);
        forget_chrome(&self.rt);
    }

    /// Push the DIB to the layered window at screen (x, y) with a global opacity. false = Windows
    /// refused it (the window still shows what it had).
    pub fn present(&self, hwnd: HWND, x: i32, y: i32, alpha: u8) -> bool {
        unsafe {
            let dst = POINT { x, y };
            let size = SIZE { cx: self.w, cy: self.h };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            crate::ui::motion::prof_phase(crate::ui::motion::PH_PRESENT, || {
                UpdateLayeredWindow(hwnd, None, Some(&dst), Some(&size), Some(self.hdc), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA).is_ok()
            })
        }
    }
}

impl Surface {
    /// Push only `dirty` (surface pixels) of the DIB to the layered window at screen (x, y),
    /// fully opaque as drawn (the window's first present must cover all of it).
    pub fn present_dirty(&self, hwnd: HWND, x: i32, y: i32, dirty: RECT) {
        self.present_rect(hwnd, x, y, 255, dirty);
    }

    /// `present` of only `dirty` (surface pixels): the rest of the window keeps what it showed,
    /// so the last present must have had this size and opacity. false = not sent (send it all).
    pub fn present_rect(&self, hwnd: HWND, x: i32, y: i32, alpha: u8, dirty: RECT) -> bool {
        unsafe {
            let dst = POINT { x, y };
            let size = SIZE { cx: self.w, cy: self.h };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: AC_SRC_ALPHA as u8 };
            let info = UPDATELAYEREDWINDOWINFO {
                cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                hdcDst: HDC::default(),
                pptDst: &dst,
                psize: &size,
                hdcSrc: self.hdc,
                pptSrc: &src,
                crKey: COLORREF(0),
                pblend: &blend,
                dwFlags: ULW_ALPHA,
                prcDirty: &dirty,
            };
            crate::ui::motion::prof_phase(crate::ui::motion::PH_PRESENT, || UpdateLayeredWindowIndirect(hwnd, &info).as_bool())
        }
    }
}

impl Surface {
    /// Become a copy of `src`'s pixels (alpha included).
    pub fn copy_from(&mut self, src: &Surface) -> Result<()> {
        self.resize(src.w, src.h)?;
        unsafe {
            // (Direct2D batches nothing between EndDraw and here; GDI may.)
            let _ = GdiFlush();
            BitBlt(self.hdc, 0, 0, self.w, self.h, Some(src.hdc), 0, 0, SRCCOPY)
        }
    }

    /// `present` of only the top `h` rows: the window ends there (sliding off the bottom of a
    /// display that has another one below it).
    pub fn present_top(&self, hwnd: HWND, x: i32, y: i32, h: i32, alpha: u8) -> bool {
        let dst = POINT { x, y };
        let size = SIZE { cx: self.w, cy: h.clamp(1, self.h) };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: AC_SRC_ALPHA as u8 };
        crate::ui::motion::prof_phase(crate::ui::motion::PH_PRESENT, || unsafe {
            UpdateLayeredWindow(hwnd, None, Some(&dst), Some(&size), Some(self.hdc), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA).is_ok()
        })
    }

    /// Copy the rendered DIB into a window DC (WM_PAINT of a normal window).
    pub fn blit(&self, hdc: HDC) {
        unsafe {
            let _ = BitBlt(hdc, 0, 0, self.w, self.h, Some(self.hdc), 0, 0, SRCCOPY);
        }
    }

    /// Save what was last drawn as a PNG (premultiplied BGRA): `aroot --menu ... --shot`, so
    /// menus and panels can be checked by eye without showing anything on the user's screen.
    #[cfg(aroot_dev)]
    pub fn save_png(&self, path: &std::path::Path) -> Result<()> {
        write_png(path, self.w as u32, self.h as u32, &self.pixels(), true)
    }

    /// What was last drawn (premultiplied BGRA, top-down).
    pub fn pixels(&self) -> Vec<u32> {
        unsafe {
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: self.w,
                    biHeight: -self.h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut data = vec![0u32; (self.w * self.h) as usize];
            GetDIBits(self.hdc, self.bmp, 0, self.h as u32, Some(data.as_mut_ptr() as *mut _), &mut bmi, DIB_RGB_COLORS);
            data
        }
    }
}

/// Write `w` x `h` BGRA pixels (`premul`: premultiplied alpha, else straight) as a PNG.
pub fn write_png(path: &std::path::Path, w: u32, h: u32, px: &[u32], premul: bool) -> Result<()> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    if px.len() < w as usize * h as usize {
        return Err(Error::from(E_INVALIDARG));
    }
    unsafe {
        // SAFETY: plain u32 pixels viewed as their bytes.
        let bytes = std::slice::from_raw_parts(px.as_ptr() as *const u8, w as usize * h as usize * 4);
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let format = if premul { &GUID_WICPixelFormat32bppPBGRA } else { &GUID_WICPixelFormat32bppBGRA };
        let bmp = wic.CreateBitmapFromMemory(w, h, format, w * 4, bytes)?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromFilename(&HSTRING::from(path.as_os_str()), GENERIC_WRITE.0)?;
        let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        enc.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or(Error::from(E_FAIL))?;
        frame.Initialize(None)?;
        frame.WriteSource(&bmp, std::ptr::null())?;
        frame.Commit()?;
        enc.Commit()
    }
}

/// Save the screen area (x, y, w, h) as an opaque PNG.
pub fn save_screen_png(x: i32, y: i32, w: i32, h: i32, path: &std::path::Path) -> Result<()> {
    let px: Vec<u32> = read_screen(x, y, w, h, true, |px| px.iter().map(|p| p | 0xff00_0000).collect()).ok_or(Error::from(E_FAIL))?;
    write_png(path, w as u32, h as u32, &px, false)
}

/// Read the screen area (x, y, w, h) (the composed desktop, from the screen DC: no process
/// handles) into a fresh 32-bit top-down DIB and hand its BGRA pixels to `read` in place.
/// `layered`: CAPTUREBLT (layered windows included).
pub fn read_screen<R>(x: i32, y: i32, w: i32, h: i32, layered: bool, read: impl FnOnce(&[u32]) -> R) -> Option<R> {
    if w < 1 || h < 1 {
        return None;
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let rop = if layered { SRCCOPY | CAPTUREBLT } else { SRCCOPY };
        let out = read_dib(w, h, |mdc| BitBlt(mdc, 0, 0, w, h, Some(screen), x, y, rop).is_ok(), read);
        ReleaseDC(None, screen);
        out
    }
}

/// Run `draw` into a fresh 32-bit top-down `w` x `h` DIB and `read` its pixels in place (no
/// copy of the whole bitmap first).
pub fn read_dib<R>(w: i32, h: i32, draw: impl FnOnce(HDC) -> bool, read: impl FnOnce(&[u32]) -> R) -> Option<R> {
    if w < 1 || h < 1 {
        return None;
    }
    unsafe {
        let mdc = CreateCompatibleDC(None);
        if mdc.is_invalid() {
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let out = match CreateDIBSection(Some(mdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bmp) => {
                let old = SelectObject(mdc, bmp.into());
                let ok = draw(mdc);
                // SAFETY: the DIB holds w*h 32-bit pixels while it is alive.
                let v = if ok && !bits.is_null() { Some(read(std::slice::from_raw_parts(bits as *const u32, w as usize * h as usize))) } else { None };
                SelectObject(mdc, old);
                let _ = DeleteObject(bmp.into());
                v
            }
            Err(_) => None,
        };
        let _ = DeleteDC(mdc);
        out
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // Baked chrome keeps its render target alive: let it go with the surface.
        forget_chrome(&self.rt);
        unsafe {
            if !self.bmp.is_invalid() {
                SelectObject(self.hdc, self.old);
                let _ = DeleteObject(self.bmp.into());
            }
            let _ = DeleteDC(self.hdc);
        }
    }
}

#[inline]
pub fn col(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

#[inline]
pub fn with_a(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a, ..c }
}

/// 0xRRGGBB as channels 0..1.
pub fn rgb3(c: u32) -> [f32; 3] {
    [16, 8, 0].map(|sh| (c >> sh & 0xFF) as f32 / 255.0)
}

/// 0xRRGGBB with an alpha.
pub fn hex(c: u32, a: f32) -> D2D1_COLOR_F {
    let [r, g, b] = rgb3(c);
    col(r, g, b, a)
}

/// `a` on its way to `b` (`t` kept to 0..1), channel by channel, the alpha too: straight alpha,
/// not premultiplied.
pub fn mix(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    let t = t.clamp(0.0, 1.0);
    let m = |x: f32, y: f32| x + (y - x) * t;
    col(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b), m(a.a, b.a))
}

/// `mix` for channels alone (`t` is taken as it is).
pub fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

#[inline]
pub fn rf(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: l, top: t, right: r, bottom: b }
}

#[inline]
pub fn rr(l: f32, t: f32, r: f32, b: f32, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: rf(l, t, r, b), radiusX: radius, radiusY: radius }
}

#[inline]
pub fn pt(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

pub unsafe fn linear(rt: &ID2D1RenderTarget, p0: Vector2, p1: Vector2, stops: &[(f32, D2D1_COLOR_F)]) -> Option<ID2D1LinearGradientBrush> {
    let st: Vec<D2D1_GRADIENT_STOP> = stops.iter().map(|(p, c)| D2D1_GRADIENT_STOP { position: *p, color: *c }).collect();
    let coll = rt.CreateGradientStopCollection(&st, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP).ok()?;
    rt.CreateLinearGradientBrush(&D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: p0, endPoint: p1 }, None, &coll).ok()
}

/// Off-screen renders (PNG checks only): a stand-in wallpaper, a diagonal gradient over all of
/// the `w` x `h` surface. Gives its middle colour, for `set_sim_backdrop`.
pub unsafe fn stand_in(rt: &ID2D1RenderTarget, dark: bool, w: i32, h: i32) -> D2D1_COLOR_F {
    let (a, b) = if dark { (col(0.10, 0.16, 0.30, 1.0), col(0.30, 0.12, 0.26, 1.0)) } else { (col(0.62, 0.78, 0.95, 1.0), col(0.96, 0.80, 0.70, 1.0)) };
    let all = rf(0.0, 0.0, w as f32, h as f32);
    if let Some(br) = linear(rt, pt(0.0, 0.0), pt(all.right, all.bottom), &[(0.0, a), (1.0, b)]) {
        rt.FillRectangle(&all, &br);
    }
    col((a.r + b.r) / 2.0, (a.g + b.g) / 2.0, (a.b + b.b) / 2.0, 1.0)
}

/// Run `f` with a geometry-shaped clip.
pub unsafe fn with_clip<G: Interface>(rt: &ID2D1RenderTarget, geom: &G, f: impl FnOnce()) {
    let Ok(g) = geom.cast::<ID2D1Geometry>() else { return f() };
    // The layer only as big as the clip shape (the software renderer allocates by the bounds).
    let bounds = g.GetBounds(None).map(|b| rf(b.left - 1.0, b.top - 1.0, b.right + 1.0, b.bottom + 1.0)).unwrap_or(rf(-1e6, -1e6, 1e6, 1e6));
    let params = D2D1_LAYER_PARAMETERS {
        contentBounds: bounds,
        geometricMask: ManuallyDrop::new(Some(g)),
        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: Matrix3x2::identity(),
        opacity: 1.0,
        opacityBrush: ManuallyDrop::new(None),
        layerOptions: D2D1_LAYER_OPTIONS_NONE,
    };
    rt.PushLayer(&params, None);
    f();
    rt.PopLayer();
    let _ = ManuallyDrop::into_inner(params.geometricMask);
}

/// Soft shadow (a stack of low-alpha rounded rects; cheap in a software renderer).
pub unsafe fn soft_shadow(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: D2D_RECT_F, radius: f32, s: f32, strength: f32, dy: f32) {
    if strength <= 0.0 {
        return;
    }
    let layers = 8;
    for i in 0..layers {
        let k = i as f32 / layers as f32;
        let d = (1.0 + i as f32 * 1.7) * s;
        brush.SetColor(&col(0.0, 0.0, 0.0, strength * 0.05 * (1.0 - k) * (1.0 - k)));
        rt.FillRoundedRectangle(&rr(r.left - d, r.top - d * 0.6 + dy, r.right + d, r.bottom + d + dy, radius + d), brush);
    }
}

/// Which glass a shape is (HIG Materials): `Regular` for menus, panels, Spotlight, dialogs;
/// `Clear` for the dock; `Solo` for glass with no DWM blur behind it (dock labels, a menu drawn
/// inside a panel): its `tint` is the whole face.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Glass {
    Regular,
    Clear,
    Solo,
}

thread_local! {
    /// Off-screen renders (`--cc-render`, `--spotlight-render`, ...): the flat colour painted
    /// behind the glass. The DWM face (colour matrix, edge band, fill) is then simulated here,
    /// so the PNGs show the real contrast. Never set in the live app.
    static SIM_BACKDROP: std::cell::Cell<Option<D2D1_COLOR_F>> = const { std::cell::Cell::new(None) };
}

/// See `SIM_BACKDROP`.
pub fn set_sim_backdrop(c: Option<D2D1_COLOR_F>) {
    SIM_BACKDROP.with(|s| s.set(c));
}

/// 1 - Phi(z): the tail of the unit normal distribution (Abramowitz-Stegun 7.1.26, |err| < 1e-6).
fn normal_tail(z: f32) -> f32 {
    let x = (z.abs() / std::f32::consts::SQRT_2) as f64;
    let t = 1.0 / (1.0 + 0.3275911 * x);
    let poly = t * (0.254829592 + t * (-0.284496736 + t * (1.421413741 + t * (-1.453152027 + t * 1.061405429))));
    let erfc = (poly * (-x * x).exp()) as f32;
    if z >= 0.0 {
        0.5 * erfc
    } else {
        1.0 - 0.5 * erfc
    }
}

/// Apple-style drop shadow: the shape blurred with a Gaussian (`sigma`), moved down by `dy`,
/// peak opacity `a`. Software only: nested rounded rects whose alphas are chosen so their
/// stacked coverage follows the Gaussian edge profile. `room` = space up to the surface edge
/// (nothing is drawn past it, so the tail never ends in a hard cut).
// Plain shape + shadow numbers, each caller computes them differently: no struct worth having.
#[allow(clippy::too_many_arguments)]
pub unsafe fn glass_shadow(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: D2D_RECT_F, radius: f32, a: f32, sigma: f32, dy: f32, room: f32) {
    if a <= 0.0 || sigma <= 0.0 {
        return;
    }
    let hi = (2.8 * sigma).min(room - dy.abs() - 1.0);
    if hi <= 0.0 {
        return;
    }
    let lo = -1.5 * sigma;
    let n = 18;
    let step = (hi - lo) / n as f32;
    let mut prev = 1.0f32;
    for k in 0..n {
        // Layer k reaches `e` outside the shape; pixels just inside it should have the
        // Gaussian's coverage at the middle of its band.
        let e = hi - k as f32 * step;
        let target = a * normal_tail((e - step * 0.5) / sigma);
        let p = 1.0 - target;
        let alpha = if prev > 0.0 { 1.0 - p / prev } else { 0.0 };
        prev = p;
        if alpha <= 0.0005 {
            continue;
        }
        let (l, t, rr_, b) = (r.left - e, r.top - e + dy, r.right + e, r.bottom + e + dy);
        if rr_ - l < 1.0 || b - t < 1.0 {
            continue;
        }
        brush.SetColor(&col(0.0, 0.0, 0.0, alpha));
        let rad = (radius + e).max(0.0).min((rr_ - l) / 2.0).min((b - t) / 2.0);
        rt.FillRoundedRectangle(&rr(l, t, rr_, b, rad), brush);
    }
}

/// The clear variant's specular edge (Dock plate and desktop widgets: one material), drawn
/// over `draw_glass_as(Glass::Clear, ..)`: the rim once more, lit mostly from the upper left, so
/// the plate reads as a plate on any wallpaper (macOS 27). Nothing on an opaque surface.
pub(crate) unsafe fn clear_rim(g: &Gfx, rt: &ID2D1RenderTarget, rect: D2D_RECT_F, radius: f32, s: f32, pal: &Palette) {
    if pal.opaque.is_none() && !pal.hc && !crate::ui::backdrop::shader_rim() {
        glass_rim(g, rt, rect, radius, s, if pal.dark { 0.30 } else { 0.45 }, 0.10);
    }
}

/// Specular rim (Apple, reverse-engineered): a 1 DIP band just inside the edge, lit by two
/// lights on opposite diagonals (upper-left `i_tl`, lower-right `i_br`), alpha = i*|n.L|.
/// Straight edges get i*0.71; the two lit corners reach i; the other two fade to 0 at their
/// diagonal. Per corner the brightness is a linear gradient across the corner (exact for a
/// circular arc, where n.L is proportional to (p - c).L), cut out with pixel-aligned clips so
/// the pieces never overlap.
pub(crate) unsafe fn glass_rim(g: &Gfx, rt: &ID2D1RenderTarget, rect: D2D_RECT_F, radius: f32, s: f32, i_tl: f32, i_br: f32) {
    if i_tl <= 0.0 && i_br <= 0.0 {
        return;
    }
    let bw = s.round().max(1.0);
    let Some(ring) = g.glass_ring(rect, radius, 0.0, -bw) else { return };
    let Ok(solid) = rt.CreateSolidColorBrush(&col(1.0, 1.0, 1.0, 0.0), None) else { return };
    let (l, t, r, b) = (rect.left, rect.top, rect.right, rect.bottom);
    let ext = glass_corner(radius, r - l, b - t);
    let k = std::f32::consts::FRAC_1_SQRT_2;
    // Pixel-aligned split lines: corners | straight edges (aliased clips tile without seams).
    let xs = [l.floor() - 1.0, (l + ext).round(), (r - ext).round(), r.ceil() + 1.0];
    let ys = [t.floor() - 1.0, (t + ext).round(), (b - ext).round(), b.ceil() + 1.0];
    let region = |x0: f32, y0: f32, x1: f32, y1: f32, brush: &ID2D1Brush| {
        if x1 - x0 < 0.5 || y1 - y0 < 0.5 {
            return;
        }
        rt.PushAxisAlignedClip(&rf(x0, y0, x1, y1), D2D1_ANTIALIAS_MODE_ALIASED);
        rt.FillGeometry(&ring, brush, None);
        rt.PopAxisAlignedClip();
    };
    // Straight edges: top/left face the upper-left light, bottom/right the lower-right one.
    if let Ok(sb) = solid.cast::<ID2D1Brush>() {
        solid.SetColor(&col(1.0, 1.0, 1.0, i_tl * k));
        region(xs[1], ys[0], xs[2], ys[1], &sb);
        region(xs[0], ys[1], xs[1], ys[2], &sb);
        solid.SetColor(&col(1.0, 1.0, 1.0, i_br * k));
        region(xs[1], ys[2], xs[2], ys[3], &sb);
        region(xs[2], ys[1], xs[3], ys[2], &sb);
    }
    if ext < 0.5 {
        return;
    }
    // Corners: v = (p - c).L / ext with L towards the upper-left light; alpha = i_tl*v for
    // v > 0, i_br*(-v) for v < 0. The gradient runs from v = -1.3 to 1.3 (superellipse corners
    // reach ~1.22 at their diagonal; values past +-1 hold the full intensity).
    let span = 1.3 * ext;
    let (lx, ly) = (-k, -k);
    let u1 = (1.0 - 1.0 / 1.3) / 2.0;
    let stops = [
        (0.0, col(1.0, 1.0, 1.0, i_br)),
        (u1, col(1.0, 1.0, 1.0, i_br)),
        (0.5, col(1.0, 1.0, 1.0, 0.0)),
        (1.0 - u1, col(1.0, 1.0, 1.0, i_tl)),
        (1.0, col(1.0, 1.0, 1.0, i_tl)),
    ];
    let corners = [
        ((l + ext, t + ext), (xs[0], ys[0], xs[1], ys[1])),
        ((r - ext, t + ext), (xs[2], ys[0], xs[3], ys[1])),
        ((r - ext, b - ext), (xs[2], ys[2], xs[3], ys[3])),
        ((l + ext, b - ext), (xs[0], ys[2], xs[1], ys[3])),
    ];
    for ((cx, cy), (x0, y0, x1, y1)) in corners {
        if let Some(gb) = linear(rt, pt(cx - lx * span, cy - ly * span), pt(cx + lx * span, cy + ly * span), &stops) {
            if let Ok(gb) = gb.cast::<ID2D1Brush>() {
                region(x0, y0, x1, y1, &gb);
            }
        }
    }
}

/// How dark the line outside the vertical sides of Liquid Glass is (macOS 27, measured: what is
/// left of the backdrop there is 0.4 at the Dock, 0.22 at a dark menu, 0.69 at a light one).
pub(crate) fn side_dark(kind: Glass, dark: bool) -> f32 {
    match (kind, dark) {
        (Glass::Clear, _) => 0.55,
        (_, true) => 0.70,
        (_, false) => 0.31,
    }
}

/// Liquid Glass has its light along the top and the bottom (in the shader) and a thin dark line
/// outside the vertical sides (`a`), fading out round the corners.
pub(crate) unsafe fn side_line(g: &Gfx, rt: &ID2D1RenderTarget, rect: D2D_RECT_F, radius: f32, s: f32, a: f32) {
    let h = rect.bottom - rect.top;
    if a <= 0.0 || h < 1.0 {
        return;
    }
    let u = (glass_corner(radius, rect.right - rect.left, h) / h).clamp(0.02, 0.5);
    let k = |v: f32| col(0.0, 0.0, 0.0, a * v);
    let stops = [(0.0, k(0.10)), (u * 0.45, k(0.45)), (u, k(1.0)), (1.0 - u, k(1.0)), (1.0 - u * 0.45, k(0.45)), (1.0, k(0.10))];
    if let (Some(ring), Some(b)) = (g.glass_ring(rect, radius, 0.75 * s, 0.0), linear(rt, pt(0.0, rect.top), pt(0.0, rect.bottom), &stops)) {
        rt.FillGeometry(&ring, &b, None);
    }
}

/// Liquid Glass material, regular variant (menus, panels, Spotlight, dialogs).
// The glass functions take the whole material description, as every caller has it at hand.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_glass(g: &Gfx, rt: &ID2D1RenderTarget, rect: D2D_RECT_F, radius: f32, s: f32, pal: &Palette, tint: D2D1_COLOR_F, shadow: bool) {
    draw_glass_as(Glass::Regular, g, rt, rect, radius, s, pal, tint, shadow);
}

/// Liquid Glass material, after Apple's recipe:
/// - the face (colour matrix over the blurred backdrop, edge band and fill) is drawn by DWM
///   in the blur window behind (`backdrop::GlassHost`), clipped with exactly this outline;
///   here only an invisible 2/255 fill keeps the surface clickable;
/// - a 1 DIP specular rim lit from two diagonals (`glass_rim`);
/// - a faint dark contour just outside the edge, and a soft Gaussian drop shadow.
///
/// With no DWM face (Composition unavailable, `Glass::Solo`) `tint` is drawn as the face.
/// Everything here is vector drawing done only when the surface is rendered; the dock bakes it.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_glass_as(kind: Glass, g: &Gfx, rt: &ID2D1RenderTarget, rect: D2D_RECT_F, radius: f32, s: f32, pal: &Palette, tint: D2D1_COLOR_F, shadow: bool) {
    if chrome_cached(kind, g, rt, rect, radius, s, pal, tint, shadow) {
        return;
    }
    draw_glass_direct(kind, g, rt, rect, radius, s, pal, tint, shadow);
}

/// `draw_glass_as` without the chrome cache, for bakes into throw-away render targets: a cache
/// entry would keep such a target alive and never be hit again. Same pixels.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_glass_uncached(kind: Glass, g: &Gfx, rt: &ID2D1RenderTarget, rect: D2D_RECT_F, radius: f32, s: f32, pal: &Palette, tint: D2D1_COLOR_F, shadow: bool) {
    draw_glass_direct(kind, g, rt, rect, radius, s, pal, tint, shadow);
}

/// One baked glass chrome (shadow, contour, rim, clickable fill) for one render target.
struct Chrome {
    /// Keeps the target alive, so its address can't be reused by another one.
    rt: ID2D1RenderTarget,
    key: [u32; 24],
    bmp: ID2D1Bitmap,
    /// Margin around the shape (shadow room) and corner span, in pixels.
    m: f32,
    c: f32,
    used: u64,
}

thread_local! {
    static CHROME: std::cell::RefCell<(Vec<Chrome>, u64)> = const { std::cell::RefCell::new((Vec::new(), 0)) };
}

/// Drop every baked chrome of this thread (`ui::release`).
pub fn release_chrome() {
    let old = CHROME.with(|c| c.try_borrow_mut().map(|mut c| std::mem::take(&mut c.0)).unwrap_or_default());
    drop(old);
}

/// Drop the baked chrome of one render target (its surface is going away or shrinking).
fn forget_chrome(rt: &ID2D1DCRenderTarget) {
    let Ok(rt) = rt.cast::<ID2D1RenderTarget>() else { return };
    let _ = CHROME.try_with(|c| {
        if let Ok(mut c) = c.try_borrow_mut() {
            c.0.retain(|e| e.rt != rt);
        }
    });
}

/// Draw the glass chrome from a baked 9-slice (corners as-is, edges stretched from one pixel
/// row/column). Every animation frame of a menu or panel used to pay the 18-layer Gaussian
/// shadow and the rim geometry again (~half of a Control Center render); now it is 9 blits.
/// Exact: along a straight edge shadow, rim and contour don't change. Only for whole-pixel
/// placement with a plain translation (else false: the caller draws it directly).
#[allow(clippy::too_many_arguments)]
unsafe fn chrome_cached(kind: Glass, g: &Gfx, rt: &ID2D1RenderTarget, rect: D2D_RECT_F, radius: f32, s: f32, pal: &Palette, tint: D2D1_COLOR_F, shadow: bool) -> bool {
    if SIM_BACKDROP.with(|c| c.get()).is_some() || CHROME_OFF.with(|c| c.get()) {
        return false;
    }
    let mut tf = Matrix3x2::default();
    rt.GetTransform(&mut tf);
    if tf.M11 != 1.0 || tf.M22 != 1.0 || tf.M12 != 0.0 || tf.M21 != 0.0 {
        return false;
    }
    // Device pixels, snapped (the glass face behind is placed in whole pixels too).
    let (l, t) = ((rect.left + tf.M31).round(), (rect.top + tf.M32).round());
    let (r, b) = ((rect.right + tf.M31).round(), (rect.bottom + tf.M32).round());
    let (w, h) = (r - l, b - t);
    let radius = radius.max(0.0).min(w / 2.0).min(h / 2.0);
    let ext = glass_corner(radius, w, h);
    // Capsules (the radius reaches half the size) change shape with the size: not sliceable.
    if radius >= 0.5 && radius * SQUIRCLE_K >= w.min(h) / 2.0 {
        return false;
    }
    // The same test as in `draw_glass_direct`: an opaque surface (transparency off, battery
    // saver) still has its shadow. Without room for it the bake cut the shadow off a few
    // pixels outside the edge.
    let room = if shadow && !pal.hc {
        match kind {
            Glass::Clear => 18.0 * s,
            Glass::Solo => 14.0 * s,
            Glass::Regular => 24.0 * s,
        }
    } else {
        0.0
    };
    let m = (room + 2.0 * s).ceil() + 2.0;
    // Corner span: the superellipse corner, and the shadow's circular corners moved down by dy.
    let c = (ext.max(radius + 7.0 * s) + 2.0 * s).ceil() + 2.0;
    let tsz = 2.0 * c + 1.0;
    if w < tsz + 1.0 || h < tsz + 1.0 {
        return false;
    }
    // The shadow strength depends on the size (`small`): part of the key, quantised.
    let small = ((140.0 * s - w.min(h)) / (100.0 * s)).clamp(0.0, 1.0);
    let fb = |c: D2D1_COLOR_F| [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()];
    let op = pal.opaque.map(fb).unwrap_or([u32::MAX; 4]);
    let tb = fb(tint);
    let hb = fb(if pal.hc { pal.text } else { pal.hairline });
    let key: [u32; 24] = [
        kind as u32,
        radius.to_bits(),
        s.to_bits(),
        tb[0],
        tb[1],
        tb[2],
        tb[3],
        shadow as u32 | (pal.hc as u32) << 1 | (crate::ui::backdrop::dwm_face() as u32) << 2 | (crate::ui::backdrop::shader_rim() as u32) << 3,
        pal.glass_shadow.to_bits(),
        pal.contour.to_bits(),
        pal.rim.to_bits(),
        pal.rim_fill.to_bits(),
        op[0],
        op[1],
        op[2],
        op[3],
        hb[0],
        hb[1],
        hb[2],
        hb[3],
        (small * 64.0).round() as u32,
        0,
        0,
        0,
    ];
    let me: &ID2D1RenderTarget = rt;
    let found = CHROME.with(|cache| {
        let mut cache = cache.borrow_mut();
        cache.1 += 1;
        let tick = cache.1;
        cache.0.iter_mut().find(|e| e.key == key && e.rt == *me).map(|e| {
            e.used = tick;
            (e.bmp.clone(), e.m, e.c)
        })
    });
    let (bmp, m, c) = match found {
        Some(f) => f,
        None => {
            // Bake: the same shape at its smallest sliceable size, `small` as in the real one.
            let size = D2D_SIZE_F { width: tsz + 2.0 * m, height: tsz + 2.0 * m };
            let Ok(brt) = rt.CreateCompatibleRenderTarget(Some(&size), None, None, D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE) else { return false };
            brt.BeginDraw();
            brt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            let inner = rf(m, m, m + tsz, m + tsz);
            SMALL_OVERRIDE.with(|o| o.set(Some(small)));
            draw_glass_direct(kind, g, &brt, inner, radius, s, pal, tint, shadow);
            SMALL_OVERRIDE.with(|o| o.set(None));
            if brt.EndDraw(None, None).is_err() {
                return false;
            }
            let Ok(bmp) = brt.GetBitmap() else { return false };
            CHROME.with(|cache| {
                let mut cache = cache.borrow_mut();
                let tick = cache.1;
                if cache.0.len() >= 24 {
                    if let Some(i) = cache.0.iter().enumerate().min_by_key(|(_, e)| e.used).map(|(i, _)| i) {
                        cache.0.swap_remove(i);
                    }
                }
                cache.0.push(Chrome { rt: me.clone(), key, bmp: bmp.clone(), m, c, used: tick });
            });
            (bmp, m, c)
        }
    };
    rt.SetTransform(&Matrix3x2::identity());
    // Columns / rows: [outer edge, corner end) | one stretched pixel | [corner start, outer edge).
    let tx = [0.0, m + c, m + c + 1.0, 2.0 * m + tsz];
    let dx = [l - m, l + c, r - c, r + m];
    let ty = tx;
    let dy = [t - m, t + c, b - c, b + m];
    for i in 0..3 {
        for j in 0..3 {
            let src = rf(tx[i], ty[j], tx[i + 1], ty[j + 1]);
            let dst = rf(dx[i], dy[j], dx[i + 1], dy[j + 1]);
            if dst.right - dst.left < 0.5 || dst.bottom - dst.top < 0.5 {
                continue;
            }
            rt.DrawBitmap(&bmp, Some(&dst), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, Some(&src));
        }
    }
    rt.SetTransform(&tf);
    true
}

thread_local! {
    /// Benchmarks only: draw the chrome directly every time.
    static CHROME_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Benchmarks only (see `CHROME_OFF`).
#[cfg(aroot_dev)]
pub fn set_chrome_cache(on: bool) {
    CHROME_OFF.with(|c| c.set(!on));
}

thread_local! {
    /// While baking a chrome: the shadow strength of the real (bigger) shape.
    static SMALL_OVERRIDE: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) };
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_glass_direct(kind: Glass, g: &Gfx, rt: &ID2D1RenderTarget, rect: D2D_RECT_F, radius: f32, s: f32, pal: &Palette, tint: D2D1_COLOR_F, shadow: bool) {
    let Ok(brush) = rt.CreateSolidColorBrush(&tint, None) else { return };
    let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
    let radius = radius.max(0.0).min(w / 2.0).min(h / 2.0);
    let Some(geom) = g.glass_shape(rect, radius) else { return };
    // (Clear Liquid Glass throws none.)
    if shadow && !pal.hc && !(kind == Glass::Clear && pal.opaque.is_none() && crate::ui::backdrop::shader_rim()) {
        // Apple: radius 24, y +8, opacity 0.25 (light) to 0.5, darker for small shapes, none
        // for clear glass. Our surfaces leave ~18-30 DIP of margin, so the blur is narrower.
        let small = SMALL_OVERRIDE.with(|o| o.get()).unwrap_or_else(|| ((140.0 * s - w.min(h)) / (100.0 * s)).clamp(0.0, 1.0));
        // `room`: the smallest margin its callers leave (dock 18, dock labels 14, menus 24-32).
        let (a, sigma, dy, room) = match kind {
            Glass::Clear => (pal.glass_shadow * 0.45, 5.0 * s, 3.0 * s, 18.0 * s),
            Glass::Solo => (pal.glass_shadow * (1.0 + 0.35 * small), 3.5 * s, 2.0 * s, 14.0 * s),
            Glass::Regular => (pal.glass_shadow * (1.0 + 0.35 * small), 8.0 * s, 7.0 * s, 24.0 * s),
        };
        if let Some(out) = g.outside(rect, radius, 60.0 * s) {
            with_clip(rt, &out, || {
                glass_shadow(rt, &brush, rect, radius, a, sigma, dy, room);
                // A tight contact shadow under the soft one (macOS menus and panels sit on two:
                // a wide ambient shade and a short dark edge that seats them on the content).
                if kind == Glass::Regular {
                    glass_shadow(rt, &brush, rect, radius, pal.glass_shadow * 0.4, 1.5 * s, 1.0 * s, room);
                }
            });
        }
    }
    if let Some(fill) = pal.opaque {
        // Reduce Transparency / contrast theme (HIG): an opaque flat surface, no rim;
        // a hairline edge (contrast theme: a real border in the window-text colour).
        brush.SetColor(&fill);
        rt.FillGeometry(&geom, &brush, None);
        let (c, bw) = if pal.hc { (pal.text, (1.0 * s).max(1.0)) } else { (pal.hairline, 1.0) };
        brush.SetColor(&c);
        if let Some(edge) = g.glass_ring(rect, radius, 0.0, -bw) {
            rt.FillGeometry(&edge, &brush, None);
        }
        return;
    }
    let sim = SIM_BACKDROP.with(|c| c.get()).filter(|_| kind != Glass::Solo);
    if let Some(bg) = sim {
        sim_face(g, rt, &brush, rect, radius, s, pal, kind, tint, bg, &geom);
    } else if kind != Glass::Solo && crate::ui::backdrop::dwm_face() {
        // The face is in DWM. Alpha 0 would make the layered window click-through here.
        brush.SetColor(&with_a(tint, 2.0 / 255.0));
        rt.FillGeometry(&geom, &brush, None);
    } else {
        brush.SetColor(&tint);
        rt.FillGeometry(&geom, &brush, None);
    }
    if kind != Glass::Solo && crate::ui::backdrop::shader_rim() {
        // The light in the rim is the shader's; outside the vertical sides a dark line.
        side_line(g, rt, rect, radius, s, side_dark(kind, pal.dark));
        return;
    }
    // Dark contour just outside the edge: separates the glass from light backdrops.
    if pal.contour > 0.0 {
        if let Some(c) = g.glass_ring(rect, radius, 0.75 * s, 0.0) {
            brush.SetColor(&col(0.0, 0.0, 0.0, pal.contour));
            rt.FillGeometry(&c, &brush, None);
        }
    }
    glass_rim(g, rt, rect, radius, s, pal.rim, pal.rim * pal.rim_fill);
}

/// Off-screen PNGs only: what DWM draws for this glass over a flat backdrop `bg`
/// (same matrices, band and fill as `backdrop::GlassHost`).
#[allow(clippy::too_many_arguments)]
unsafe fn sim_face(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, rect: D2D_RECT_F, radius: f32, s: f32, pal: &Palette, kind: Glass, tint: D2D1_COLOR_F, bg: D2D1_COLOR_F, geom: &ID2D1PathGeometry) {
    use crate::ui::backdrop::{self, Look};
    let look = match kind {
        Glass::Clear => Look::Dock,
        // A caller asking for more tint than a menu = a bigger surface (Spotlight, alerts).
        _ if tint.a > pal.menu_glass.a + 0.03 => Look::Large,
        _ => Look::Regular,
    };
    // Liquid Glass (the default): the shader's face over a flat backdrop, adaptive fill included.
    if crate::config::Config::default().liquid_glass {
        let d = (rect.right - rect.left).min(rect.bottom - rect.top) / s;
        brush.SetColor(&backdrop::liquid_px(&backdrop::liquid_face(look, pal.dark, d), bg, bg));
        rt.FillGeometry(geom, brush, None);
        return;
    }
    let fx = backdrop::face(look, pal.dark);
    let face = backdrop::apply_matrix(&fx.face, bg);
    let edge = backdrop::apply_matrix(&fx.edge, bg);
    brush.SetColor(&face);
    rt.FillGeometry(geom, brush, None);
    with_clip(rt, geom, || {
        for (d, a) in backdrop::BAND {
            if let Some(ring) = g.glass_ring(rect, radius, 0.0, -d * s) {
                brush.SetColor(&with_a(edge, a));
                rt.FillGeometry(&ring, brush, None);
            }
        }
    });
    brush.SetColor(&fx.fill);
    rt.FillGeometry(geom, brush, None);
}

/// Card (Control Center module / panel group): slightly brighter glass.
pub unsafe fn draw_card(rt: &ID2D1RenderTarget, rect: D2D_RECT_F, radius: f32, s: f32, pal: &Palette) {
    let Ok(brush) = rt.CreateSolidColorBrush(&pal.card, None) else { return };
    rt.FillRoundedRectangle(&rr(rect.left, rect.top, rect.right, rect.bottom, radius), &brush);
    if pal.opaque.is_some() {
        brush.SetColor(&pal.hairline);
        let i = 0.5;
        rt.DrawRoundedRectangle(&rr(rect.left + i, rect.top + i, rect.right - i, rect.bottom - i, radius - i), &brush, 1.0, None);
        return;
    }
    if let Some(b) = linear(
        rt,
        pt(0.0, rect.top),
        pt(0.0, rect.bottom),
        &[(0.0, col(1.0, 1.0, 1.0, pal.rim_top * 0.45)), (0.5, col(1.0, 1.0, 1.0, pal.rim_bottom * 0.5)), (1.0, col(1.0, 1.0, 1.0, pal.rim_bottom * 0.8))],
    ) {
        let i = 0.5;
        rt.DrawRoundedRectangle(&rr(rect.left + i, rect.top + i, rect.right - i, rect.bottom - i, radius - i), &b, (0.8 * s).max(1.0), None);
    }
}

/// Color palette for the dark / light theme + glass tint strength.
#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    /// Label colours (HIG label hierarchy): primary, secondary (subtitles, shortcuts),
    /// tertiary (disabled items, dimmed calendar days).
    pub text: D2D1_COLOR_F,
    pub text2: D2D1_COLOR_F,
    pub text3: D2D1_COLOR_F,
    pub separator: D2D1_COLOR_F,
    /// Faint edge around opaque surfaces (quaternary label).
    pub hairline: D2D1_COLOR_F,
    /// Some(fill) = surfaces are opaque (transparency effects off, battery saver, contrast theme).
    pub opaque: Option<D2D1_COLOR_F>,
    /// A Windows contrast theme is active: system colours, borders, no shadows.
    pub hc: bool,
    /// Text on top of the accent (selected rows, today).
    pub on_accent: D2D1_COLOR_F,
    /// System colours with one meaning each (HIG): orange = needs attention, red = low/critical,
    /// green = charging/working.
    pub orange: D2D1_COLOR_F,
    pub red: D2D1_COLOR_F,
    pub green: D2D1_COLOR_F,
    pub glass: D2D1_COLOR_F,
    pub menu_glass: D2D1_COLOR_F,
    /// Card rim gradient (`draw_card`).
    pub rim_top: f32,
    pub rim_bottom: f32,
    /// Glass specular rim: intensity of the upper-left light; `rim_fill` = the lower-right
    /// light relative to it (`glass_rim`).
    pub rim: f32,
    pub rim_fill: f32,
    /// Dark contour just outside glass edges (alpha).
    pub contour: f32,
    /// Peak opacity of the glass drop shadow (`glass_shadow`).
    pub glass_shadow: f32,
    /// Strength of the other software shadows (dock icons, labels).
    pub shadow: f32,
    pub accent: D2D1_COLOR_F,
    pub dot: D2D1_COLOR_F,
    /// Modules/cards inside a panel.
    pub card: D2D1_COLOR_F,
    /// Row highlight on hover (panels).
    pub hover: D2D1_COLOR_F,
    /// Background of an inactive round button.
    pub control: D2D1_COLOR_F,
    /// Slider track & switch in the off state.
    pub track: D2D1_COLOR_F,
    /// Slider fill.
    pub fill: D2D1_COLOR_F,
    /// Glyph drawn on top of the slider fill.
    pub on_fill: D2D1_COLOR_F,
}

fn rgb8(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
    col(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0)
}

impl Palette {
    /// The software tint for glass that holds text (shared by menus, panels, Spotlight, widgets):
    /// `large` = a bigger surface (Spotlight, alerts), a little more opaque (HIG Materials).
    /// Follows `glass_tint` like the DWM face.
    pub fn text_glass(&self, large: bool) -> D2D1_COLOR_F {
        if large {
            with_a(self.menu_glass, (self.menu_glass.a + 0.06).min(1.0))
        } else {
            self.menu_glass
        }
    }

    /// The look on glass that is dark in both modes (Control Center's modules, macOS 27).
    pub fn on_tiles(&self) -> Palette {
        // (Secondary text a little stronger: over white these are mid grey.)
        Palette { accent: self.accent, text2: col(1.0, 1.0, 1.0, 0.74), ..Self::base(true, crate::ui::backdrop::tint()) }
    }

    /// Fingerprint of everything that changes how baked glass, labels and tiles look (dark,
    /// contrast theme, transparency off, glass/rim/shadow strengths, text and accent colours).
    pub fn look_key(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut mix = |v: u32| {
            for b in v.to_le_bytes() {
                h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
            }
        };
        let c = |c: &D2D1_COLOR_F| [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()];
        mix(self.dark as u32 | (self.hc as u32) << 1 | (self.opaque.is_some() as u32) << 2);
        for v in [self.rim_top, self.rim_bottom, self.rim, self.rim_fill, self.contour, self.glass_shadow, self.shadow] {
            mix(v.to_bits());
        }
        for col in [Some(&self.glass), Some(&self.menu_glass), Some(&self.text), Some(&self.accent), self.opaque.as_ref()].into_iter().flatten() {
            for v in c(col) {
                mix(v);
            }
        }
        h
    }

    /// `tint` (config `glass_tint`, Clear 0 .. Tinted 1) drives every glass: the dock and the
    /// glass bar (`glass`) all the way, glass with text (`menu_glass`: menus, panels, Spotlight,
    /// widgets, previews) between a floor that keeps labels readable and fully tinted (see
    /// `backdrop::surface_fill`). DWM's face follows the same numbers (`backdrop::face`).
    pub fn new(dark: bool, tint: f32, accent: crate::config::Accent) -> Self {
        use crate::ui::appearance;
        let mut p = Self::base(dark, tint);
        p.accent = appearance::accent(accent, dark);
        if crate::ui::backdrop::solid() {
            p.opaque = Some(if dark { col(0.15, 0.15, 0.16, 1.0) } else { col(0.93, 0.93, 0.95, 1.0) });
        }
        if appearance::high_contrast() {
            use windows::Win32::Graphics::Gdi::*;
            let c = appearance::sys_color;
            let bg = c(COLOR_WINDOW);
            let fg = c(COLOR_WINDOWTEXT);
            p.dark = appearance::luminance(bg.r, bg.g, bg.b) < 0.4;
            p.hc = true;
            p.opaque = Some(bg);
            p.glass = bg;
            p.menu_glass = bg;
            p.text = fg;
            p.text2 = fg;
            p.text3 = c(COLOR_GRAYTEXT);
            p.separator = fg;
            p.hairline = fg;
            p.accent = c(COLOR_HIGHLIGHT);
            p.on_accent = c(COLOR_HIGHLIGHTTEXT);
            p.dot = fg;
            p.card = c(COLOR_BTNFACE);
            p.hover = c(COLOR_HIGHLIGHT);
            p.control = c(COLOR_BTNFACE);
            p.track = c(COLOR_BTNFACE);
            p.fill = fg;
            p.on_fill = bg;
            p.rim_top = 0.0;
            p.rim_bottom = 0.0;
            p.rim = 0.0;
            p.contour = 0.0;
            p.glass_shadow = 0.0;
            p.shadow = 0.0;
        }
        p
    }

    fn base(dark: bool, tint: f32) -> Self {
        let t = tint.clamp(0.0, 1.0);
        if dark {
            Palette {
                dark,
                // Secondary white 0.60 (Apple 0.55): 4.5:1 over the darkest menu glass.
                text: col(1.0, 1.0, 1.0, 0.92),
                text2: col(1.0, 1.0, 1.0, 0.60),
                text3: col(1.0, 1.0, 1.0, 0.25),
                separator: col(1.0, 1.0, 1.0, 0.12),
                hairline: col(1.0, 1.0, 1.0, 0.10),
                opaque: None,
                hc: false,
                on_accent: col(1.0, 1.0, 1.0, 1.0),
                orange: rgb8(255, 146, 48),
                red: rgb8(255, 66, 69),
                green: rgb8(48, 209, 88),
                glass: col(0.08, 0.08, 0.09, 0.06 + 0.60 * t),
                menu_glass: col(0.10, 0.10, 0.11, 0.70 + crate::ui::backdrop::text_fill_delta(t)),
                rim_top: 0.55,
                rim_bottom: 0.10,
                rim: 0.34,
                rim_fill: 0.8,
                contour: 0.30,
                glass_shadow: 0.42,
                shadow: 1.0,
                accent: col(0.04, 0.52, 1.0, 1.0),
                dot: col(1.0, 1.0, 1.0, 0.80),
                card: col(1.0, 1.0, 1.0, 0.075),
                hover: col(1.0, 1.0, 1.0, 0.10),
                control: col(1.0, 1.0, 1.0, 0.15),
                track: col(1.0, 1.0, 1.0, 0.13),
                fill: col(1.0, 1.0, 1.0, 0.92),
                on_fill: col(0.0, 0.0, 0.0, 0.62),
            }
        } else {
            Palette {
                dark,
                // Secondary black 0.56 (Apple 0.50): 4.5:1 over light glass (see Design Guidelines).
                text: col(0.0, 0.0, 0.0, 0.86),
                text2: col(0.0, 0.0, 0.0, 0.56),
                text3: col(0.0, 0.0, 0.0, 0.26),
                separator: col(0.0, 0.0, 0.0, 0.10),
                hairline: col(0.0, 0.0, 0.0, 0.10),
                opaque: None,
                hc: false,
                on_accent: col(1.0, 1.0, 1.0, 1.0),
                orange: rgb8(255, 141, 40),
                red: rgb8(255, 56, 60),
                green: rgb8(52, 199, 89),
                glass: col(1.0, 1.0, 1.0, 0.10 + 0.62 * t),
                menu_glass: col(0.97, 0.97, 0.98, 0.74 + crate::ui::backdrop::text_fill_delta(t)),
                rim_top: 0.95,
                rim_bottom: 0.32,
                rim: 0.5,
                rim_fill: 0.8,
                contour: 0.10,
                glass_shadow: 0.25,
                shadow: 0.65,
                accent: col(0.0, 0.48, 1.0, 1.0),
                dot: col(0.0, 0.0, 0.0, 0.62),
                card: col(1.0, 1.0, 1.0, 0.45),
                hover: col(0.0, 0.0, 0.0, 0.06),
                control: col(0.0, 0.0, 0.0, 0.08),
                track: col(0.0, 0.0, 0.0, 0.09),
                fill: col(1.0, 1.0, 1.0, 1.0),
                on_fill: col(0.0, 0.0, 0.0, 0.58),
            }
        }
    }
}

/// Standard arrow cursor (used when registering the window class).
pub fn arrow_cursor() -> HCURSOR {
    unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() }
}

/// Short fade-in for menus & panels. Returns (alpha 0..1, still running).
pub fn fade_alpha(start: Option<std::time::Instant>) -> (f32, bool) {
    match start {
        Some(t0) => {
            let dur = if crate::ui::appearance::reduce_motion() { 0.10 } else { 0.16 };
            let t = crate::ui::motion::since(t0) / dur;
            (ease_out(t), t < 1.0)
        }
        None => (1.0, false),
    }
}

/// Shorten `text` with an ellipsis until it fits `max_w` pixels ("" when not even "…" fits).
pub fn fit_text(g: &Gfx, fmt: &IDWriteTextFormat, text: &str, max_w: f32) -> String {
    if g.measure(fmt, text) <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let make = |n: usize| chars[..n].iter().collect::<String>().trim_end().to_string() + "…";
    // Binary search for the longest prefix that fits.
    let (mut lo, mut hi) = (0usize, chars.len().saturating_sub(1));
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if g.measure(fmt, &make(mid)) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let t = make(lo);
    if g.measure(fmt, &t) <= max_w {
        t
    } else {
        String::new()
    }
}

/// Shorten long text in the middle ("Very long docu…name.txt"): window titles and file names
/// keep both their start and their distinguishing end (macOS Window menu).
pub fn middle_ellipsis(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars || max_chars < 5 {
        return text.to_string();
    }
    let keep = max_chars - 1;
    let head = keep * 2 / 3;
    let tail = keep - head;
    let a: String = chars[..head].iter().collect();
    let b: String = chars[chars.len() - tail..].iter().collect();
    format!("{}…{}", a.trim_end(), b.trim_start())
}

/// `v` clamped to `lo..=hi` that never panics: when the range is empty (`hi < lo`, e.g. a card
/// wider than the monitor) or NaN, the result is `lo`. (`f32::clamp` panics there, and with
/// `panic = "abort"` that would take the whole shell down.)
#[inline]
pub fn clampf(v: f32, lo: f32, hi: f32) -> f32 {
    if lo.is_nan() || hi.is_nan() || hi < lo || v.is_nan() {
        return lo;
    }
    v.max(lo).min(hi)
}

pub use crate::ui::motion::ease_out;

#[cfg(test)]
mod tests {
    use super::*;

    /// The pixels `draw` leaves in a fresh, cleared `w` x `h` surface (premultiplied BGRA).
    /// None: no software Direct2D here (nothing to compare).
    fn render(g: &Gfx, w: i32, h: i32, draw: impl FnOnce(&ID2D1RenderTarget)) -> Option<Vec<u32>> {
        let surf = Surface::new(g, w, h).ok()?;
        unsafe {
            surf.rt.BeginDraw();
            surf.rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            draw(&surf.rt);
            surf.rt.EndDraw(None, None).ok()?;
            let mut ds = DIBSECTION::default();
            if GetObjectW(surf.bmp.into(), std::mem::size_of::<DIBSECTION>() as i32, Some(&mut ds as *mut _ as *mut _)) == 0 || ds.dsBm.bmBits.is_null() {
                return None;
            }
            // SAFETY: the DIB holds w*h 32-bit pixels while `surf` is alive.
            Some(std::slice::from_raw_parts(ds.dsBm.bmBits as *const u32, (w * h) as usize).to_vec())
        }
    }

    /// (biggest channel difference, pixels that differ by more than 1) between two renders.
    fn diff(a: &[u32], b: &[u32]) -> (u32, usize) {
        let (mut worst, mut n) = (0, 0);
        for (p, q) in a.iter().zip(b) {
            let d = [0, 8, 16, 24].map(|sh| ((p >> sh) & 0xff).abs_diff((q >> sh) & 0xff)).into_iter().max().unwrap_or(0);
            worst = worst.max(d);
            n += (d > 1) as usize;
        }
        (worst, n)
    }

    /// The baked 9-slice must show what drawing the glass directly shows, for every palette:
    /// with transparency off the bake once left no room for the shadow and cut it off.
    #[test]
    fn chrome_cache_matches_direct_drawing() {
        let Ok(g) = Gfx::new() else { return };
        let (w, h) = (420, 320);
        let rect = rf(60.0, 50.0, 360.0, 250.0);
        let light = Palette::base(false, 0.25);
        let dark = Palette::base(true, 0.25);
        let solid = Palette { opaque: Some(col(0.93, 0.93, 0.95, 1.0)), ..light };
        let solid_dark = Palette { opaque: Some(col(0.15, 0.15, 0.16, 1.0)), ..dark };
        for (name, pal) in [("light", light), ("dark", dark), ("solid", solid), ("solid dark", solid_dark)] {
            for kind in [Glass::Regular, Glass::Clear, Glass::Solo] {
                for s in [1.0f32, 1.25, 1.5, 2.0] {
                    let draw = |cached: bool| {
                        CHROME_OFF.with(|c| c.set(!cached));
                        let px = render(&g, w, h, |rt| unsafe { draw_glass_as(kind, &g, rt, rect, 12.0 * s, s, &pal, pal.menu_glass, true) });
                        CHROME_OFF.with(|c| c.set(false));
                        px
                    };
                    let (Some(a), Some(b)) = (draw(true), draw(false)) else { return };
                    assert!(a.iter().any(|p| *p != 0), "{name} {kind:?} at {s}: nothing drawn");
                    // One antialiasing sub-sample of the 0.75 px contour may fall differently in
                    // the bake (its edge sits exactly on a sample row at scale 1): a few corner
                    // pixels by an eighth of its coverage. Anything more is a real difference.
                    let (worst, n) = diff(&a, &b);
                    assert!(worst <= 12 && n <= 64, "{name} {kind:?} at {s}: differs by {worst} in {n} pixels");
                }
            }
        }
    }
}
