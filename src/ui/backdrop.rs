//! Background blur (glass) via Windows.UI.Composition — the official API WinUI uses too.
//!
//! `HostBackdropBrush` = the screen content behind the window, already blurred by DWM.
//! Unlike the old accent policy (which ignores the window region, so its corners stay
//! square), a Composition visual can be clipped with an *antialiased* path of any shape: the
//! glass uses the same continuous-corner outline as the content layer (`gfx::glass_outline`).
//! All blur and effect work happens inside DWM (not in our process, no GPU device here).
//!
//! Face (Apple's Liquid Glass recipe, reverse-engineered numbers, see the vault note
//! "Liquid Glass Analysis"): one effect graph per glass window, compiled once per compositor:
//!
//! ```text
//!   B = backdrop (HostBackdrop: what is behind, already blurred by DWM)
//!   Top( Over( ColorMatrix_face(B), AlphaMask(ColorMatrix_edge(B), M) ), Flood(fill) )
//! ```
//! - `ColorMatrix_face`: luma remapped into [black, white] plus saturation, one 5x4 matrix;
//! - `ColorMatrix_edge` + mask `M` (a soft ring along the inside of the edge, a ShapeVisual
//!   in a `CompositionVisualSurface`): a brighter, more saturated band that stands in for
//!   Apple's rim refraction. Reuses the same single backdrop sample;
//! - `Flood`: Apple's white/black fill, an animatable `Fill.Color` (theme / tint changes only
//!   set a property; the light and dark matrices are separate factories, built once).
//!
//! At rest the graph costs nothing: DWM recomposites only when what is behind changes.
//!
//! Fallbacks:
//!  - Composition fails: accent acrylic + Windows 11 built-in rounded corners.
//!  - An effect graph fails: the plain HostBackdrop (and `draw_glass` draws its tint again).
//!  - Transparency effects off (Settings) or battery/energy saver: DWM draws no blur, so a
//!    solid theme-tinted fill is used instead of an empty / black backdrop.
//!  - DWM restart / GPU reset: `Backdrop::rebuild_effects` + `GlassHost::recover` rebuild
//!    the composition objects.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use windows::core::*;
use windows::Foundation::{IPropertyValue, PropertyValue};
use windows::Graphics::Effects::{IGraphicsEffect, IGraphicsEffect_Impl, IGraphicsEffectSource, IGraphicsEffectSource_Impl};
use windows::Graphics::{IGeometrySource2D, IGeometrySource2D_Impl};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::*;
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::System::WinRT::Graphics::Direct2D::*;
use windows::Win32::System::WinRT::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::System::DispatcherQueueController;
use windows::UI::Color;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::*;
use windows_numerics::Vector2;

use crate::system::shell;
use crate::ui::gfx;

// ---------------------------------------------------------------- the face recipe

/// What kind of glass a blur window shows (HIG Materials).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Look {
    /// Regular glass: menus, panels, previews, the tray strip.
    Regular,
    /// Regular glass on a bigger surface (Spotlight, alerts): a little more fill.
    Large,
    /// The glass menu bar: regular, no edge band, fill follows `glass_tint`.
    Bar,
    /// The dock: clear glass, fill follows `glass_tint`.
    Dock,
    /// The raw blurred backdrop (the genie's capture view imitates a Windows acrylic window).
    Plain,
}

/// Apple's face as (black, white, saturation): luma is mapped into [black, white] and the
/// chroma scaled by `sat`; per channel `out = black + (white - black)*Y + sat*(c - Y)`,
/// Y = Rec.709 luma of the (gamma-encoded) backdrop.
#[derive(Clone, Copy)]
pub(crate) struct Remap {
    pub black: f32,
    pub white: f32,
    pub sat: f32,
}

// Apple (QuartzCore, reverse-engineered): regular light 0.5..1.03 + white 0.4; regular dark
// 0.2..0.6 + black 0.4; clear 0.075..1.15, sat 1.06, no fill.
const REG_LIGHT: Remap = Remap { black: 0.5, white: 1.03, sat: 1.0 };
const REG_DARK: Remap = Remap { black: 0.2, white: 0.6, sat: 1.0 };
/// Clear glass (the dock); the lens bakes its band with it too.
pub(crate) const CLEAR: Remap = Remap { black: 0.075, white: 1.15, sat: 1.06 };
// The edge band: the same backdrop, brighter and a little more saturated.
const EDGE_LIGHT: Remap = Remap { black: 0.64, white: 1.12, sat: 1.25 };
const EDGE_DARK: Remap = Remap { black: 0.30, white: 0.80, sat: 1.25 };
const EDGE_CLEAR: Remap = Remap { black: 0.18, white: 1.25, sat: 1.25 };
/// Apple's fill over regular glass (white in light mode, black in dark).
const FILL: f32 = 0.40;
/// Extra fill on bigger surfaces (HIG: larger glass is a little more opaque).
const FILL_LARGE: f32 = 0.06;

