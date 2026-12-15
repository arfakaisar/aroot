//! Liquid Glass, rendered the way Apple renders it: a sharp copy of what is behind the glass,
//! blurred lightly, **refracted along the edge** (the content around the shape bends into its
//! rim), remapped with Apple's face matrix and lit along the bevel. DWM alone can't do this: its
//! backdrop is always heavily blurred and can't be displaced (vault "Liquid Glass Analysis" §3),
//! so this module reads the screen itself with Windows.Graphics.Capture and runs a small shader.
//! ADR-012 records the trade.
//!
//! Cost:
//! - one capture session per monitor that shows glass, only while some glass is visible;
//! - Windows sends a frame only when something on that monitor changed (nothing at rest = 0 CPU,
//!   0 GPU here) and reports which rectangles changed: a glass surface re-renders only when
//!   content inside its own sampling area changed, when it moves or when its style changes;
//! - one render = a copy of the region under the glass, a separable Gaussian at 1/2^L size and
//!   one full-size pass. Well under a millisecond of GPU for a dock or a menu.
//!
//! Our own glass and content windows are excluded from capture (`WDA_EXCLUDEFROMCAPTURE`), so
//! the glass never sees itself. Side effect: screen captures by other apps don't show them.
//!
//! Game mode: `shutdown()` closes every session, drops the device and clears the exclusion.
//! Everything here runs on the UI thread (the frame pool posts its frames to the UI thread's
//! dispatcher queue, created by `backdrop::Backdrop`).

use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::WinRT::Composition::{ICompositionDrawingSurfaceInterop, ICompositorInterop};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::UI::Composition::*;

use crate::ui::backdrop::{self, Look};

// ---------------------------------------------------------------- optics

/// How one kind of glass bends, blurs and catches light (DIP). Apple (reverse-engineered and
/// measured on macOS 27, see the vault note): the centre stays nearly sharp (a light mip blur),
/// all the bending happens in an edge band whose width follows the corner radius (`LENS_K`), and
/// content just outside the shape (`LENS_PULL` x the band) bends into it; the light sits in the rim: a thin bright line (software, `gfx::glass_rim`)
/// over a soft inner glow from the upper left, with a faint inner shade along the lower edge.
#[derive(Clone, Copy)]
struct Optics {
    /// Gaussian sigma of the backdrop blur.
    blur: f32,
    /// Fixed band width and pull (DIP) for glass without a lens (the bar); 0 = from the shape
    /// (`LENS_K`, `LENS_PULL`): one lens for every glass with an edge.
    zone: f32,
    amount: f32,
    /// Inner glow: strength of the key light (upper left; the opposite diagonal gets
    /// `GLOW_FILL` of it), and its falloff width from the edge.
    glow: f32,
    glow_w: f32,
    /// Inner shade along the lower edge (multiplies the face; 0 = none).
    shade: f32,
}

/// One material (macOS 27 Liquid Glass): the Dock, widgets, menus, panels and Spotlight share
/// the lens, the glow and the shade; only the blur differs (the clear variant keeps the backdrop
/// sharp, regular glass that holds text frosts it a little).
fn optics(look: Look) -> Optics {
    let lit = Optics { blur: 3.0, zone: 0.0, amount: 0.0, glow: 0.26, glow_w: 4.0, shade: 0.05 };
    match look {
        Look::Dock => Optics { blur: 1.0, ..lit },
        Look::Large => Optics { blur: 3.5, ..lit },
        Look::Bar => Optics { blur: 3.5, zone: 4.0, amount: 6.0, glow: 0.0, glow_w: 1.0, shade: 0.0 },
        _ => lit,
    }
}

/// The lens band is this share of the corner radius (macOS 27: a widget, r 22 pt, bends ~12 pt
/// of its edge; the Dock and Spotlight about as much, a menu, r 12 pt, ~6 pt), within
/// `LENS_MIN..=LENS_MAX` DIP and never more than 0.4 of the half size.
const LENS_K: f32 = 0.55;
const LENS_MIN: f32 = 4.0;
const LENS_MAX: f32 = 16.0;
/// The outermost pixel of the band samples this many band widths outside the edge: the
/// backdrop bends outward near the rim (squeezed about 2x into the band), the centre stays flat.
const LENS_PULL: f32 = 1.1;

/// The opposite diagonal's light relative to the key light (Apple: a key and a fill light).
const GLOW_FILL: f32 = 0.55;
/// Dark glass: light gathers along the lower edge too (macOS 27 dark glass glows at the bottom).
const GLOW_FILL_DARK: f32 = 0.9;
/// Mip level whose texels average what lies under the content for the adaptive legibility
/// (2^5 = 32 px squares: about one line of menu text plus its padding).
const ADAPT_LEVEL: u32 = 5;

/// Everything one glass render needs besides the source texture: the constant buffer (`dst.xy`
/// and `src.xy` are filled in by the caller), the blur's mip level, the margin of backdrop
/// around the glass it samples, and how many mip levels the source copy needs.
struct Plan {
    cb: Cb,
    level: u32,
    margin: i32,
}

/// The shader constants for a `w` x `h` px glass of `look` at DPI scale `s` (shared by the live
/// render and `--liquid-render`, so the PNGs show exactly what the screen shows).
fn plan(look: Look, dark: bool, w: u32, h: u32, radius: f32, s: f32) -> Plan {
    let o = optics(look);
    let half = w.min(h) as f32 / 2.0;
    let radius = radius.clamp(0.0, half);
    // The band follows the shape (its corner radius); a small shape gets a narrower band that
    // bends as much relative to it (same profile).
    let (zone, amount) = if o.zone > 0.0 {
        let zone_px = o.zone * s;
        let zone = zone_px.min(half * 0.85).max(1.0);
        (zone, o.amount * s * zone / zone_px)
    } else {
        let zone = (radius * LENS_K).clamp(LENS_MIN * s, LENS_MAX * s).min(half * 0.4).max(1.0);
        (zone, zone * LENS_PULL)
    };
    let sigma = o.blur * s;
    let level: u32 = if sigma > 3.0 { ((sigma / 1.5).log2().floor() as u32).min(4) } else { 0 };
    let margin = (amount + 3.0 * sigma + 2.0).ceil() as i32;
    let fx = backdrop::liquid_face(look, dark);
    let col = |c: usize| [fx.face[c], fx.face[4 + c], fx.face[8 + c], fx.face[16 + c]];
    let glow = if dark { o.glow * 0.6 } else { o.glow };
    let cb = Cb {
        dst: [0.0, 0.0, w as f32, h as f32],
        shape: [w as f32 / 2.0, h as f32 / 2.0, radius, (radius * 1.5).min(half)],
        refr: [zone, amount, glow, o.glow_w * s],
        src: [0.0; 4],
        mr: col(0),
        mg: col(1),
        mb: col(2),
        fill: [fx.fill.r, fx.fill.g, fx.fill.b, fx.fill.a],
        blur: [0.0, 0.0, sigma / (1u32 << level) as f32, level as f32],
        adapt: [ADAPT_LEVEL as f32, fx.target, if fx.darken { 1.0 } else { 0.0 }, fx.adapt],
        lit: [if dark { o.shade * 0.5 } else { o.shade }, 2.0 * o.glow_w * s, if dark { GLOW_FILL_DARK } else { GLOW_FILL }, 0.0],
    };
    Plan { cb, level, margin }
}

/// Mip levels a `w` x `h` copy needs: the blur's level, the fingerprint's and the adaptive
/// average's, never more than the texture can have.
fn mip_count(level: u32, w: u32, h: u32) -> u32 {
    let full = 32 - w.max(h).max(1).leading_zeros();
    (level.max(print_level(w, h)).max(ADAPT_LEVEL) + 1).min(full)
}

// ---------------------------------------------------------------- shaders

// Precompiled to src/ui/shaders/liquid_*.dxbc by `python -I scripts/build-shaders.py`: run it
// after editing this source (until then debug builds compile it at run time, see `blob`, and
// release builds don't build).
const SHADER: &str = r#"
cbuffer C : register(b0) {
    float4 dst;   // viewport x, y; glass w, h (px)
    float4 shape; // half w, half h, corner radius, gradient radius
    float4 refr;  // zone, amount, glow, glow width (px)
    float4 src;   // glass origin in source texels; 1/source w, 1/source h
    float4 mr; float4 mg; float4 mb; // face matrix, one output channel each (w = offset)
    float4 fill;  // straight-alpha fill
    float4 blur;  // texel step (uv), sigma (texels), source mip level (glass: the blurred level)
    float4 adapt; // mip of the local average, target luminance, 1 = darken / 0 = lighten, strength
    float4 lit;   // inner shade, its width (px), fill light / key light, unused
};
Texture2D tex : register(t0);
SamplerState smp : register(s0);
struct VO { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; };

VO vs(uint id : SV_VertexID) {
    VO o;
    float2 uv = float2((id << 1) & 2, id & 2);
    o.pos = float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    o.uv = uv;
    return o;
}

float4 blur1(VO i) : SV_TARGET {
    float s = max(blur.z, 0.35);
    int r = min((int)ceil(s * 3.0), 24);
    float4 acc = 0;
    float ws = 0;
    [loop] for (int k = -r; k <= r; k++) {
        float w = exp(-0.5 * k * k / (s * s));
        acc += tex.SampleLevel(smp, i.uv + blur.xy * k, blur.w) * w;
        ws += w;
    }
    return acc / ws;
}

float sdf(float2 q, float2 h, float r) {
    float2 d = abs(q) - h + r;
    return min(max(d.x, d.y), 0.0) + length(max(d, 0.0)) - r;
}

// Outward normal of a rounded rect with a larger radius (Kyant: 1.5x removes the seam where a
// straight edge meets the corner).
float2 nrm(float2 q, float2 h, float r) {
    float2 d = abs(q) - h + r;
    float2 n = (d.x > 0.0 && d.y > 0.0) ? normalize(d) : (d.x > d.y ? float2(1.0, 0.0) : float2(0.0, 1.0));
    return n * float2(q.x < 0.0 ? -1.0 : 1.0, q.y < 0.0 ? -1.0 : 1.0);
}

// The face: luma remap + saturation (one matrix), then the variant's fill.
float3 face(float3 c) {
    float3 o = saturate(float3(dot(c, mr.xyz) + mr.w, dot(c, mg.xyz) + mg.w, dot(c, mb.xyz) + mb.w));
    return lerp(o, fill.rgb, fill.a);
}

// Adaptive legibility: the extra fill that brings a plate of colour o to the target luminance
// (0 when it is already there). Luminance ~ sum(709 * c^2), its square root ~ perceived lightness.
float need(float3 o) {
    float l = sqrt(dot(o * o, float3(0.2126, 0.7152, 0.0722)));
    float t = sqrt(adapt.y);
    float a = adapt.z > 0.5 ? (l - t) / max(l, 1e-4) : (t - l) / max(1.0 - l, 1e-4);
    return saturate(a) * adapt.w;
}