/// The edge band mask: rings along the inside of the edge as (width in DIP, alpha). Stacked,
/// they fall off fast from the edge like Apple's quarter-circle refraction profile: coverage
/// 0.61 in the outer DIP, 0.35 at 3 DIP, 0.13 at 6, 0 past 9 (steps of < 0.13, invisible).
pub const BAND: [(f32, f32); 6] = [(1.0, 0.25), (2.0, 0.2), (3.5, 0.15), (5.0, 0.12), (7.0, 0.08), (9.0, 0.05)];

const REC709: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// The 5x4 colour matrix (D2D layout: row = input R, G, B, A, offset; column = output R, G, B,
/// A) for a luma remap + saturation, folded into one: out_c = black + sat*c + (white - black -
/// sat)*Y.
fn matrix(r: Remap) -> [f32; 20] {
    let k = r.white - r.black - r.sat;
    let mut m = [0.0f32; 20];
    for row in 0..3 {
        for c in 0..3 {
            m[row * 4 + c] = k * REC709[row] + if row == c { r.sat } else { 0.0 };
        }
    }
    m[15] = 1.0;
    m[16] = r.black;
    m[17] = r.black;
    m[18] = r.black;
    m
}

/// One glass look, ready for DWM (and for the off-screen simulation in `gfx::draw_glass`).
pub struct FaceFx {
    pub face: [f32; 20],
    pub edge: [f32; 20],
    /// Straight-alpha fill laid over everything.
    pub fill: D2D1_COLOR_F,
}

/// The face matrices + fill for a look (tint = config `glass_tint`, see `set_tint`).
pub fn face(look: Look, dark: bool) -> FaceFx {
    let t = tint();
    let (face, edge, a) = match look {
        Look::Dock => (CLEAR, EDGE_CLEAR, 0.55 * t),
        // Even "Ultra Clear" keeps 0.3: white bar text over a bright wallpaper stays >= 4.5:1.
        Look::Bar => (if dark { REG_DARK } else { REG_LIGHT }, if dark { EDGE_DARK } else { EDGE_LIGHT }, 0.3 + 0.3 * t),
        Look::Large => (if dark { REG_DARK } else { REG_LIGHT }, if dark { EDGE_DARK } else { EDGE_LIGHT }, surface_fill(t, true)),
        _ => (if dark { REG_DARK } else { REG_LIGHT }, if dark { EDGE_DARK } else { EDGE_LIGHT }, surface_fill(t, false)),
    };
    let v = if dark { 0.0 } else { 1.0 };
    FaceFx { face: matrix(face), edge: matrix(edge), fill: D2D1_COLOR_F { r: v, g: v, b: v, a } }
}

/// The fill at the Clear end of the slider for glass that holds text (menus, panels, Spotlight,
/// widgets, dialogs). The lowest fill at which primary labels keep >= 4.5:1 over every test
/// backdrop in both themes (worst: dark glass over pure green, 4.6:1; see `tests`).
const FILL_CLEAR: f32 = 0.35;
/// The default tint (0.25) leaves regular glass at Apple's fill (`FILL`).
const TINT_DEFAULT: f32 = 0.25;

/// The fill of glass that holds text at tint `t` (config `glass_tint`): macOS 27 "Liquid Glass"
/// Clear <-> Tinted applies to every glass, not only the Dock and the bar. Clear (0) = 0.35,
/// the default (0.25) = Apple's 0.40, Tinted (1) = 0.60; `large` surfaces (Spotlight, alerts)
/// get `FILL_LARGE` more.
pub fn surface_fill(t: f32, large: bool) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let base = if t < TINT_DEFAULT { FILL_CLEAR + (FILL - FILL_CLEAR) * t / TINT_DEFAULT } else { FILL + tinted(t) };
    base + if large { FILL_LARGE } else { 0.0 }
}

/// The fill of glass that holds text at the current `glass_tint` (shared helper for surfaces
/// drawn elsewhere: Spotlight, widgets, dialogs). What `face` hands to DWM for `Look::Regular`
/// (`large`: `Look::Large`).
pub fn text_fill(large: bool) -> f32 {
    surface_fill(tint(), large)
}

/// How much the current `glass_tint` moves text glass away from the default: added to the
/// software tint of the no-effect fallback (`gfx::Palette::menu_glass`), so it follows too.
pub fn text_fill_delta(t: f32) -> f32 {
    surface_fill(t, false) - FILL
}

/// macOS 26.1 "Liquid Glass: Tinted": every glass gets more opaque (more contrast), not only
/// the dock and the bar. Fully tinted adds 0.2 to the default fill.
fn tinted(t: f32) -> f32 {
    ((t - TINT_DEFAULT) / (1.0 - TINT_DEFAULT)).clamp(0.0, 1.0) * 0.2
}

/// Apply a 5x4 colour matrix to an opaque colour (clamped, like the DWM effect).
pub fn apply_matrix(m: &[f32; 20], c: D2D1_COLOR_F) -> D2D1_COLOR_F {
    let i = [c.r, c.g, c.b, 1.0];
    let o = |col: usize| (0..4).map(|row| i[row] * m[row * 4 + col]).sum::<f32>() + m[16 + col];
    D2D1_COLOR_F { r: o(0).clamp(0.0, 1.0), g: o(1).clamp(0.0, 1.0), b: o(2).clamp(0.0, 1.0), a: 1.0 }
}

/// Config `glass_tint` (0 = clear .. 1 = tinted): every glass follows it (`face`): the dock and
/// the glass bar all the way, glass with text between 0.35 and 0.60 (`surface_fill`).
#[cfg(not(test))]
static TINT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3E80_0000); // 0.25

// Tests run in parallel threads: each keeps its own tint so one test's Clear/Tinted sweep
// can't change another's glass.
#[cfg(test)]
thread_local! {
    static TINT: std::cell::Cell<f32> = const { std::cell::Cell::new(0.25) };
}

#[cfg(not(test))]
fn tint() -> f32 {
    f32::from_bits(TINT.load(Ordering::Relaxed))
}

#[cfg(test)]
fn tint() -> f32 {
    TINT.with(|t| t.get())
}

/// Set the `glass_tint` every glass fill follows; then call `GlassHost::set_dark`
/// (it re-applies the fill).
pub fn set_tint(t: f32) {
    #[cfg(not(test))]
    TINT.store(t.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    #[cfg(test)]
    TINT.with(|c| c.set(t.clamp(0.0, 1.0)));
}

/// true = glass faces are drawn by DWM (`draw_glass` then leaves its tint out).
static FACE: AtomicBool = AtomicBool::new(false);

pub fn dwm_face() -> bool {
    FACE.load(Ordering::Relaxed) || crate::ui::liquid::active()
}

// ---------------------------------------------------------------- effect graph plumbing

/// A Direct2D effect description for Composition: CLSID + properties + sources.
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct Effect {
    name: HSTRING,
    id: GUID,
    props: Vec<IPropertyValue>,
    srcs: Vec<IGraphicsEffectSource>,
    /// Animatable properties: (name, index, mapping).
    named: Vec<(&'static str, u32, GRAPHICS_EFFECT_PROPERTY_MAPPING)>,
}

impl IGraphicsEffectSource_Impl for Effect_Impl {}

impl IGraphicsEffect_Impl for Effect_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(self.name.clone())
    }
    fn SetName(&self, _: &HSTRING) -> Result<()> {
        Ok(())
    }
}

impl IGraphicsEffectD2D1Interop_Impl for Effect_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(self.id)
    }
    fn GetNamedPropertyMapping(&self, name: &PCWSTR, index: *mut u32, mapping: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING) -> Result<()> {
        let n = unsafe { name.to_string() }.unwrap_or_default();
        match self.named.iter().find(|(k, _, _)| k.eq_ignore_ascii_case(&n)) {
            Some((_, i, m)) if !index.is_null() && !mapping.is_null() => {
                unsafe {
                    *index = *i;
                    *mapping = *m;
                }
                Ok(())
            }
            _ => Err(E_INVALIDARG.into()),
        }
    }
    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(self.props.len() as u32)
    }
    fn GetProperty(&self, i: u32) -> Result<IPropertyValue> {
        self.props.get(i as usize).cloned().ok_or(E_INVALIDARG.into())
    }
    fn GetSource(&self, i: u32) -> Result<IGraphicsEffectSource> {
        self.srcs.get(i as usize).cloned().ok_or(E_INVALIDARG.into())
    }
    fn GetSourceCount(&self) -> Result<u32> {
        Ok(self.srcs.len() as u32)
    }
}

fn effect(name: &str, id: GUID, props: Vec<IPropertyValue>, srcs: Vec<IGraphicsEffectSource>) -> Result<IGraphicsEffectSource> {
    let e: IGraphicsEffect = Effect { name: HSTRING::from(name), id, props, srcs, named: Vec::new() }.into();
    e.cast()
}

fn pv_u32(x: u32) -> Result<IPropertyValue> {
    PropertyValue::CreateUInt32(x)?.cast()
}

fn pv_bool(x: bool) -> Result<IPropertyValue> {
    PropertyValue::CreateBoolean(x)?.cast()
}

fn pv_floats(x: &[f32]) -> Result<IPropertyValue> {
    PropertyValue::CreateSingleArray(x)?.cast()
}

fn param(n: &str) -> Result<IGraphicsEffectSource> {
    CompositionEffectSourceParameter::Create(&HSTRING::from(n))?.cast()
}

fn color_matrix(name: &str, m: &[f32; 20], src: IGraphicsEffectSource) -> Result<IGraphicsEffectSource> {
    // AlphaMode 1 = premultiplied (the effect un-premultiplies), ClampOutput = true.
    effect(name, CLSID_D2D1ColorMatrix, vec![pv_floats(m)?, pv_u32(1)?, pv_bool(true)?], vec![src])
}