float4 glass(VO i) : SV_TARGET {
    float2 p = i.pos.xy - dst.xy;
    float2 q = p - dst.zw * 0.5;
    float din = -sdf(q, shape.xy, shape.z);
    float2 n = nrm(q, shape.xy, shape.w);
    // Quarter-circle lens profile: 0 at the inner end of the zone, the full amount at the edge.
    float t = saturate(1.0 - din / refr.x);
    float2 off = refr.y * (1.0 - sqrt(1.0 - t * t)) * n;
    float3 c = tex.SampleLevel(smp, (p + off + src.xy) * src.zw, blur.w).rgb;
    float3 avg = tex.SampleLevel(smp, (p + src.xy) * src.zw, adapt.x).rgb;
    float3 o = lerp(face(c), fill.rgb, need(face(avg)));
    // Inner glow: a key light from the upper left and a weaker fill light on the opposite
    // diagonal, strongest at the edge and fading inward (the thin rim line is drawn in software).
    float d = dot(n, float2(-0.70710678, -0.70710678));
    float e = max(din, 0.0);
    float l = refr.z * (d > 0.0 ? d : -lit.z * d) * exp(-e / refr.w);
    o = 1.0 - (1.0 - o) * (1.0 - l);
    // Inner shade: the lower edge turns away from the light.
    o *= 1.0 - lit.x * saturate(n.y) * exp(-e / lit.y);
    return float4(o, 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Cb {
    dst: [f32; 4],
    shape: [f32; 4],
    refr: [f32; 4],
    src: [f32; 4],
    mr: [f32; 4],
    mg: [f32; 4],
    mb: [f32; 4],
    fill: [f32; 4],
    blur: [f32; 4],
    adapt: [f32; 4],
    lit: [f32; 4],
}

/// FNV-1a 64 of a shader source: tells whether a precompiled blob was built from it.
pub(crate) const fn fnv1a(s: &str) -> u64 {
    let b = s.as_bytes();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < b.len() {
        h ^= b[i] as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
        i += 1;
    }
    h
}

/// The hash `build-shaders.py` stored next to its blobs (hex; anything else is skipped).
pub(crate) const fn hex64(s: &str) -> u64 {
    let b = s.as_bytes();
    let mut h: u64 = 0;
    let mut i = 0;
    while i < b.len() {
        let d = match b[i] {
            c @ b'0'..=b'9' => Some(c - b'0'),
            c @ b'a'..=b'f' => Some(c - b'a' + 10),
            c @ b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        };
        if let Some(d) = d {
            h = h << 4 | d as u64;
        }
        i += 1;
    }
    h
}

/// A shader's bytecode without `d3dcompiler_47.dll` when possible: the precompiled blob while it
/// was built from the current source (`pre`), else compiled once per process and kept in `cell`
/// (a restart after a game or a display change doesn't compile again).
pub(crate) fn shader_blob(pre: Option<&'static [u8]>, cell: &'static OnceLock<Vec<u8>>, compile: impl FnOnce() -> Result<Vec<u8>>) -> Result<&'static [u8]> {
    if let Some(b) = pre {
        return Ok(b);
    }
    if let Some(b) = cell.get() {
        return Ok(b);
    }
    let b = compile()?;
    Ok(cell.get_or_init(|| b))
}

/// A precompiled blob looks like DXBC (`build-shaders.py` output, not an empty or foreign file).
/// (Only the release build's assertions ask.)
#[cfg_attr(debug_assertions, allow(dead_code))]
pub(crate) const fn is_dxbc(b: &[u8]) -> bool {
    b.len() > 32 && b[0] == b'D' && b[1] == b'X' && b[2] == b'B' && b[3] == b'C'
}

/// The blobs in src/ui/shaders were built from this very SHADER (checked at build time).
const PRECOMPILED: bool = fnv1a(SHADER) == hex64(include_str!("shaders/liquid.fnv"));
const VS: &[u8] = include_bytes!("shaders/liquid_vs.dxbc");
const PS_BLUR: &[u8] = include_bytes!("shaders/liquid_blur1.dxbc");
const PS_GLASS: &[u8] = include_bytes!("shaders/liquid_glass.dxbc");
// Release builds never fall back to the runtime compile (d3dcompiler_47.dll, ~100 ms): after
// editing SHADER, run `python -I scripts/build-shaders.py`.
#[cfg(not(debug_assertions))]
const _: () = assert!(PRECOMPILED && is_dxbc(VS) && is_dxbc(PS_BLUR) && is_dxbc(PS_GLASS), "stale src/ui/shaders/liquid_*: run python -I scripts/build-shaders.py");
static BLOBS: [OnceLock<Vec<u8>>; 3] = [const { OnceLock::new() }; 3];

/// Bytecode of `vs`, `blur1` or `glass` (vs_4_0 / ps_4_0, optimization level 3).
fn blob(entry: &str) -> Result<&'static [u8]> {
    let (k, pre, e, t): (usize, &'static [u8], PCSTR, PCSTR) = match entry {
        "vs" => (0, VS, s!("vs"), s!("vs_4_0")),
        "blur1" => (1, PS_BLUR, s!("blur1"), s!("ps_4_0")),
        _ => (2, PS_GLASS, s!("glass"), s!("ps_4_0")),
    };
    shader_blob(PRECOMPILED.then_some(pre), &BLOBS[k], || unsafe { compile(e, t) })
}

unsafe fn compile(entry: PCSTR, target: PCSTR) -> Result<Vec<u8>> {
    let mut code = None;
    let mut err = None;
    let r = D3DCompile(SHADER.as_ptr() as *const _, SHADER.len(), PCSTR::null(), None, None, entry, target, D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, &mut code, Some(&mut err));
    if let Err(e) = r {
        let msg = err.map(|b| String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())).into_owned()).unwrap_or_default();
        return Err(Error::new(e.code(), msg));
    }
    let code = code.ok_or_else(|| Error::from(E_FAIL))?;
    Ok(std::slice::from_raw_parts(code.GetBufferPointer() as *const u8, code.GetBufferSize()).to_vec())
}

fn some<T>(v: Option<T>) -> Result<T> {
    v.ok_or_else(|| Error::from(E_FAIL))
}

const FORMAT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;

fn up(v: u32, a: u32) -> u32 {
    v.div_ceil(a) * a
}

struct Tex {
    tex: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    rtv: ID3D11RenderTargetView,
    /// Render target of one mip level (made on first use), and that level.
    lvl: Option<(u32, ID3D11RenderTargetView)>,
    w: u32,
    h: u32,
    mips: u32,
}

impl Tex {
    /// The render target of mip `level` (level 0: the texture's own).
    unsafe fn level_rtv(&mut self, dev: &ID3D11Device, level: u32) -> Result<ID3D11RenderTargetView> {
        if level == 0 {
            return Ok(self.rtv.clone());
        }
        if let Some((l, v)) = &self.lvl {
            if *l == level {
                return Ok(v.clone());
            }
        }
        let desc = D3D11_RENDER_TARGET_VIEW_DESC {
            Format: FORMAT,
            ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_RTV { MipSlice: level } },
        };
        let mut v = None;
        dev.CreateRenderTargetView(&self.tex, Some(&desc), Some(&mut v))?;
        let v = some(v)?;
        self.lvl = Some((level, v.clone()));
        Ok(v)
    }
}

unsafe fn texture(dev: &ID3D11Device, w: u32, h: u32, mips: u32) -> Result<Tex> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: mips,
        ArraySize: 1,
        Format: FORMAT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: if mips > 1 { D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32 } else { 0 },
    };
    let mut t = None;
    dev.CreateTexture2D(&desc, None, Some(&mut t))?;
    let tex = some(t)?;
    let mut srv = None;
    dev.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
    let mut rtv = None;
    dev.CreateRenderTargetView(&tex, None, Some(&mut rtv))?;
    Ok(Tex { tex, srv: some(srv)?, rtv: some(rtv)?, lvl: None, w, h, mips })
}

/// Keep `slot` at least `w` x `h` with `mips` levels (grows in steps of 64 px, so a dock that
/// changes width every animation frame doesn't reallocate every frame).
unsafe fn ensure(dev: &ID3D11Device, slot: &mut Option<Tex>, w: u32, h: u32, mips: u32) -> Result<()> {
    if let Some(t) = slot {
        if t.w == w && t.h == h && t.mips == mips {
            return Ok(());
        }
    }
    *slot = Some(texture(dev, w, h, mips)?);
    Ok(())
}

// ---------------------------------------------------------------- engine

struct Cap {
    mon: HMONITOR,
    origin: (i32, i32),
    size: SizeInt32,
    item: GraphicsCaptureItem,
    pool: Option<Direct3D11CaptureFramePool>,
    session: Option<GraphicsCaptureSession>,
    /// The newest frame (kept until the next one: glass that moves re-renders from it). After
    /// `release` only a still copy of it is left (no capture frame, no pool).
    frame: Option<(Option<Direct3D11CaptureFrame>, ID3D11Texture2D)>,
    /// Frames since one last changed something under visible glass, and when that was. After
    /// `SLOW_QUIET` (and at least `SLOW_AFTER` such frames) the session asks for only `SLOW`
    /// frames (busy content elsewhere costs DWM a copy per frame). Time, not a frame count: each
    /// switch rebuilds the 3-buffer pool, and 8 frames at 30 fps were only a quarter second.
    misses: u32,
    last_hit: Instant,
    slow: bool,
    /// The session's first frame (a full one: it says nothing about what changes).
    fresh: bool,
    /// Desktop glass (`set_under`) saw changes lately (an animated wallpaper): the slow rate is
    /// `UNDER_FRAME` instead of `SLOW`, and when that was.
    under_busy: bool,
    under_at: Instant,
    /// Frame interval while glass here follows the screen (100 ns units): the monitor's own
    /// refresh, at most `glass_fps` (`full_interval`).
    full: i64,
}

const SLOW_AFTER: u32 = 8;
const SLOW_QUIET: Duration = Duration::from_millis(1500);
/// 4 frames per second while nothing under the glass changes (100 ns units).
const SLOW: i64 = 2_500_000;
/// Saver motion: desktop glass (widgets, `set_under`) renders at most this often for
/// changes behind it (an animated wallpaper: Wallpaper Engine). Smooth: every frame that changes
/// what it shows. A still wallpaper sends no changes, so no renders either way.
const UNDER_FRAME: Duration = Duration::from_millis(100);
/// The most a smooth glass follows the screen (Hz), whatever the monitor runs at.
const SMOOTH_HZ: u32 = 60;
/// Saver: the rate the glass followed the screen at before (wave 10), kept for measurements.
const SAVER_HZ: u32 = 30;

/// The capture interval (100 ns units) for a monitor at `hz`: smooth = its refresh, at most
/// `fps` (config `glass_fps`, 15..=60); saver = at most `SAVER_HZ` too.
fn full_interval(hz: u32, smooth: bool, fps: u32) -> i64 {
    let hz = if hz > 1 { hz } else { SMOOTH_HZ };
    let cap = fps.clamp(15, SMOOTH_HZ);
    let rate = hz.min(if smooth { cap } else { cap.min(SAVER_HZ) });
    10_000_000 / rate.max(1) as i64
}