/// `Top(Over(CM_face(B), AlphaMask(CM_edge(B), M)), Flood("Fill.Color"))` for one face.
fn build_factory(comp: &Compositor, face: Remap, edge: Remap) -> Result<CompositionEffectFactory> {
    let over_band = effect(
        "Over",
        CLSID_D2D1Composite,
        vec![pv_u32(0)?], // D2D1_COMPOSITE_MODE_SOURCE_OVER
        vec![
            color_matrix("Face", &matrix(face), param("B")?)?,
            effect("Band", CLSID_D2D1AlphaMask, vec![], vec![color_matrix("Edge", &matrix(edge), param("B")?)?, param("M")?])?,
        ],
    )?;
    let flood: IGraphicsEffect = Effect {
        name: HSTRING::from("Fill"),
        id: CLSID_D2D1Flood,
        props: vec![pv_floats(&[1.0, 1.0, 1.0, 0.0])?],
        srcs: vec![],
        named: vec![("Color", 0, GRAPHICS_EFFECT_PROPERTY_MAPPING_COLOR_TO_VECTOR4)],
    }
    .into();
    let top: IGraphicsEffect = Effect { name: HSTRING::from("Top"), id: CLSID_D2D1Composite, props: vec![pv_u32(0)?], srcs: vec![over_band, flood.cast()?], named: vec![] }.into();
    let anim: windows_collections::IIterable<HSTRING> = vec![HSTRING::from("Fill.Color")].into();
    let f = comp.CreateEffectFactoryWithProperties(&top, &anim)?;
    let st = f.LoadStatus()?;
    if st != CompositionEffectFactoryLoadStatus::Success && st != CompositionEffectFactoryLoadStatus::Pending {
        return Err(Error::new(E_FAIL, format!("effect factory load status {}", st.0)));
    }
    Ok(f)
}

/// The compiled glass graphs of one compositor (built once, rebuilt after a DWM reset) and a
/// software Direct2D factory for the clip outlines (CPU only, no device).
#[derive(Clone)]
pub struct GlassFx {
    light: CompositionEffectFactory,
    dark: CompositionEffectFactory,
    clear: CompositionEffectFactory,
    d2d: ID2D1Factory,
}

impl GlassFx {
    fn new(comp: &Compositor) -> Result<GlassFx> {
        let d2d: ID2D1Factory = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        Ok(GlassFx {
            light: build_factory(comp, REG_LIGHT, EDGE_LIGHT)?,
            dark: build_factory(comp, REG_DARK, EDGE_DARK)?,
            clear: build_factory(comp, CLEAR, EDGE_CLEAR)?,
            d2d,
        })
    }

    fn factory(&self, look: Look, dark: bool) -> &CompositionEffectFactory {
        match look {
            Look::Dock => &self.clear,
            _ if dark => &self.dark,
            _ => &self.light,
        }
    }
}

/// A glass outline handed to Composition (`CompositionPath`) as a Direct2D path geometry.
#[implement(IGeometrySource2D, IGeometrySource2DInterop)]
struct Outline {
    geom: ID2D1Geometry,
    pts: Vec<(f32, f32)>,
}

impl IGeometrySource2D_Impl for Outline_Impl {}

impl IGeometrySource2DInterop_Impl for Outline_Impl {
    fn GetGeometry(&self) -> Result<ID2D1Geometry> {
        Ok(self.geom.clone())
    }
    fn TryGetGeometryUsingFactory(&self, factory: Ref<ID2D1Factory>) -> Result<ID2D1Geometry> {
        let f = factory.ok()?;
        gfx::path_from_points(f, std::slice::from_ref(&self.pts)).ok_or(Error::from(E_FAIL))?.cast()
    }
}

fn composition_path(d2d: &ID2D1Factory, pts: Vec<(f32, f32)>) -> Result<CompositionPath> {
    let geom: ID2D1Geometry = gfx::path_from_points(d2d, std::slice::from_ref(&pts)).ok_or(Error::from(E_FAIL))?.cast()?;
    let src: IGeometrySource2D = Outline { geom, pts }.into();
    CompositionPath::Create(&src)
}

// ---------------------------------------------------------------- backdrop

pub struct Backdrop {
    comp: Compositor,
    _queue: DispatcherQueueController,
    fx: std::cell::RefCell<Option<GlassFx>>,
}

impl Backdrop {
    pub fn new() -> Result<Backdrop> {
        unsafe {
            let opts = DispatcherQueueOptions {
                dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_NONE,
            };
            let queue = CreateDispatcherQueueController(opts)?;
            let comp = Compositor::new()?;
            let bd = Backdrop { comp, _queue: queue, fx: std::cell::RefCell::new(None) };
            bd.rebuild_effects();
            Ok(bd)
        }
    }

    pub fn compositor(&self) -> Compositor {
        self.comp.clone()
    }

    /// (Re)compile the glass effect graphs: at start and after a display change / DWM reset,
    /// before the hosts' `recover`.
    pub fn rebuild_effects(&self) {
        let fx = match GlassFx::new(&self.comp) {
            Ok(f) => Some(f),
            Err(e) => {
                crate::util::log(&format!("glass effects unavailable, plain blur: {e:?}"));
                None
            }
        };
        FACE.store(fx.is_some(), Ordering::Relaxed);
        *self.fx.borrow_mut() = fx;
    }