/// The refresh rate of monitor `mon` (Hz; 0 if unknown).
fn monitor_hz(mon: HMONITOR) -> u32 {
    unsafe {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(mon, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
            return 0;
        }
        let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
        if EnumDisplaySettingsW(PCWSTR(mi.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm).as_bool() {
            dm.dmDisplayFrequency
        } else {
            0
        }
    }
}

/// Motion: true (always, in the app) = the glass follows the screen at the display's refresh
/// while what is under it changes; false = saver, the old rates (`SAVER_HZ`, desktop glass at
/// most every `UNDER_FRAME`), for `--liquid-bench`'s comparison. Measured cost of smooth: ADR-012.
static SMOOTH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Set the motion for the running engine (and later starts). Running captures restart at the
/// new rate; nothing happens if it didn't change.
#[cfg(aroot_dev)] // `--liquid-bench` only
pub fn set_motion(smooth: bool) {
    if SMOOTH.swap(smooth, std::sync::atomic::Ordering::Relaxed) == smooth {
        return;
    }
    with(|e| e.retime());
}

fn smooth() -> bool {
    SMOOTH.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether the session should run at the slow rate after a frame: `any` (a glass rendered)
/// goes back to full rate at once; else slow once `SLOW_AFTER` misses and `quiet` (since the
/// last hit) reach `SLOW_QUIET`, and slow stays slow until a hit.
fn slow_next(any: bool, slow: bool, misses: u32, quiet: Duration) -> bool {
    !any && (slow || (misses >= SLOW_AFTER && quiet >= SLOW_QUIET))
}

/// Changed rectangles that cover (nearly) the whole `w` x `h` monitor (DWM reports the full
/// monitor every frame while e.g. Windows Terminal animates a spinner): they say nothing about
/// what is under the glass, so the glass compares a fingerprint instead (`Engine::print`).
/// Overlaps count twice: a false "wide" only costs a fingerprint, never a missed change.
fn wide(dirty: &[RECT], w: i32, h: i32) -> bool {
    let area: i64 = dirty
        .iter()
        .map(|d| {
            let (x0, y0, x1, y1) = (d.left.max(0), d.top.max(0), d.right.min(w), d.bottom.min(h));
            (x1 - x0).max(0) as i64 * (y1 - y0).max(0) as i64
        })
        .sum();
    w > 0 && h > 0 && area * 10 >= w as i64 * h as i64 * 9
}

/// Most texels read back per fingerprint (4 bytes each).
const PRINT_TEXELS: u32 = 2048;

/// The mip level a glass's fingerprint reads from a `w` x `h` copy: the finest of 2..=6 (each
/// texel the average of a 4..64 px square) with at most `PRINT_TEXELS` texels, and never past
/// the last level of the texture.
fn print_level(w: u32, h: u32) -> u32 {
    let last = 31 - w.max(h).max(1).leading_zeros();
    (2..=6u32).find(|k| (w >> k) * (h >> k) <= PRINT_TEXELS).unwrap_or(6).min(last)
}

/// FNV-1a 64 over bytes (continues `h`).
fn fnv_bytes(mut h: u64, b: &[u8]) -> u64 {
    for &x in b {
        h = (h ^ x as u64).wrapping_mul(0x100_0000_01b3);
    }
    h
}

impl Cap {
    /// End the session only (rate switch, test freeze): the held frame stays usable.
    fn stop(&mut self) {
        if let Some(s) = self.session.take() {
            let _ = s.Close();
        }
    }

    /// No glass shows on this monitor any more: end the session and free the frame pool (three
    /// monitor-size buffers, ~49 MB at 2560x1600, kept for nothing while the smart dock is
    /// hidden). One still copy of the last frame stays, so glass that shows again (at a new place
    /// or size) renders from it at once, exactly as from the held frame before, until the new
    /// session's first frame.
    fn release(&mut self, dev: &ID3D11Device, ctx: &ID3D11DeviceContext) {
        self.stop();
        // Only a live frame is swapped for a still. A capture released again before its new
        // session's first frame already holds the still: it stays (taking it here dropped it, so
        // the glass came back blank and `revisit` no longer saw a released capture to restart).
        if self.live() {
            if let Some((Some(f), tex)) = self.frame.take() {
                self.frame = unsafe { still(dev, ctx, &tex) }.ok().map(|t| (None, t));
                let _ = f.Close();
            }
        }
        if let Some(p) = self.pool.take() {
            let _ = p.Close();
        }
        self.slow = false;
    }

    /// Holds a live capture frame (its pool must stay open).
    fn live(&self) -> bool {
        matches!(self.frame, Some((Some(_), _)))
    }
}

/// A copy of a capture frame's texture that doesn't belong to the frame pool.
unsafe fn still(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D) -> Result<ID3D11Texture2D> {
    let mut d = D3D11_TEXTURE2D_DESC::default();
    tex.GetDesc(&mut d);
    let desc = D3D11_TEXTURE2D_DESC {
        MipLevels: 1,
        ArraySize: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
        ..d
    };
    let mut t = None;
    dev.CreateTexture2D(&desc, None, Some(&mut t))?;
    let t = some(t)?;
    ctx.CopyResource(&t, tex);
    Ok(t)
}

impl Drop for Cap {
    fn drop(&mut self) {
        self.stop();
        if let Some((Some(f), _)) = self.frame.take() {
            let _ = f.Close();
        }
        if let Some(p) = self.pool.take() {
            let _ = p.Close();
        }
    }
}

struct Surf {
    hwnd: HWND,
    sprite: SpriteVisual,
    look: Look,
    dark: bool,
    /// Screen pixels.
    rect: (i32, i32, i32, i32),
    radius: f32,
    opacity: f32,
    mon: Option<HMONITOR>,
    surface: Option<(CompositionDrawingSurface, ICompositionDrawingSurfaceInterop, u32, u32)>,
    /// Scratch textures: the region copy + mips (the vertical blur pass writes back into its
    /// blurred level, which the glass then reads) and the horizontal pass. Freed while the glass
    /// is at opacity 0, together with `surface` and `view` (`Surf::free`): hidden menus, panels
    /// and Spotlight keep nothing on the GPU.
    src: Option<Tex>,
    tmp1: Option<Tex>,
    /// Something under it changed while its window was hidden (renders were skipped): render
    /// before it is seen again (`place`, `opacity`, or the next frame once it is visible).
    stale: bool,
    /// Render errors in a row (not device loss): logged once per run; at `FAIL_MAX` this glass
    /// stops rendering until it is placed again.
    fails: u32,
    /// The monitor-space area this glass samples (for the dirty-region test).
    need: RECT,
    /// Owned content windows excluded from capture too.
    owned_done: bool,
    owned: Vec<HWND>,
    /// Render target view of the drawing surface's texture (the same texture comes back from
    /// `BeginDraw` until the surface is resized).
    view: Option<(ID3D11Texture2D, ID3D11RenderTargetView)>,
    /// Size of the region copied last time: it only grows (until it is far too big), so glass
    /// that resizes every frame (dock magnification, a panel opening) keeps its textures.
    region: (u32, u32),
    /// Fingerprint (`Engine::print`) of what the last render sampled, when that render came
    /// from a full-monitor dirty frame; any other render clears it.
    print: Option<u64>,
    /// Desktop glass (`set_under`): it lies under other apps' windows, which the capture shows
    /// in its place. It renders at most every `UNDER_FRAME`, never while another window covers
    /// it (`covered`: the last picture stays), and its renders don't hold the capture at full rate.
    under: bool,
    covered: bool,
    /// When it last rendered, and a change it has not rendered yet (`UNDER_FRAME` not over).
    last_render: Option<Instant>,
    pending: bool,
}

impl Surf {
    /// Hidden (opacity 0): everything it holds on the GPU goes, the scratch textures and the
    /// drawing surface with its view. Made again on the next show, whose render draws it whole.
    fn free(&mut self) {
        (self.src, self.tmp1) = (None, None);
        self.view = None;
        if self.surface.take().is_some() {
            let _ = self.sprite.SetBrush(None::<&CompositionBrush>);
        }
    }
}

struct Engine {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    wdev: IDirect3DDevice,
    comp: Compositor,
    gdev: CompositionGraphicsDevice,
    vs: ID3D11VertexShader,
    ps_blur: ID3D11PixelShader,
    ps_glass: ID3D11PixelShader,
    smp: ID3D11SamplerState,
    cbuf: ID3D11Buffer,
    caps: Vec<Cap>,
    surfs: Vec<Surf>,
    /// Frame cap from config `glass_fps` (each monitor's refresh caps it too).
    fps: u32,
    /// Test mode: one frame per monitor, then no capture and no exclusion (the screen can be
    /// grabbed with the glass on it).
    freeze: bool,
    excluded: Vec<HWND>,
    failed: bool,
    /// `screenshot` runs: our windows are briefly visible to capture, frames are dropped.
    hold: bool,
    /// `record` is on: our windows stay visible to capture (new ones too) and the glass keeps
    /// the frame it had.
    recording: bool,
    /// Diagnostics (`AROOT_DEBUG=1` "liquid stats" line).
    stats: Stats,
    /// CPU-readable texture for fingerprints (grows only; a few KB).
    probe: Option<(ID3D11Texture2D, u32, u32)>,
    /// The one-shot thread timer that renders desktop glass whose change came within
    /// `UNDER_FRAME` of its last render (0 = none set).
    pend_timer: usize,
}

/// Capture frames, renders, full-monitor dirty frames and renders skipped there because the
/// fingerprint was unchanged, since the last report (`at`); a sample of dirty rects.
#[derive(Default)]
struct Stats {
    frames: u32,
    renders: u32,
    wide: u32,
    same: u32,
    at: Option<Instant>,
    dirty: String,
}

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
    /// What `start` was last called with (restarted after a game / display change).
    static PARAMS: RefCell<Option<(Compositor, u32, bool)>> = const { RefCell::new(None) };
    /// Other windows of ours to keep out of the capture (see `exclude`).
    static EXTRA: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
    /// Bumped whenever the engine (and so its device) starts or stops: the genie, which draws
    /// with this device, drops its renderer when the number it was built with is gone.
    static GENERATION: Cell<u32> = const { Cell::new(0) };
    /// The device was lost during a render (handled once the engine is no longer borrowed).
    static LOST: Cell<bool> = const { Cell::new(false) };
    /// When the app was last asked to restart after a device loss.
    static LOST_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    /// The last reason `start` failed (logged once, not on every display change).
    static START_ERR: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Render failures in a row (not device loss) before a glass stops trying until it is placed.
const FAIL_MAX: u32 = 5;

/// `app::WM_APP_LIQUID_LOST` WPARAM: restart the engine, then recover the glass hosts.
pub const LOST_RESTART: usize = 0;
/// `app::WM_APP_LIQUID_LOST` WPARAM: only recover the glass hosts (DWM glass), no restart.
pub const LOST_RECOVER: usize = 1;

fn with<R>(f: impl FnOnce(&mut Engine) -> R) -> Option<R> {
    let r = ENGINE.with(|e| match e.try_borrow_mut() {
        Ok(mut g) => g.as_mut().map(f),
        Err(_) => None,
    });
    if LOST.with(|l| l.get()) && ENGINE.with(|e| e.try_borrow_mut().is_ok()) {
        LOST.with(|l| l.set(false));
        device_lost();
    }
    r
}

/// The device is gone (driver update, GPU reset, TDR), or capture turned out unsupported. Shut
/// down cleanly, so every glass falls back to DWM's effect graph *with* its tint
/// (`backdrop::dwm_face` follows `active`) instead of a plain untinted blur, and ask the app to
/// restart the renderer and recover the glass (`app::WM_APP_LIQUID_LOST`, `LOST_RESTART`). Lost
/// again within 10 s (or unsupported): `LOST_RECOVER`, the hosts get their DWM glass and the
/// renderer stays off until the next display change, rather than a restart loop.
fn device_lost() {
    shutdown();
    let now = Instant::now();
    let restart = capture_ok() != Some(false)
        && LOST_AT.with(|t| {
            let ok = t.get().is_none_or(|p| now.duration_since(p) > Duration::from_secs(10));
            if ok {
                t.set(Some(now));
            }
            ok
        });
    if !restart {
        crate::util::log("liquid glass: lost again, DWM glass until the next display change");
    }
    let hwnd = crate::app::ctrl_hwnd();
    if !hwnd.is_invalid() {
        let wp = if restart { LOST_RESTART } else { LOST_RECOVER };
        unsafe {
            let _ = PostMessageW(Some(hwnd), crate::app::WM_APP_LIQUID_LOST, WPARAM(wp), LPARAM(0));
        }
    }
}

/// Does this Windows report changed rectangles per capture frame and take a frame-rate cap
/// (`GraphicsCaptureSession.DirtyRegionMode` / `MinUpdateInterval`, Windows 11 24H2+)? Without
/// them every frame counts as changed everywhere and our own redraw causes the next frame: an
/// uncapped render loop, so the DWM glass is used instead. None = not probed yet.
static CAPTURE_OK: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn capture_ok() -> Option<bool> {
    match CAPTURE_OK.load(std::sync::atomic::Ordering::Relaxed) {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

fn set_capture_ok(ok: bool) {
    CAPTURE_OK.store(if ok { 1 } else { 2 }, std::sync::atomic::Ordering::Relaxed);
}

/// Ask for changed rectangles and the frame-rate cap on `session` (before it starts).
fn configure(session: &GraphicsCaptureSession, interval: i64) -> Result<()> {
    session.SetDirtyRegionMode(GraphicsCaptureDirtyRegionMode::ReportOnly)?;
    session.SetMinUpdateInterval(TimeSpan { Duration: interval })
}

/// Settle `capture_ok` once per run: the settings tried on a session of the primary monitor
/// that never starts (a 1x1 pool of one buffer, closed at once). Only a missing interface counts
/// as unsupported; any other error just fails this start.
unsafe fn probe(wdev: &IDirect3DDevice, interval: i64) -> Result<()> {
    let mon = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
    let item: GraphicsCaptureItem = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?.CreateForMonitor(mon)?;
    let pool = Direct3D11CaptureFramePool::Create(wdev, DirectXPixelFormat::B8G8R8A8UIntNormalized, 1, SizeInt32 { Width: 1, Height: 1 })?;
    let r = pool.CreateCaptureSession(&item).and_then(|s| {
        let r = configure(&s, interval);
        let _ = s.Close();
        r
    });
    let _ = pool.Close();
    match r {
        Ok(()) => {
            set_capture_ok(true);
            Ok(())
        }
        Err(e) if e.code() == E_NOINTERFACE => {
            set_capture_ok(false);
            Err(Error::new(E_NOTIMPL, "capture reports no changed regions (Windows 11 before 24H2)"))
        }
        Err(e) => Err(e),
    }
}

/// The renderer's D3D11 device and its generation (None when it doesn't run). The genie draws
/// with it instead of creating a second device (one driver instance, ~90 MB less per genie);
/// both run on the UI thread and set the whole pipeline state they use on every draw.
pub fn device() -> Option<(ID3D11Device, u32)> {
    let d = ENGINE.with(|e| e.try_borrow().ok().and_then(|g| g.as_ref().filter(|e| !e.failed).map(|e| e.device.clone())));
    d.map(|d| (d, generation()))
}

/// Changes whenever the device `device` returns is replaced or dropped.
pub fn generation() -> u32 {
    GENERATION.with(|g| g.get())
}

fn bump_generation() {
    GENERATION.with(|g| g.set(g.get().wrapping_add(1)));
}

/// Is the liquid renderer running (new glass hosts attach to it)?
pub fn active() -> bool {
    ENGINE.with(|e| e.try_borrow().map(|g| g.as_ref().is_some_and(|e| !e.failed)).unwrap_or(false))
}

/// Start the renderer (`fps` = frame cap for what is behind the glass). `freeze` = test mode,
/// see `Engine::freeze`. false = not available here (old Windows, no GPU): DWM glass is used.
pub fn start(comp: &Compositor, fps: u32, freeze: bool) -> bool {
    PARAMS.with(|p| *p.borrow_mut() = Some((comp.clone(), fps, freeze)));
    if active() {
        return true;
    }
    match unsafe { Engine::new(comp, fps, freeze) } {
        Ok(mut e) => {
            for h in EXTRA.with(|x| x.borrow().clone()) {
                e.exclude(h);
            }
            ENGINE.with(|g| *g.borrow_mut() = Some(e));
            bump_generation();
            START_ERR.with(|s| s.borrow_mut().clear());
            crate::util::log("liquid glass: on");
            true
        }
        Err(e) => {
            // Once per reason: an unsupported system fails the same way on every display change.
            let msg = format!("liquid glass unavailable, DWM glass: {e:?}");
            if START_ERR.with(|s| std::mem::replace(&mut *s.borrow_mut(), msg.clone()) != msg) {
                crate::util::log(&msg);
            }
            false
        }
    }
}

/// Start again with the last parameters (after `shutdown`). Then call `recover` on the hosts.
pub fn restart() -> bool {
    shutdown();
    match PARAMS.with(|p| p.borrow().clone()) {
        Some((c, fps, freeze)) => start(&c, fps, freeze),
        None => false,
    }
}

/// Stop everything: sessions, device, exclusion (game mode, display reset, setting off).
/// The hosts' sprites lose their brush; call `GlassHost::recover` to give them one again.
pub fn shutdown() {
    let e = ENGINE.with(|g| g.try_borrow_mut().ok().and_then(|mut g| g.take()));
    if let Some(e) = e {
        bump_generation();
        e.close();
        crate::util::log("liquid glass: off");
    }
}

/// Show `sprite` (the glass host's visual) as liquid glass. false = not running: use DWM.
pub fn attach(hwnd: HWND, sprite: &SpriteVisual, look: Look, dark: bool, rect: Option<(i32, i32, i32, i32, f32)>, opacity: f32) -> bool {
    with(|e| e.attach(hwnd, sprite, look, dark, rect, opacity)).unwrap_or(false)
}

pub fn detach(hwnd: HWND) {
    with(|e| e.detach(hwnd));
}

pub fn place(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, radius: f32) {
    with(|e| {
        if let Some(i) = e.find(hwnd) {
            let s = &mut e.surfs[i];
            s.rect = (x, y, w, h);
            s.radius = radius;
            // Placed again: a glass that gave up after failed renders tries again.
            s.fails = 0;
            e.locate(i);
            e.sync_caps();
            e.render(i);
        }
    });
}

pub fn opacity(hwnd: HWND, a: f32) {
    with(|e| {
        if let Some(i) = e.find(hwnd) {
            let was = e.surfs[i].opacity;
            e.surfs[i].opacity = a;
            if (was <= 0.0) != (a <= 0.0) {
                e.sync_caps();
                if a > 0.0 {
                    e.render(i);
                } else {
                    e.surfs[i].free();
                }
            } else if a > 0.0 {
                e.revisit(i);
            }
        }
    });
}

/// The host is (maybe) on screen again without moving or fading (ShowWindow at unchanged
/// opacity, e.g. the dock coming back): its capture runs again and a stale picture is redrawn.
/// Cheap when nothing changed.
pub fn shown(hwnd: HWND) {
    with(|e| {
        if let Some(i) = e.find(hwnd) {
            e.revisit(i);
        }
    });
}

/// Mark `hwnd`'s glass as desktop glass (desktop widgets): see `Surf::under`. Call after
/// `attach` succeeded (`GlassHost` does).
pub fn set_under(hwnd: HWND, on: bool) {
    with(|e| {
        if let Some(i) = e.find(hwnd) {
            e.surfs[i].under = on;
        }
    });
}

/// Does another app's window above `hwnd` in the window order hide all of `r` (screen pixels)?
/// Only a window over the whole of it counts: a widget partly under a window still shows its
/// glass beside it (and keeps it live). Our own windows don't count (they are excluded from
/// capture), nor hidden, cloaked, minimised or click-through layered ones (overlays that draw
/// nothing). Walks the windows above `hwnd` (desktop glass lies at the bottom: the whole list),
/// only when a change reached it.
fn covered(hwnd: HWND, r: (i32, i32, i32, i32)) -> bool {
    let (x, y, w, h) = r;
    let me = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
    let mut n = 0;
    let mut cur = unsafe { GetWindow(hwnd, GW_HWNDPREV) };
    while let Ok(c) = cur {
        if c.is_invalid() || n > 4000 {
            break;
        }
        n += 1;
        cur = unsafe { GetWindow(c, GW_HWNDPREV) };
        unsafe {
            if !IsWindowVisible(c).as_bool() || IsIconic(c).as_bool() {
                continue;
            }
            let mut wr = RECT::default();
            if GetWindowRect(c, &mut wr).is_err() || wr.left > x || wr.top > y || wr.right < x + w || wr.bottom < y + h {
                continue;
            }
            let ex = GetWindowLongW(c, GWL_EXSTYLE) as u32;
            if ex & WS_EX_LAYERED.0 != 0 && ex & WS_EX_TRANSPARENT.0 != 0 {
                continue;
            }
            if crate::system::sysinfo::window_pid(c) == me || crate::system::sysinfo::is_cloaked(c) {
                continue;
            }
        }
        return true;
    }
    false
}

/// The pending-render timer fired (`Engine::pend_timer`).
unsafe extern "system" fn pend_tick(_: HWND, _: u32, id: usize, _: u32) {
    let _ = KillTimer(None, id);
    with(|e| {
        if e.pend_timer == id {
            e.pend_timer = 0;
        }
        e.flush_pending();
    });
}

/// Exclude another of our windows from capture (genie overlays: they pass over the dock).
pub fn exclude(hwnd: HWND) {
    EXTRA.with(|x| x.borrow_mut().push(hwnd));
    with(|e| e.exclude(hwnd));
}

fn on_frame(mon: isize) {
    with(|e| e.frame(mon));
}

/// `aroot --record on|off` (demo videos): while on, screen recorders see our windows and the
/// glass keeps the frame it had when recording began (it would otherwise refract itself), so
/// record over a still backdrop. Off: everything is excluded again and the glass goes live.
pub fn record(on: bool) {
    let wins = with(|e| {
        if !on && !e.recording {
            return Vec::new();
        }
        e.hold = on;
        e.recording = on;
        e.excluded.clone()
    })
    .unwrap_or_default();
    unsafe {
        for h in &wins {
            let _ = SetWindowDisplayAffinity(*h, if on { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE });
        }
        let _ = windows::Win32::Graphics::Dwm::DwmFlush();
    }
}

/// A screenshot of the monitor under the dock *with* the glass on it (other apps' screen
/// captures can't see our windows): new frames are ignored, the exclusion is lifted for two
/// DWM frames, the screen is read into `path` (PNG), then everything goes back.
pub fn screenshot(path: &std::path::Path) -> Result<()> {
    let (wins, recording) = with(|e| {
        e.hold = true;
        (e.excluded.clone(), e.recording)
    })
    .unwrap_or_default();
    if recording {
        let mon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = unsafe { GetMonitorInfoW(mon, &mut mi) };
        let r = mi.rcMonitor;
        return crate::ui::gfx::save_screen_png(r.left, r.top, r.right - r.left, r.bottom - r.top, path);
    }
    unsafe {
        for h in &wins {
            let _ = SetWindowDisplayAffinity(*h, WDA_NONE);
        }
        let _ = windows::Win32::Graphics::Dwm::DwmFlush();
        let _ = windows::Win32::Graphics::Dwm::DwmFlush();
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let r = mi.rcMonitor;
        let res = crate::ui::gfx::save_screen_png(r.left, r.top, r.right - r.left, r.bottom - r.top, path);
        for h in &wins {
            let _ = SetWindowDisplayAffinity(*h, WDA_EXCLUDEFROMCAPTURE);
        }
        let _ = windows::Win32::Graphics::Dwm::DwmFlush();
        with(|e| e.hold = false);
        res
    }
}

/// Ask for borderless capture once per process, on its own MTA thread (see `Engine::new`).
fn ask_borderless() {
    static ASKED: std::sync::Once = std::sync::Once::new();
    ASKED.call_once(|| {
        let _ = std::thread::Builder::new().name("capture-access".into()).spawn(|| unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            if let Ok(op) = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless) {
                let _ = op.join();
            }
        });
    });
}

impl Engine {
    unsafe fn new(comp: &Compositor, fps: u32, freeze: bool) -> Result<Engine> {
        if !GraphicsCaptureSession::IsSupported()? {
            return Err(Error::new(E_NOTIMPL, "capture not supported"));
        }
        // Borderless capture: allowed for desktop apps without a prompt; asked once. Never
        // waited on here: completing it can need this (STA) thread, so a wait deadlocked the
        // whole UI at start (seen once the exe got its Windows 10 manifest). A background MTA
        // thread asks; until it is answered the session may draw its border for a moment.
        ask_borderless();
        let (mut device, mut ctx) = (None, None);
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )?;
        let (device, ctx): (ID3D11Device, ID3D11DeviceContext) = (some(device)?, some(ctx)?);
        if let Ok(mt) = ctx.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let dxgi: IDXGIDevice = device.cast()?;
        let wdev: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
        let interval = 10_000_000 / fps.clamp(15, 60) as i64;
        match capture_ok() {
            Some(true) => {}
            Some(false) => return Err(Error::new(E_NOTIMPL, "capture reports no changed regions (Windows 11 before 24H2)")),
            None => probe(&wdev, interval)?,
        }
        let gdev = comp.cast::<ICompositorInterop>()?.CreateGraphicsDevice(&device)?;
        let (vsb, pbb, pgb) = (blob("vs")?, blob("blur1")?, blob("glass")?);
        let (mut vs, mut pb, mut pg) = (None, None, None);
        device.CreateVertexShader(vsb, None, Some(&mut vs))?;
        device.CreatePixelShader(pbb, None, Some(&mut pb))?;
        device.CreatePixelShader(pgb, None, Some(&mut pg))?;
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
        device.CreateSamplerState(&sd, Some(&mut smp))?;
        let cd = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of::<Cb>() as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut cbuf = None;
        device.CreateBuffer(&cd, None, Some(&mut cbuf))?;
        Ok(Engine {
            device,
            ctx,
            wdev,
            comp: comp.clone(),
            gdev,
            vs: some(vs)?,
            ps_blur: some(pb)?,
            ps_glass: some(pg)?,
            smp: some(smp)?,
            cbuf: some(cbuf)?,
            caps: Vec::new(),
            surfs: Vec::new(),
            fps,
            freeze,
            excluded: Vec::new(),
            failed: false,
            hold: false,
            recording: false,
            stats: Stats::default(),
            probe: None,
            pend_timer: 0,
        })
    }

    fn close(mut self) {
        if self.pend_timer != 0 {
            unsafe {
                let _ = KillTimer(None, self.pend_timer);
            }
        }
        for s in &self.surfs {
            let _ = s.sprite.SetBrush(None::<&CompositionBrush>);
        }
        self.surfs.clear();
        self.caps.clear();
        for h in self.excluded.drain(..) {
            unsafe {
                let _ = SetWindowDisplayAffinity(h, WDA_NONE);
            }
        }
        unsafe {
            self.ctx.ClearState();
            self.ctx.Flush();
        }
    }

    fn find(&self, hwnd: HWND) -> Option<usize> {
        self.surfs.iter().position(|s| s.hwnd == hwnd)
    }

    fn attach(&mut self, hwnd: HWND, sprite: &SpriteVisual, look: Look, dark: bool, rect: Option<(i32, i32, i32, i32, f32)>, opacity: f32) -> bool {
        if self.failed {
            return false;
        }
        let i = match self.find(hwnd) {
            Some(i) => {
                let s = &mut self.surfs[i];
                s.look = look;
                s.dark = dark;
                if s.sprite != *sprite {
                    s.sprite = sprite.clone();
                }
                i
            }
            None => {
                self.surfs.push(Surf {
                    hwnd,
                    sprite: sprite.clone(),
                    look,
                    dark,
                    rect: (0, 0, 0, 0),
                    radius: 0.0,
                    opacity,
                    mon: None,
                    surface: None,
                    src: None,
                    tmp1: None,
                    stale: false,
                    fails: 0,
                    need: RECT::default(),
                    owned_done: false,
                    owned: Vec::new(),
                    view: None,
                    region: (0, 0),
                    print: None,
                    under: false,
                    covered: false,
                    last_render: None,
                    pending: false,
                });
                self.exclude(hwnd);
                self.surfs.len() - 1
            }
        };
        // The brush is (re)set: the sprite may be new (host rebuilt) or show DWM's brush.
        if let Some((surface, ..)) = &self.surfs[i].surface {
            if let Ok(b) = self.brush(surface) {
                let _ = self.surfs[i].sprite.SetBrush(&b);
            }
        } else {
            // Nothing drawn yet: show nothing rather than the old DWM face.
            let _ = self.surfs[i].sprite.SetBrush(None::<&CompositionBrush>);
        }
        if let Some((x, y, w, h, r)) = rect {
            let s = &mut self.surfs[i];
            s.rect = (x, y, w, h);
            s.radius = r;
            s.opacity = opacity;
            s.fails = 0;
            self.locate(i);
        }
        self.sync_caps();
        self.render(i);
        // The device can be lost in that very render: then DWM glass for this host.
        !self.failed
    }

    fn detach(&mut self, hwnd: HWND) {
        if let Some(i) = self.find(hwnd) {
            self.surfs.remove(i);
            self.sync_caps();
        }
    }

    fn brush(&self, surface: &CompositionDrawingSurface) -> Result<CompositionSurfaceBrush> {
        let b = self.comp.CreateSurfaceBrushWithSurface(surface)?;
        b.SetStretch(CompositionStretch::None)?;
        b.SetHorizontalAlignmentRatio(0.0)?;
        b.SetVerticalAlignmentRatio(0.0)?;
        Ok(b)
    }

    fn exclude(&mut self, hwnd: HWND) {
        if self.freeze || hwnd.is_invalid() || self.excluded.contains(&hwnd) {
            return;
        }
        if self.recording {
            // Excluded when the recording ends.
            self.excluded.push(hwnd);
            return;
        }
        if unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) }.is_ok() {
            self.excluded.push(hwnd);
        } else {
            crate::util::log(&format!("liquid glass: can't exclude window {:?} from capture", hwnd.0));
        }
    }

    /// Content windows owned by a glass host sit on the glass: exclude them too (they are
    /// created after the host, so this runs until one is found).
    fn exclude_owned(&mut self, i: usize) {
        if self.surfs[i].owned_done || self.freeze {
            return;
        }
        let host = self.surfs[i].hwnd;
        let mut found: Vec<HWND> = Vec::new();
        unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
            let v = &mut *(l.0 as *mut (HWND, Vec<HWND>));
            if GetWindow(h, GW_OWNER).ok() == Some(v.0) {
                v.1.push(h);
            }
            TRUE
        }
        let mut st = (host, Vec::new());
        unsafe {
            let _ = EnumThreadWindows(GetCurrentThreadId(), Some(each), LPARAM(&mut st as *mut _ as isize));
        }
        found.append(&mut st.1);
        if !found.is_empty() {
            self.surfs[i].owned_done = true;
            self.surfs[i].owned = found.clone();
        }
        for h in found {
            self.exclude(h);
        }
    }

    /// Which monitor a surface is on (starts that monitor's capture if needed).
    fn locate(&mut self, i: usize) {
        let (x, y, w, h) = self.surfs[i].rect;
        if w <= 1 || h <= 1 {
            return;
        }
        let r = RECT { left: x, top: y, right: x + w, bottom: y + h };
        let mon = unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST) };
        if self.surfs[i].mon != Some(mon) {
            self.surfs[i].mon = Some(mon);
            self.sync_caps();
        }
    }

    fn cap_index(&self, mon: HMONITOR) -> Option<usize> {
        self.caps.iter().position(|c| c.mon == mon)
    }

    /// A visible glass whose monitor's capture was released while it was hidden (see `frame`)
    /// gets it back; one that missed renders meanwhile is drawn now (never the old picture).
    fn revisit(&mut self, i: usize) {
        let s = &self.surfs[i];
        if s.opacity <= 0.0 {
            return;
        }
        if !self.freeze && unsafe { IsWindowVisible(s.hwnd).as_bool() } {
            // Released = it had frames and has no session now (a capture that never started is
            // not retried on every fade frame).
            let released = s.mon.and_then(|m| self.cap_index(m)).is_some_and(|ci| self.caps[ci].session.is_none() && self.caps[ci].frame.is_some());
            if released {
                self.sync_caps();
            }
        }
        if self.surfs[i].stale {
            self.render(i);
        }
    }

    /// Capture runs only on monitors where some glass is visible.
    fn sync_caps(&mut self) {
        let mut wanted: Vec<HMONITOR> = Vec::new();
        // Desktop glass last: its cover test walks the window list, needed only where no other
        // glass already wants the monitor.
        for under in [false, true] {
            for s in self.surfs.iter_mut().filter(|s| s.under == under) {
                let Some(m) = s.mon else { continue };
                if s.opacity <= 0.0 || wanted.contains(&m) {
                    continue;
                }
                // A hidden host (the menu bar without its glass) needs no capture.
                let mut shown = self.freeze || unsafe { IsWindowVisible(s.hwnd).as_bool() };
                // Desktop glass under an app's window (a maximised one, full screen): neither.
                if shown && under && !self.freeze {
                    s.covered = covered(s.hwnd, s.rect);
                    shown = !s.covered;
                }
                if shown {
                    wanted.push(m);
                }
            }
        }
        // A capture nobody looks at gives back its session and frame pool (`Cap::release`);
        // one for a monitor without any glass (or with no glass attached at all) goes whole.
        if !self.freeze || self.surfs.is_empty() {
            let (dev, ctx) = (self.device.clone(), self.ctx.clone());
            let surfs = &self.surfs;
            self.caps.retain(|c| surfs.iter().any(|s| s.mon == Some(c.mon)));
            for c in &mut self.caps {
                if !wanted.contains(&c.mon) && (c.session.is_some() || c.pool.is_some()) {
                    c.release(&dev, &ctx);
                }
            }
        }
        for m in wanted {
            if self.failed {
                break;
            }
            let ci = match self.cap_index(m) {
                Some(ci) => ci,
                None => match unsafe { self.new_cap(m) } {
                    Ok(c) => {
                        self.caps.push(c);
                        self.caps.len() - 1
                    }
                    Err(e) => {
                        crate::util::log(&format!("liquid glass: capture failed: {e:?}"));
                        continue;
                    }
                },
            };
            let c = &self.caps[ci];
            if c.session.is_none() && !(self.freeze && c.frame.is_some()) {
                if let Err(e) = self.start_cap(ci) {
                    crate::util::log(&format!("liquid glass: capture start failed: {e:?}"));
                }
            }
        }
    }

    /// The motion changed: every running capture restarts at its new rate.
    #[cfg(aroot_dev)]
    fn retime(&mut self) {
        let smooth = smooth();
        for ci in 0..self.caps.len() {
            let c = &mut self.caps[ci];
            c.full = full_interval(monitor_hz(c.mon), smooth, self.fps);
            if c.session.is_some() && !self.freeze {
                c.stop();
                if let Err(e) = self.start_cap(ci) {
                    crate::util::log(&format!("liquid glass: capture restart failed: {e:?}"));
                }
            }
        }
    }

    unsafe fn new_cap(&self, mon: HMONITOR) -> Result<Cap> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = interop.CreateForMonitor(mon)?;
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        Ok(Cap {
            mon,
            origin: (mi.rcMonitor.left, mi.rcMonitor.top),
            size: item.Size()?,
            item,
            pool: None,
            session: None,
            frame: None,
            misses: 0,
            last_hit: Instant::now(),
            slow: false,
            fresh: false,
            under_busy: false,
            under_at: Instant::now(),
            full: full_interval(monitor_hz(mon), smooth(), self.fps),
        })
    }

    fn start_cap(&mut self, ci: usize) -> Result<()> {
        let c = &mut self.caps[ci];
        // The rate is fixed per session (changing it on a running session has no effect).
        let interval = match (c.slow, c.under_busy) {
            (true, false) => SLOW,
            (true, true) => (UNDER_FRAME.as_micros() as i64 * 10).max(c.full),
            _ => c.full,
        };
        c.size = c.item.Size()?;
        // A new pool each time (the old one may still hold the last frame, which stays valid).
        let pool = Direct3D11CaptureFramePool::Create(&self.wdev, DirectXPixelFormat::B8G8R8A8UIntNormalized, 3, c.size)?;
        let key = c.mon.0 as isize;
        pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            on_frame(key);
            Ok(())
        }))?;
        let session = match pool.CreateCaptureSession(&c.item) {
            Ok(s) => s,
            Err(e) => {
                let _ = pool.Close();
                return Err(e);
            }
        };
        let _ = session.SetIsCursorCaptureEnabled(false);
        let _ = session.SetIsBorderRequired(false);
        // Windows 11 24H2+: changed rectangles per frame, and a frame-rate cap (`capture_ok`).
        if let Err(e) = configure(&session, interval).and_then(|_| session.StartCapture()) {
            let _ = session.Close();
            let _ = pool.Close();
            if e.code() == E_NOINTERFACE {
                // Not on this system after all: DWM glass (handled once the engine is free).
                set_capture_ok(false);
                self.failed = true;
                LOST.with(|l| l.set(true));
            }
            return Err(e);
        }
        if crate::util::debug() {
            crate::util::log(&format!("liquid: capture started, interval {} us", interval / 10));
        }
        c.misses = 0;
        c.last_hit = Instant::now();
        c.fresh = true;
        if let Some(old) = c.pool.replace(pool) {
            // Its frame (if we hold one) stays usable until replaced.
            if !c.live() {
                let _ = old.Close();
            }
        }
        c.session = Some(session);
        Ok(())
    }

    fn frame(&mut self, mon: isize) {
        let Some(ci) = self.caps.iter().position(|c| c.mon.0 as isize == mon) else { return };
        let Some(pool) = self.caps[ci].pool.clone() else { return };
        if self.hold {
            // These frames may show our own glass (see `screenshot`).
            while let Ok(f) = pool.TryGetNextFrame() {
                let _ = f.Close();
            }
            return;
        }
        // Newest frame; union of the changed rectangles of all frames taken.
        let mut latest: Option<Direct3D11CaptureFrame> = None;
        let mut dirty: Vec<RECT> = Vec::new();
        let mut full = false;
        while let Ok(f) = pool.TryGetNextFrame() {
            match f.DirtyRegions() {
                Ok(v) if v.Size().unwrap_or(0) > 0 => {
                    for k in 0..v.Size().unwrap_or(0) {
                        if let Ok(r) = v.GetAt(k) {
                            dirty.push(RECT { left: r.X, top: r.Y, right: r.X + r.Width, bottom: r.Y + r.Height });
                        }
                    }
                }
                _ => full = true,
            }
            if let Some(old) = latest.replace(f) {
                let _ = old.Close();
            }
        }
        let Some(f) = latest else { return };
        let tex: Result<ID3D11Texture2D> = f.Surface().and_then(|s| s.cast::<IDirect3DDxgiInterfaceAccess>()).and_then(|a| unsafe { a.GetInterface() });
        let Ok(tex) = tex else {
            let _ = f.Close();
            return;
        };
        // Changes that lie entirely inside one of our own windows are our own redraws (DWM
        // reports them although those windows are not in the frame): re-rendering on them would
        // loop forever.
        let (ox, oy) = self.caps[ci].origin;
        let own: Vec<RECT> = self
            .surfs
            .iter()
            .filter(|s| s.opacity > 0.0)
            .flat_map(|s| std::iter::once(&s.hwnd).chain(s.owned.iter()))
            .filter(|h| unsafe { IsWindowVisible(**h).as_bool() })
            .filter_map(|h| {
                let mut r = RECT::default();
                unsafe { GetWindowRect(*h, &mut r) }.ok().map(|_| RECT { left: r.left - ox, top: r.top - oy, right: r.right - ox, bottom: r.bottom - oy })
            })
            .collect();
        if crate::util::debug() {
            self.stats.dirty = format!("{:?} own {:?}", dirty.iter().take(3).map(|d| (d.left, d.top, d.right, d.bottom)).collect::<Vec<_>>(), own.iter().map(|d| (d.left, d.top, d.right, d.bottom)).collect::<Vec<_>>());
        }
        dirty.retain(|d| !own.iter().any(|o| d.left >= o.left && d.top >= o.top && d.right <= o.right && d.bottom <= o.bottom));
        // No rectangles, or (nearly) the whole monitor: the glass compares fingerprints.
        let size = self.caps[ci].size;
        let wide = full || wide(&dirty, size.Width, size.Height);
        // Plates over translucent title bars read them again where the screen changed.
        if WATCHING.load(std::sync::atomic::Ordering::SeqCst) > 0 {
            let screen: Vec<RECT> = dirty.iter().map(|d| RECT { left: d.left + ox, top: d.top + oy, right: d.right + ox, bottom: d.bottom + oy }).collect();
            tell_watchers(&RECT { left: ox, top: oy, right: ox + size.Width, bottom: oy + size.Height }, &screen, full);
        }
        self.stats.frames += 1;
        self.stats.wide += wide as u32;
        let now = std::time::Instant::now();
        match self.stats.at {
            Some(t) if now.duration_since(t).as_secs() >= 5 && crate::util::debug() => {
                let s = &self.stats;
                crate::util::log(&format!("liquid stats: {} frames ({} full-screen dirty), {} renders, {} unchanged skipped in 5 s; last dirty {}", s.frames, s.wide, s.renders, s.same, s.dirty));
                self.stats = Stats { at: Some(now), ..Stats::default() };
            }
            None => self.stats.at = Some(now),
            _ => {}
        }
        // The first live frame (none held, or only the still of a released capture).
        let first = !self.caps[ci].live();
        if let Some((Some(old), _)) = self.caps[ci].frame.replace((Some(f.clone()), tex)) {
            let _ = old.Close();
        }
        // Resolution changed: a pool of the new size from the next frame on.
        if let Ok(sz) = f.ContentSize() {
            let c = &mut self.caps[ci];
            if sz != c.size {
                c.size = sz;
                let _ = pool.Recreate(&self.wdev, DirectXPixelFormat::B8G8R8A8UIntNormalized, 3, sz);
            }
        }
        if self.freeze {
            self.caps[ci].stop();
        }
        let mon = self.caps[ci].mon;
        let smooth = smooth() || self.freeze;
        let mut any = false;
        let mut under_hit = false;
        let mut visible = false;
        for i in 0..self.surfs.len() {
            let s = &self.surfs[i];
            if s.mon != Some(mon) || s.opacity <= 0.0 {
                continue;
            }
            let must = s.stale || first || s.surface.is_none();
            let hit = must || wide || dirty.iter().any(|d| d.left < s.need.right && d.right > s.need.left && d.top < s.need.bottom && d.bottom > s.need.top);
            // Desktop glass: a change near it may be a window over it (the capture shows that
            // window, not the wallpaper): looked at only then. Covered = not seen, no render, and
            // it holds no capture; the next change there (the window leaving) looks again.
            if s.under && !self.freeze && (hit || s.covered) && unsafe { IsWindowVisible(s.hwnd).as_bool() } {
                let cov = covered(s.hwnd, s.rect);
                self.surfs[i].covered = cov;
                if cov {
                    continue;
                }
            }
            let s = &self.surfs[i];
            // A hidden window (menus, the panel and the preview hide at a small opacity) needs no
            // render and must not hold the capture at full rate: only marked, and rendered before
            // it is seen again.
            if !self.freeze && unsafe { !IsWindowVisible(s.hwnd).as_bool() } {
                if hit {
                    self.surfs[i].stale = true;
                }
                continue;
            }
            visible = true;
            if !hit {
                continue;
            }
            // Saver: desktop glass at most every `UNDER_FRAME`, and it doesn't hold the capture at
            // full rate (an animated wallpaper would keep it there for good). Smooth: like any
            // glass, every frame that changes what it shows, at the monitor's refresh.
            let under = s.under && !smooth;
            if under && !must {
                if let Some(wait) = s.last_render.map(|t| UNDER_FRAME.saturating_sub(t.elapsed())).filter(|w| !w.is_zero()) {
                    under_hit = true;
                    self.surfs[i].pending = true;
                    self.schedule(wait);
                    continue;
                }
            }
            // Wide dirty: render only when the pixels this glass samples changed. A skip counts
            // as a miss below, so the slow rate still comes.
            let print = if wide && !self.freeze { unsafe { self.print(ci, i) } } else { None };
            if !must && print.is_some() && print == self.surfs[i].print {
                self.stats.same += 1;
                continue;
            }
            if under {
                under_hit = true;
            } else {
                any = true;
            }
            self.render(i);
            if self.surfs[i].fails == 0 {
                self.surfs[i].print = print;
            }
        }
        if !visible && !self.freeze {
            // Every glass here was hidden with ShowWindow at its opacity (the smart dock): the
            // session and pool go like for opacity 0. `place`, `opacity` or `shown` bring them back.
            self.sync_caps();
            return;
        }
        // Throttle while the changes are elsewhere; full rate again on the first one that
        // reaches some glass.
        let c = &mut self.caps[ci];
        if std::mem::take(&mut c.fresh) {
            return;
        }
        if any {
            c.misses = 0;
            c.last_hit = now;
        } else {
            c.misses = c.misses.saturating_add(1);
        }
        if under_hit {
            c.under_at = now;
        }
        // Desktop glass sees changes (or stopped seeing them for a while): the slow rate it needs.
        let busy = now.duration_since(c.under_at) < SLOW_QUIET;
        // Once slow, slow until a change reaches glass (a new session resets `last_hit`).
        let slow = slow_next(any, c.slow, c.misses, now.duration_since(c.last_hit));
        if (slow != c.slow || (slow && busy != c.under_busy)) && !self.freeze && c.session.is_some() {
            // A new session at the other rate (its first frame is a full one).
            c.slow = slow;
            c.under_busy = busy;
            c.stop();
            if let Err(e) = self.start_cap(ci) {
                crate::util::log(&format!("liquid glass: capture restart failed: {e:?}"));
            }
        }
    }

    /// Render the pending desktop glass in `wait` (one thread timer; one already set stays).
    fn schedule(&mut self, wait: Duration) {
        if self.pend_timer == 0 {
            self.pend_timer = unsafe { SetTimer(None, 0, (wait.as_millis() as u32).max(1), Some(pend_tick)) };
        }
    }

    /// Desktop glass with a change not rendered yet: rendered now if still seen and not covered.
    fn flush_pending(&mut self) {
        for i in 0..self.surfs.len() {
            let s = &self.surfs[i];
            if !s.pending || s.opacity <= 0.0 {
                continue;
            }
            if let Some(wait) = s.last_render.map(|t| UNDER_FRAME.saturating_sub(t.elapsed())).filter(|w| !w.is_zero()) {
                self.schedule(wait);
                continue;
            }
            let (hwnd, rect) = (s.hwnd, s.rect);
            self.surfs[i].pending = false;
            if unsafe { !IsWindowVisible(hwnd).as_bool() } || covered(hwnd, rect) {
                continue;
            }
            self.render(i);
        }
    }

    fn render(&mut self, i: usize) {
        if self.failed || self.surfs[i].opacity <= 0.0 || self.surfs[i].fails >= FAIL_MAX {
            return;
        }
        self.stats.renders += 1;
        // Whatever this render samples, the stored fingerprint no longer describes it.
        self.surfs[i].print = None;
        match crate::ui::motion::prof_phase(crate::ui::motion::PH_LIQUID, || unsafe { self.render_inner(i) }) {
            Ok(()) => {
                let s = &mut self.surfs[i];
                s.last_render = Some(Instant::now());
                s.pending = false;
                if s.fails > 0 {
                    crate::util::log(&format!("liquid glass: render works again after {} failures", s.fails));
                    s.fails = 0;
                }
            }
            Err(e) => {
                let lost = e.code() == DXGI_ERROR_DEVICE_REMOVED || e.code() == DXGI_ERROR_DEVICE_RESET || unsafe { self.device.GetDeviceRemovedReason() }.is_err();
                if lost {
                    // Shut down as soon as the engine is free (`with` → `device_lost`).
                    crate::util::log(&format!("liquid glass: device lost: {e:?}"));
                    self.failed = true;
                    LOST.with(|l| l.set(true));
                    return;
                }
                // Logged once per run of failures, not every frame.
                let s = &mut self.surfs[i];
                s.fails += 1;
                if s.fails == 1 {
                    crate::util::log(&format!("liquid glass: render failed: {e:?}"));
                }
                if s.fails == FAIL_MAX {
                    crate::util::log(&format!("liquid glass: {FAIL_MAX} renders in a row failed, this glass waits until it is placed again"));
                }
            }
        }
    }

    /// Fingerprint of the pixels glass `i` samples in the held frame of capture `ci`: its `need`
    /// area (kept inside the frame) copied into its own `src`, mipmapped, and mip `print_level`
    /// (at most `PRINT_TEXELS` texels, each the average of a 4..64 px square) read back and
    /// hashed with that area. A partial last row/column of squares is left out. `None` when it
    /// can't be taken (no `src` yet, area off screen, readback failed): the caller renders.
    /// The read waits for the GPU's copy (a few KB); only used for full-monitor dirty frames.
    unsafe fn print(&mut self, ci: usize, i: usize) -> Option<u64> {
        let (_, ftex) = self.caps[ci].frame.clone()?;
        let mut fd = D3D11_TEXTURE2D_DESC::default();
        ftex.GetDesc(&mut fd);
        let size = self.caps[ci].size;
        let (mw, mh) = ((size.Width.max(1) as u32).min(fd.Width) as i32, (size.Height.max(1) as u32).min(fd.Height) as i32);
        let n = self.surfs[i].need;
        let (x0, y0, x1, y1) = (n.left.max(0), n.top.max(0), n.right.min(mw), n.bottom.min(mh));
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let (bw, bh) = ((x1 - x0) as u32, (y1 - y0) as u32);
        let src = self.surfs[i].src.as_ref()?;
        let k = print_level(src.w, src.h);
        let (pw, ph) = (bw >> k, bh >> k);
        if src.mips <= k || bw > src.w || bh > src.h || pw == 0 || ph == 0 {
            return None;
        }
        if !matches!(self.probe, Some((_, w, h)) if w >= pw && h >= ph) {
            let (w, h) = self.probe.as_ref().map_or((pw, ph), |p| (p.1.max(pw), p.2.max(ph)));
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: FORMAT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut t = None;
            self.device.CreateTexture2D(&desc, None, Some(&mut t)).ok()?;
            self.probe = Some((t?, w, h));
        }
        let probe = &self.probe.as_ref()?.0;
        let ctx = &self.ctx;
        let bx = D3D11_BOX { left: x0 as u32, top: y0 as u32, front: 0, right: x1 as u32, bottom: y1 as u32, back: 1 };
        ctx.CopySubresourceRegion(&src.tex, 0, 0, 0, 0, &ftex, 0, Some(&bx));
        ctx.GenerateMips(&src.srv);
        let pb = D3D11_BOX { left: 0, top: 0, front: 0, right: pw, bottom: ph, back: 1 };
        ctx.CopySubresourceRegion(probe, 0, 0, 0, 0, &src.tex, k, Some(&pb));
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(probe, 0, D3D11_MAP_READ, 0, Some(&mut m)).ok()?;
        let mut h = 0xcbf2_9ce4_8422_2325;
        for v in [x0, y0, x1, y1] {
            h = fnv_bytes(h, &v.to_le_bytes());
        }
        for y in 0..ph as usize {
            let row = std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), pw as usize * 4);
            h = fnv_bytes(h, row);
        }
        ctx.Unmap(probe, 0);
        Some(h)
    }

    unsafe fn render_inner(&mut self, i: usize) -> Result<()> {
        let (x, y, w, h) = self.surfs[i].rect;
        if w < 2 || h < 2 {
            return Ok(());
        }
        let Some(mon) = self.surfs[i].mon else { return Ok(()) };
        let Some(ci) = self.cap_index(mon) else { return Ok(()) };
        let Some((_, ftex)) = self.caps[ci].frame.clone() else { return Ok(()) };
        self.exclude_owned(i);
        let (w, h) = (w as u32, h as u32);
        // The copy stays inside the frame's own texture: right after a resolution change the
        // held frame still comes from the old pool, while `size` already has the new content size.
        let mut fd = D3D11_TEXTURE2D_DESC::default();
        ftex.GetDesc(&mut fd);
        let (mw, mh) = ((self.caps[ci].size.Width.max(1) as u32).min(fd.Width).max(1), (self.caps[ci].size.Height.max(1) as u32).min(fd.Height).max(1));
        let (mx, my) = (x - self.caps[ci].origin.0, y - self.caps[ci].origin.1);
        let s = GetDpiForWindow(self.surfs[i].hwnd).max(96) as f32 / 96.0;
        let Plan { mut cb, level, margin } = plan(self.surfs[i].look, self.surfs[i].dark, w, h, self.surfs[i].radius, s);

        // Region to copy: the glass plus the margin it samples, padded to a multiple of 64
        // and kept inside the monitor (every texel of the copy is real screen content).
        let (nx0, ny0) = (mx - margin, my - margin);
        let (nw, nh) = (w + 2 * margin as u32, h + 2 * margin as u32);
        let keep = |last: u32, need: u32| if last >= need && last <= need + need / 2 + 128 { last } else { up(need, 64) };
        let (lw0, lh0) = self.surfs[i].region;
        let cw = keep(lw0, nw).min(mw);
        let ch = keep(lh0, nh).min(mh);
        self.surfs[i].region = (cw, ch);
        // Any extra room goes evenly to both sides.
        let ox = (nx0 - (cw as i32 - nw as i32) / 2).clamp(0, (mw - cw) as i32);
        let oy = (ny0 - (ch as i32 - nh as i32) / 2).clamp(0, (mh - ch) as i32);
        self.surfs[i].need = RECT { left: nx0, top: ny0, right: nx0 + nw as i32, bottom: ny0 + nh as i32 };

        let dev = self.device.clone();
        let ctx = self.ctx.clone();
        let surf = &mut self.surfs[i];
        // Mips down to the fingerprint's and the adaptive average's level too (under 0.4% more memory).
        let mips = mip_count(level, cw, ch);
        // Error context, formatted only when something failed.
        fn at(what: &str) -> impl Fn(Error) -> Error + '_ {
            move |e: Error| Error::new(e.code(), format!("{what}: {}", e.message()))
        }
        ensure(&dev, &mut surf.src, cw, ch, mips).map_err(|e| Error::new(e.code(), format!("src {cw}x{ch} mips {mips}: {}", e.message())))?;
        let (lw, lh) = ((cw >> level).max(1), (ch >> level).max(1));
        ensure(&dev, &mut surf.tmp1, lw, lh, 1).map_err(at("tmp1"))?;
        // The blurred result goes back into the copy's own mip `level` (exactly lw x lh, same
        // filter and clamp as a separate texture would have): no second scratch texture.
        let out = some(surf.src.as_mut())?.level_rtv(&dev, level).map_err(at("level view"))?;
        let (src, t1) = (some(surf.src.as_ref())?, some(surf.tmp1.as_ref())?);
        let bx = D3D11_BOX { left: ox as u32, top: oy as u32, front: 0, right: ox as u32 + cw, bottom: oy as u32 + ch, back: 1 };
        ctx.CopySubresourceRegion(&src.tex, 0, 0, 0, 0, &ftex, 0, Some(&bx));
        // Every level: the blur reads mip `level`, the adaptive legibility a coarse average.
        ctx.GenerateMips(&src.srv);

        cb.src = [(mx - ox) as f32, (my - oy) as f32, 1.0 / cw as f32, 1.0 / ch as f32];
        cb.blur[0] = 1.0 / lw as f32;

        // The genie draws with this device too and leaves its own rasterizer state: default here.
        ctx.RSSetState(None);
        ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.IASetInputLayout(None);
        ctx.VSSetShader(&self.vs, None);
        ctx.PSSetSamplers(0, Some(&[Some(self.smp.clone())]));
        ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
        ctx.OMSetBlendState(None, None, 0xffff_ffff);
        let upload = |cb: &Cb| -> Result<()> {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&self.cbuf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
            std::ptr::copy_nonoverlapping(cb as *const Cb, m.pData as *mut Cb, 1);
            ctx.Unmap(&self.cbuf, 0);
            Ok(())
        };
        let pass = |rtv: &ID3D11RenderTargetView, srv: &ID3D11ShaderResourceView, ps: &ID3D11PixelShader, vp: D3D11_VIEWPORT| {
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.RSSetViewports(Some(&[vp]));
            ctx.PSSetShader(ps, None);
            ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);
        };
        let full = |w: u32, h: u32| D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: w as f32, Height: h as f32, MinDepth: 0.0, MaxDepth: 1.0 };
        // Separable Gaussian at mip `level`: horizontal into tmp1, vertical back into that level.
        upload(&cb)?;
        pass(&t1.rtv, &src.srv, &self.ps_blur, full(lw, lh));
        cb.blur = [0.0, 1.0 / lh as f32, cb.blur[2], 0.0];
        upload(&cb)?;
        pass(&out, &t1.srv, &self.ps_blur, full(lw, lh));

        // The glass into the host's drawing surface (grown in 64 px steps).
        let grow = match &surf.surface {
            Some((_, _, sw, sh)) => w > *sw || h > *sh,
            None => true,
        };
        if grow {
            let (sw, sh) = (up(w, 64), up(h, 64));
            match &mut surf.surface {
                Some((_, interop, cw_, ch_)) => {
                    interop.Resize(SIZE { cx: sw as i32, cy: sh as i32 }).map_err(at("resize"))?;
                    *cw_ = sw;
                    *ch_ = sh;
                }
                None => {
                    let ds = self
                        .gdev
                        .CreateDrawingSurface(windows::Foundation::Size { Width: sw as f32, Height: sh as f32 }, DirectXPixelFormat::B8G8R8A8UIntNormalized, DirectXAlphaMode::Premultiplied)
                        .map_err(at("drawing surface"))?;
                    let interop: ICompositionDrawingSurfaceInterop = ds.cast()?;
                    let b = {
                        let b = self.comp.CreateSurfaceBrushWithSurface(&ds)?;
                        b.SetStretch(CompositionStretch::None)?;
                        b.SetHorizontalAlignmentRatio(0.0)?;
                        b.SetVerticalAlignmentRatio(0.0)?;
                        b
                    };
                    surf.sprite.SetBrush(&b)?;
                    surf.surface = Some((ds, interop, sw, sh));
                }
            }
        }
        let Some((_, interop, ..)) = &surf.surface else { return Ok(()) };
        let mut off = POINT::default();
        let upd = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        // A new or resized surface has no content yet: the first draw must cover all of it.
        let dst: ID3D11Texture2D = interop.BeginDraw(if grow { None } else { Some(&upd) }, &mut off).map_err(at("begin draw"))?;
        let cached = surf.view.as_ref().filter(|(t, _)| *t == dst).map(|(_, v)| v.clone());
        let rtv = match cached {
            Some(v) => Some(v),
            None => {
                let mut v = None;
                match dev.CreateRenderTargetView(&dst, None, Some(&mut v)) {
                    Ok(()) => {
                        if let Some(v) = &v {
                            surf.view = Some((dst.clone(), v.clone()));
                        }
                        v
                    }
                    Err(e) => {
                        crate::util::log(&format!("liquid glass: surface view: {e:?}"));
                        None
                    }
                }
            }
        };
        if let Some(rtv) = rtv {
            cb.dst = [off.x as f32, off.y as f32, w as f32, h as f32];
            cb.blur[3] = level as f32;
            if let Err(e) = upload(&cb) {
                // Never leave the surface open: a graphics device draws one surface at a time,
                // so every later BeginDraw (of any glass) would fail.
                let _ = interop.EndDraw();
                return Err(e);
            }
            pass(&rtv, &src.srv, &self.ps_glass, D3D11_VIEWPORT { TopLeftX: off.x as f32, TopLeftY: off.y as f32, Width: w as f32, Height: h as f32, MinDepth: 0.0, MaxDepth: 1.0 });
        }
        interop.EndDraw().map_err(at("end draw"))?;
        surf.stale = false;
        Ok(())
    }
}