    fn fx(&self) -> Option<GlassFx> {
        self.fx.borrow().clone()
    }
}

// ---------------------------------------------------------------- solid fallback

/// 0 = not read yet, 1 = blur, 2 = solid.
static SOLID: AtomicU8 = AtomicU8::new(0);

fn read_solid() -> bool {
    let mut v: u32 = 1;
    let mut size = 4u32;
    let transparency = unsafe {
        let r = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut _ as *mut _),
            Some(&mut size),
        );
        r != ERROR_SUCCESS || v != 0
    };
    let mut ps = SYSTEM_POWER_STATUS::default();
    let saver = unsafe { GetSystemPowerStatus(&mut ps).is_ok() } && ps.SystemStatusFlag == 1;
    // A contrast theme makes every surface opaque too (HIG Increase Contrast).
    !transparency || saver || crate::ui::appearance::high_contrast()
}

/// Should glass be drawn solid (transparency effects off / battery saver on)?
pub fn solid() -> bool {
    match SOLID.load(Ordering::Relaxed) {
        0 => {
            let s = read_solid();
            SOLID.store(if s { 2 } else { 1 }, Ordering::Relaxed);
            s
        }
        v => v == 2,
    }
}

/// Re-read the transparency / battery-saver state. true = it changed (then call
/// `GlassHost::set_dark` on every host, e.g. via `apply_palette`).
/// Call on WM_SETTINGCHANGE ("ImmersiveColorSet") and WM_POWERBROADCAST.
pub fn refresh_solid() -> bool {
    let s = read_solid();
    let old = SOLID.swap(if s { 2 } else { 1 }, Ordering::Relaxed);
    old != 0 && (old == 2) != s
}

fn solid_color(dark: bool) -> Color {
    if dark {
        Color { A: 0xFF, R: 0x26, G: 0x26, B: 0x29 }
    } else {
        Color { A: 0xFF, R: 0xED, G: 0xED, B: 0xF2 }
    }
}

/// Accent tint (ABGR) for the no-Composition fallback.
fn accent_tint(dark: bool, solid: bool) -> u32 {
    let c = solid_color(dark);
    let a: u32 = if solid { 0xF0 } else { 0x10 };
    (a << 24) | ((c.B as u32) << 16) | ((c.G as u32) << 8) | c.R as u32
}

fn to_color(c: D2D1_COLOR_F) -> Color {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color { A: b(c.a), R: b(c.r), G: b(c.g), B: b(c.b) }
}

// ---------------------------------------------------------------- glass host

/// One blur window (behind the layered window that draws the content).
pub struct GlassHost {
    pub hwnd: HWND,
    layer: Option<Layer>,
    comp: Option<Compositor>,
    fx: Option<GlassFx>,
    look: Look,
    /// The effect brush in use (None: plain backdrop or solid fill); its fill is a property.
    effect: Option<CompositionEffectBrush>,
    last: (i32, i32, i32, i32, i32),
    /// Last size + corner radius (re-applied when the layer is rebuilt).
    size: (f32, f32, f32),
    opacity: Cell<f32>,
    dark: bool,
    /// The look currently applied (true = solid fill).
    solid: bool,
    /// The face is rendered by `liquid` (refracted live backdrop) instead of DWM's effect graph.
    liquid: bool,
    /// Never `liquid` (see `new_static`).
    no_liquid: bool,
}

impl Drop for GlassHost {
    fn drop(&mut self) {
        if self.liquid {
            crate::ui::liquid::detach(self.hwnd);
        }
    }
}

struct Layer {
    target: DesktopWindowTarget,
    sprite: SpriteVisual,
    clip: CompositionGeometricClip,
    /// The glass outline (clip and edge-band mask share it).
    path: CompositionPathGeometry,
    /// Fallback clip when a path can't be made.
    round: CompositionRoundedRectangleGeometry,
    /// Edge-band mask: soft rings in a visual surface.
    mask_vis: ShapeVisual,
    mask_surf: CompositionVisualSurface,
    mask: CompositionSurfaceBrush,
    /// The rings (one per `BAND` entry; none without a band) and the DPI scale their strokes
    /// were set for (kept in step with the window's DPI, see `set_band_scale`).
    rings: Vec<CompositionSpriteShape>,
    ring_scale: Cell<f32>,
}

impl Drop for Layer {
    fn drop(&mut self) {
        // Free the window's composition target, so a new one can be created for it.
        let _ = self.target.Close();
    }
}

/// Extra style for blur windows when Composition is available.
pub const EX_STYLE: WINDOW_EX_STYLE = WS_EX_NOREDIRECTIONBITMAP;

impl GlassHost {
    pub fn new(bd: Option<&Backdrop>, hwnd: HWND, dark: bool) -> GlassHost {
        Self::make(bd, hwnd, dark, false)
    }

    /// Glass that never takes the live refraction: always DWM's effect graph. For glass under
    /// other windows (desktop widgets): the screen capture shows whatever covers it, not what
    /// is behind it, and it would work for every change in a window lying over it. DWM blurs
    /// what really is behind and leaves a covered window alone.
    pub fn new_static(bd: Option<&Backdrop>, hwnd: HWND, dark: bool) -> GlassHost {
        Self::make(bd, hwnd, dark, true)
    }

    fn make(bd: Option<&Backdrop>, hwnd: HWND, dark: bool, no_liquid: bool) -> GlassHost {
        let mut g = GlassHost {
            hwnd,
            layer: None,
            comp: bd.map(|b| b.compositor()),
            fx: bd.and_then(|b| b.fx()),
            look: Look::Regular,
            effect: None,
            last: (0, 0, 0, 0, -1),
            size: (0.0, 0.0, 0.0),
            opacity: Cell::new(1.0),
            dark,
            solid: solid(),
            liquid: false,
            no_liquid,
        };
        g.build();
        g
    }

    /// Choose the glass kind (default `Look::Regular`).
    pub fn set_look(&mut self, look: Look) {
        if look != self.look {
            self.look = look;
            if self.layer.is_some() {
                self.build();
            }
        }
    }

    fn build(&mut self) {
        self.layer = None;
        self.effect = None;
        let band = !matches!(self.look, Look::Bar | Look::Plain);
        self.layer = self.comp.as_ref().and_then(|c| Layer::new(c, self.hwnd, band).ok());
        match &self.layer {
            Some(_) => {
                self.apply_brush();
                let (w, h, r) = self.size;
                if w > 0.0 && h > 0.0 {
                    self.apply_size(w, h, r);
                }
                self.set_opacity(self.opacity.get());
            }
            None => {
                // Fallback: accent blur + DWM rounded corners (fixed ~8 px radius).
                shell::set_accent(self.hwnd, 2, accent_tint(self.dark, self.solid));
                unsafe {
                    let pref = DWMWCP_ROUND;
                    let _ = DwmSetWindowAttribute(self.hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const _ as *const _, 4);
                }
            }
        }
    }

    fn apply_brush(&mut self) {
        self.effect = None;
        let (Some(l), Some(c)) = (&self.layer, &self.comp) else { return };
        // Liquid Glass (live refraction) when it runs; DWM's effect graph otherwise.
        if !self.solid && !self.no_liquid && self.look != Look::Plain && crate::ui::liquid::active() {
            let (x, y, w, h, r4) = self.last;
            let rect = (r4 >= 0).then_some((x, y, w, h, r4 as f32 / 4.0));
            if crate::ui::liquid::attach(self.hwnd, &l.sprite, self.look, self.dark, rect, self.opacity.get()) {
                self.liquid = true;
                return;
            }
        }
        if std::mem::take(&mut self.liquid) {
            crate::ui::liquid::detach(self.hwnd);
        }
        let brush: Result<CompositionBrush> = if self.solid {
            c.CreateColorBrushWithColor(solid_color(self.dark)).and_then(|b| b.cast())
        } else if let (Some(fx), false) = (&self.fx, self.look == Look::Plain) {
            match self.effect_brush(l, c, fx) {
                Ok(b) => {
                    let r = b.cast();
                    self.effect = Some(b);
                    r
                }
                Err(e) => {
                    // This window shows the plain blur: draw_glass must draw its tint again.
                    crate::util::log(&format!("glass effect brush failed, plain blur: {e:?}"));
                    FACE.store(false, Ordering::Relaxed);
                    c.CreateHostBackdropBrush().and_then(|b| b.cast())
                }
            }
        } else {
            c.CreateHostBackdropBrush().and_then(|b| b.cast())
        };
        if let (Ok(b), Some(l)) = (brush, &self.layer) {
            let _ = l.sprite.SetBrush(&b);
        }
    }

    fn effect_brush(&self, l: &Layer, c: &Compositor, fx: &GlassFx) -> Result<CompositionEffectBrush> {
        let b = fx.factory(self.look, self.dark).CreateBrush()?;
        // The glass bar samples HostBackdrop too, not `TryCreateBlurredWallpaperBackdropBrush`:
        // that brush only knows the system wallpaper *image*, so with an animated wallpaper
        // (Wallpaper Engine draws its own window behind the icons) the bar showed a different
        // picture from the one around it (tested 2026-12-02).
        b.SetSourceParameter(&HSTRING::from("B"), &c.CreateHostBackdropBrush()?)?;
        b.SetSourceParameter(&HSTRING::from("M"), &l.mask)?;
        b.Properties()?.InsertColor(&HSTRING::from("Fill.Color"), to_color(face(self.look, self.dark).fill))?;
        Ok(b)
    }