// ---------------------------------------------------------------- watched screen areas

/// The shortest gap between two re-reads one watcher is asked for (ms): at most 15 a second.
pub const WATCH_GAP_MS: u32 = 67;

/// One watcher's rate limit: the first change is posted at once, changes while it works are
/// remembered and taken by its own timer (`tick`), so the last change is never lost and it is
/// asked at most once per `WATCH_GAP_MS`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gate {
    armed: bool,
    pending: bool,
}

impl Default for Gate {
    fn default() -> Self {
        Gate { armed: true, pending: false }
    }
}

impl Gate {
    /// A change under the watched area: true = post now (the watcher then starts its timer).
    pub fn hit(&mut self) -> bool {
        if self.armed {
            self.armed = false;
            true
        } else {
            self.pending = true;
            false
        }
    }

    /// The watcher's timer ran out: true = something changed meanwhile, read again now (and
    /// time again); false = quiet, the next change posts at once.
    pub fn tick(&mut self) -> bool {
        if self.pending {
            self.pending = false;
            true
        } else {
            self.armed = true;
            false
        }
    }
}

/// Does any of `dirty` touch `r` (both screen px)?
pub fn touches(dirty: &[RECT], r: &RECT) -> bool {
    dirty.iter().any(|d| d.left < r.right && d.right > r.left && d.top < r.bottom && d.bottom > r.top)
}