    fn apply_size(&self, w: f32, h: f32, radius: f32) {
        let Some(l) = &self.layer else { return };
        let size = Vector2 { X: w, Y: h };
        let _ = l.sprite.SetSize(size);
        let _ = l.mask_vis.SetSize(size);
        let _ = l.mask_surf.SetSourceSize(size);
        // Exactly the outline draw_glass uses, in the same pixels.
        let path = self.fx.as_ref().ok_or(Error::from(E_FAIL)).and_then(|fx| composition_path(&fx.d2d, gfx::glass_outline(0.0, 0.0, w, h, radius)));
        match path {
            Ok(p) => {
                let _ = l.path.SetPath(&p);
                let _ = l.clip.SetGeometry(&l.path);
            }
            Err(_) => {
                let _ = l.round.SetSize(size);
                let r = radius.min(w / 2.0).min(h / 2.0);
                let _ = l.round.SetCornerRadius(Vector2 { X: r, Y: r });
                let _ = l.clip.SetGeometry(&l.round);
            }
        }
    }

    /// Theme changed (and/or the transparency setting, the glass tint): update the face.
    pub fn set_dark(&mut self, dark: bool) {
        self.check_liquid();
        let solid = solid();
        if dark == self.dark && solid == self.solid && self.liquid {
            // Only the tint can have changed: render the liquid face again.
            self.apply_brush();
            return;
        }
        if dark == self.dark && solid == self.solid {
            // Only the tint can have changed: one animatable property, no new brush.
            if let Some(b) = &self.effect {
                if let Ok(p) = b.Properties() {
                    let _ = p.InsertColor(&HSTRING::from("Fill.Color"), to_color(face(self.look, dark).fill));
                }
            }
            return;
        }
        self.dark = dark;
        self.solid = solid;
        if self.layer.is_some() {
            self.apply_brush();
        } else {
            shell::set_accent(self.hwnd, 2, accent_tint(dark, solid));
        }
    }

    /// Rebuild the composition objects (after a DWM restart / GPU reset / display change,
    /// the old visuals can stay empty). `bd` = the current backdrop (None keeps the old one).
    /// Wired by the app on WM_DISPLAYCHANGE / DWM restart.
    pub fn recover(&mut self, bd: Option<&Backdrop>) {
        if let Some(bd) = bd {
            self.comp = Some(bd.compositor());
            self.fx = bd.fx();
        }
        self.solid = solid();
        self.build();
        self.invalidate();
    }

    /// Place the glass at screen (x, y, w, h) with corner radius `radius` (pixels).
    pub fn place(&mut self, x: i32, y: i32, w: i32, h: i32, radius: f32, topmost: bool) {
        self.check_liquid();
        let key = (x, y, w, h, (radius * 4.0) as i32);
        if key == self.last {
            if self.liquid {
                // Maybe shown again with ShowWindow since (see `shown`).
                crate::ui::liquid::shown(self.hwnd);
            }
            return;
        }
        let resized = (w as f32, h as f32, radius) != self.size;
        self.last = key;
        self.size = (w as f32, h as f32, radius);
        if resized {
            self.apply_size(w as f32, h as f32, radius);
        }
        unsafe {
            let after = if topmost { Some(HWND_TOPMOST) } else { None };
            let mut flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER;
            if !topmost {
                flags |= SWP_NOZORDER;
            }
            crate::ui::motion::prof_phase(crate::ui::motion::PH_PLACE, || {
                let _ = SetWindowPos(self.hwnd, after, x, y, w.max(1), h.max(1), flags);
            });
        }
        // On another monitor the window may have another DPI: the edge band keeps its DIP width.
        if let Some(l) = &self.layer {
            l.set_band_scale(dpi_scale(self.hwnd));
        }
        if self.liquid {
            crate::ui::liquid::place(self.hwnd, x, y, w, h, radius);
        }
    }

    /// The window was shown again (ShowWindow) without a new place or opacity: Liquid Glass
    /// restarts the capture it released while the window was hidden.
    pub fn shown(&self) {
        if self.liquid {
            crate::ui::liquid::shown(self.hwnd);
        }
    }

    /// Liquid Glass stopped under this host (device lost, unsupported capture) and nobody has
    /// called `recover` yet: back to the DWM effect graph with its tint, never a bare sprite.
    fn check_liquid(&mut self) {
        if self.liquid && !crate::ui::liquid::active() {
            self.apply_brush();
        }
    }

    /// Blur opacity (fades together with the glass layer).
    pub fn set_opacity(&self, a: f32) {
        self.opacity.set(a.clamp(0.0, 1.0));
        if let Some(l) = &self.layer {
            let _ = l.sprite.SetOpacity(self.opacity.get());
        }
        if self.liquid {
            crate::ui::liquid::opacity(self.hwnd, self.opacity.get());
        }
    }

    pub fn invalidate(&mut self) {
        self.last = (0, 0, 0, 0, -1);
    }
}

impl Layer {
    fn new(comp: &Compositor, hwnd: HWND, band: bool) -> Result<Layer> {
        unsafe {
            // Required for a Win32 window to use the host backdrop brush.
            let on: BOOL = TRUE;
            DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as *const _, 4)?;
            let interop: ICompositorDesktopInterop = comp.cast()?;
            let target = interop.CreateDesktopWindowTarget(hwnd, false)?;
            let sprite = comp.CreateSpriteVisual()?;
            let path = comp.CreatePathGeometry()?;
            let round = comp.CreateRoundedRectangleGeometry()?;
            let clip = comp.CreateGeometricClipWithGeometry(&round)?;
            sprite.SetClip(&clip)?;
            target.SetRoot(&sprite)?;
            // Edge-band mask: rings stroked along the outline (half of each stroke falls
            // outside the clip, so a stroke 2d wide reaches d inside), stacked for a soft
            // inner falloff. No strokes = no band (the menu bar).
            let mask_vis = comp.CreateShapeVisual()?;
            let s = dpi_scale(hwnd);
            let mut rings = Vec::new();
            if band {
                for (d, a) in BAND {
                    let shape = comp.CreateSpriteShapeWithGeometry(&path)?;
                    shape.SetStrokeBrush(&comp.CreateColorBrushWithColor(Color { A: (a * 255.0).round() as u8, R: 255, G: 255, B: 255 })?)?;
                    shape.SetStrokeThickness(2.0 * d * s)?;
                    mask_vis.Shapes()?.Append(&shape)?;
                    rings.push(shape);
                }
            }
            let mask_surf = comp.CreateVisualSurface()?;
            mask_surf.SetSourceVisual(&mask_vis)?;
            let mask = comp.CreateSurfaceBrushWithSurface(&mask_surf)?;
            mask.SetStretch(CompositionStretch::None)?;
            mask.SetHorizontalAlignmentRatio(0.0)?;
            mask.SetVerticalAlignmentRatio(0.0)?;
            Ok(Layer { target, sprite, clip, path, round, mask_vis, mask_surf, mask, rings, ring_scale: Cell::new(s) })
        }
    }

    /// The window moved to a monitor with another DPI: the rings keep their width in DIP.
    fn set_band_scale(&self, s: f32) {
        if s == self.ring_scale.get() {
            return;
        }
        self.ring_scale.set(s);
        for (shape, (d, _)) in self.rings.iter().zip(BAND) {
            let _ = shape.SetStrokeThickness(2.0 * d * s);
        }
    }
}

/// The window's DPI scale (1.0 = 96 DPI).
fn dpi_scale(hwnd: HWND) -> f32 {
    unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(r: f32, g: f32, b: f32) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r, g, b, a: 1.0 }
    }

    fn over(top: D2D1_COLOR_F, a: f32, under: D2D1_COLOR_F) -> D2D1_COLOR_F {
        c(top.r * a + under.r * (1.0 - a), top.g * a + under.g * (1.0 - a), top.b * a + under.b * (1.0 - a))
    }

    fn contrast(x: D2D1_COLOR_F, y: D2D1_COLOR_F) -> f32 {
        let l = |c: D2D1_COLOR_F| crate::ui::appearance::luminance(c.r, c.g, c.b);
        let (a, b) = (l(x), l(y));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Clear <-> Tinted moves every glass, and glass with text keeps primary labels at >= 4.5:1
    /// at the Clear end over black, white, grey and saturated backdrops, in both themes.
    #[test]
    fn clear_end_keeps_text_contrast() {
        assert!((surface_fill(0.0, false) - FILL_CLEAR).abs() < 1e-6);
        assert!((surface_fill(TINT_DEFAULT, false) - FILL).abs() < 1e-6);
        assert!((surface_fill(1.0, false) - 0.60).abs() < 1e-6);
        assert!(surface_fill(0.1, false) < surface_fill(0.2, false) && surface_fill(0.5, false) < surface_fill(0.8, false));
        let backdrops = [
            c(0.0, 0.0, 0.0),
            c(1.0, 1.0, 1.0),
            c(0.5, 0.5, 0.5),
            c(1.0, 0.0, 0.0),
            c(0.0, 1.0, 0.0),
            c(0.0, 0.0, 1.0),
            c(1.0, 1.0, 0.0),
            c(0.0, 1.0, 1.0),
            c(1.0, 0.0, 1.0),
            c(1.0, 0.5, 0.0),
            c(0.05, 0.1, 0.3),
        ];
        // Primary label alphas of `gfx::Palette` (light black 0.86, dark white 0.92).
        for (dark, text_a) in [(false, 0.86), (true, 0.92)] {
            let rem = if dark { REG_DARK } else { REG_LIGHT };
            let fill = if dark { c(0.0, 0.0, 0.0) } else { c(1.0, 1.0, 1.0) };
            let ink = if dark { c(1.0, 1.0, 1.0) } else { c(0.0, 0.0, 0.0) };
            for bg in backdrops {
                let face = apply_matrix(&matrix(rem), bg);
                let plate = over(fill, surface_fill(0.0, false), face);
                let text = over(ink, text_a, plate);
                let cr = contrast(text, plate);
                assert!(cr >= 4.5, "dark={dark} over {bg:?}: {cr:.2}:1");
            }
        }
    }
}