struct Watch {
    hwnd: isize,
    msg: u32,
    rect: RECT,
    gate: Gate,
}

static WATCHES: std::sync::Mutex<Vec<Watch>> = std::sync::Mutex::new(Vec::new());
static WATCHING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A window of ours (a traffic light plate, on its own thread) wants `msg` posted when the
/// screen under `rect` (screen px) changes, while the glass's capture runs; None = no more.
/// Nothing extra is captured: the frames' changed rectangles are looked at as they arrive.
pub fn watch(hwnd: HWND, rect: Option<RECT>, msg: u32) {
    let Ok(mut w) = WATCHES.lock() else { return };
    let key = hwnd.0 as isize;
    match (w.iter().position(|x| x.hwnd == key), rect) {
        (Some(i), Some(r)) => {
            w[i].rect = r;
            w[i].msg = msg;
        }
        (Some(i), None) => {
            w.swap_remove(i);
        }
        (None, Some(r)) => w.push(Watch { hwnd: key, msg, rect: r, gate: Gate::default() }),
        (None, None) => {}
    }
    WATCHING.store(w.len(), std::sync::atomic::Ordering::SeqCst);
}

/// The watcher's rate timer ran out: true = read again now (see `Gate::tick`).
pub fn watch_tick(hwnd: HWND) -> bool {
    let Ok(mut w) = WATCHES.lock() else { return false };
    w.iter_mut().find(|x| x.hwnd == hwnd.0 as isize).is_some_and(|x| x.gate.tick())
}

/// A frame of monitor `mon` (screen rect) changed `dirty` (screen px; `all` = unknown, the whole
/// monitor): tell the watchers whose area it touched.
fn tell_watchers(mon: &RECT, dirty: &[RECT], all: bool) {
    if WATCHING.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        return;
    }
    let Ok(mut w) = WATCHES.lock() else { return };
    for x in w.iter_mut() {
        let hit = if all { touches(std::slice::from_ref(mon), &x.rect) } else { touches(dirty, &x.rect) };
        if hit && x.gate.hit() {
            unsafe {
                let _ = PostMessageW(Some(HWND(x.hwnd as *mut _)), x.msg, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// `--traffic-test`: the capture saw `dirty` (screen px) change.
#[cfg(aroot_dev)]
pub fn dev_dirty(dirty: &[RECT]) {
    tell_watchers(&RECT::default(), dirty, false);
}

/// `--traffic-test`: is `hwnd` watching an area?
#[cfg(aroot_dev)]
pub fn dev_watched(hwnd: HWND) -> bool {
    WATCHES.lock().is_ok_and(|w| w.iter().any(|x| x.hwnd == hwnd.0 as isize))
}

// ---------------------------------------------------------------- developer tooling (--liquid-render, --liquid-bench)

#[cfg(aroot_dev)]
#[path = "liquid_render.rs"]
mod offline;
#[cfg(aroot_dev)]
pub use offline::render_png;

#[cfg(aroot_dev)]
mod still; // the shader over a still picture (--desk-liquid)
#[cfg(aroot_dev)]
pub use still::{render_still, StillGlass};

#[cfg(aroot_dev)]
/// Frames received and renders done since the last call.
pub fn take_stats() -> (u32, u32) {
    with(|e| {
        let r = (e.stats.frames, e.stats.renders);
        e.stats.frames = 0;
        e.stats.renders = 0;
        r
    })
    .unwrap_or((0, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn watched_areas() {
        let strip = r(100, 10, 116, 50);
        assert!(touches(&[r(0, 0, 101, 11)], &strip), "one pixel of overlap");
        assert!(!touches(&[r(0, 0, 100, 60)], &strip), "edge to edge is no overlap");
        assert!(!touches(&[r(116, 10, 200, 50), r(100, 50, 116, 80)], &strip));
        assert!(touches(&[r(500, 500, 600, 600), r(110, 0, 111, 1000)], &strip));
        assert!(!touches(&[], &strip));
    }

    #[test]
    fn watch_gate_limits_rate_and_keeps_the_last_change() {
        let mut g = Gate::default();
        assert!(g.hit(), "the first change posts at once");
        // A burst while the watcher works: no more posts, but remembered.
        for _ in 0..10 {
            assert!(!g.hit());
        }
        assert!(g.tick(), "the timer takes the remembered change");
        assert!(!g.tick(), "quiet: re-armed");
        assert!(g.hit(), "armed again: posts at once");
        assert!(!g.tick());
        // Posts per tick period: never more than one.
        let mut posts = 0;
        let mut g = Gate::default();
        for frame in 0..60 {
            if g.hit() {
                posts += 1;
            }
            if frame % 4 == 3 && g.tick() {
                posts += 1;
            }
        }
        assert!(posts <= 60 / 4 + 1, "{posts} posts for 15 timer periods");
    }

    #[test]
    fn wide_dirty() {
        // The measured case: the whole 2560x1600 monitor every frame.
        assert!(wide(&[r(0, 0, 2560, 1600)], 2560, 1600));
        // Two halves, and one rect hanging off screen (clipped).
        assert!(wide(&[r(0, 0, 2560, 800), r(0, 800, 2560, 1600)], 2560, 1600));
        assert!(wide(&[r(-100, -100, 3000, 1500)], 2560, 1600));
        // A spinner, a window, 80% of the screen: precise enough to test per glass.
        assert!(!wide(&[r(100, 100, 120, 120)], 2560, 1600));
        assert!(!wide(&[r(0, 0, 1280, 1600)], 2560, 1600));
        assert!(!wide(&[r(0, 0, 2560, 1280)], 2560, 1600));
        assert!(!wide(&[], 2560, 1600));
        assert!(!wide(&[r(0, 0, 10, 10)], 0, 0));
    }

    #[test]
    fn print_level_stays_small() {
        for (w, h) in [(1792, 256), (2560, 128), (2560, 1600), (640, 448), (64, 64), (4096, 2304)] {
            let k = print_level(w, h);
            assert!((2..=6).contains(&k), "{w}x{h}: {k}");
            assert!((w >> k) * (h >> k) <= PRINT_TEXELS || k == 6, "{w}x{h}: {k}");
            // The finest level that fits.
            assert!(k == 2 || (w >> (k - 1)) * (h >> (k - 1)) > PRINT_TEXELS, "{w}x{h}: {k}");
        }
        // A dock-size copy reads 16 px squares (about 1 800 texels, 7 KB).
        assert_eq!(print_level(1792, 256), 4);
        // Never past the texture's last mip level.
        assert_eq!(print_level(3, 2), 1);
        assert_eq!(print_level(1, 1), 0);
    }

    #[test]
    fn glass_follows_the_display() {
        // Smooth: the monitor's refresh, at most `glass_fps` and 60 Hz.
        assert_eq!(full_interval(60, true, 60), 10_000_000 / 60);
        assert_eq!(full_interval(75, true, 60), 10_000_000 / 60);
        assert_eq!(full_interval(165, true, 60), 10_000_000 / 60);
        assert_eq!(full_interval(50, true, 60), 10_000_000 / 50);
        assert_eq!(full_interval(144, true, 40), 10_000_000 / 40);
        // Unknown refresh: 60. Saver: the old 30.
        assert_eq!(full_interval(0, true, 60), 10_000_000 / 60);
        assert_eq!(full_interval(75, false, 60), 10_000_000 / 30);
        assert_eq!(full_interval(24, false, 60), 10_000_000 / 24);
    }

    #[test]
    fn slow_rate() {
        let q = SLOW_QUIET;
        // Busy elsewhere (or unchanged under wide dirty): slow after enough misses and quiet.
        assert!(!slow_next(false, false, SLOW_AFTER - 1, q));
        assert!(!slow_next(false, false, SLOW_AFTER, q - Duration::from_millis(1)));
        assert!(slow_next(false, false, SLOW_AFTER, q));
        // Stays slow until a render; a render goes back to full rate at once.
        assert!(slow_next(false, true, 0, Duration::ZERO));
        assert!(!slow_next(true, true, 100, q * 10));
    }

    #[test]
    fn fnv_bytes_differs() {
        let h = 0xcbf2_9ce4_8422_2325;
        assert_eq!(fnv_bytes(h, &[]), h);
        assert_ne!(fnv_bytes(h, &[1, 2, 3, 4]), fnv_bytes(h, &[1, 2, 3, 5]));
        assert_eq!(fnv_bytes(fnv_bytes(h, &[1, 2]), &[3]), fnv_bytes(h, &[1, 2, 3]));
    }
}
