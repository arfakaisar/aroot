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
//!   one full-size pass. Well under a millisecond of GPU for a dock or a menu;
//! - content that goes on changing under resting glass (a live wallpaper) is followed at about 20
//!   frames a second, desktop glass at 10 (`pace`), and only where no window hides it (`cover`);
//! - nothing waits for the GPU: what is read back (did the content change, how bright is it) is
//!   copied now and picked up a frame or a one-shot timer later (`probe`).
//!
//! ADR-029: small glass turns light or dark with its backdrop (`tone`), the GPU is the one that
//! drives the display (`adapter`), frames of HDR displays are converted to SDR (`to_sdr`), and
//! everything starts afresh after an unlock (`rearm`).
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

mod adapter; // which GPU renders
mod cover; // which part of desktop glass no window hides
mod pace; // how often a capture wakes us
mod probe; // asynchronous readback: did what is under a glass change, how bright is it
mod tone; // small glass turning light or dark with what is behind it

pub(crate) use adapter::create_device;
use cover::{overlap, shift, uncovered};
use pace::{due, rest_intervals, Pace, Rate};
use probe::{Ask, Probe, Reading, Track, READ_LATE, READ_WAIT};
use tone::{Tone, Turn};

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
    /// Share of the unblurred backdrop at the rim, falling to none at the inner end of the lens
    /// band: the bent content is crisp at the edge, the centre stays soft.
    sharp: f32,
    /// Over bright backdrops: share of a coarser blur (more diffusion) ...
    diffuse: f32,
    /// ... and, on light glass, how much a hairline just inside the rim darkens.
    hair: f32,
}

/// One material (macOS 27 Liquid Glass): the Dock, widgets, menus, panels and Spotlight share
/// the lens, the glow and the shade; only the blur differs (the clear variant keeps the backdrop
/// sharp, regular glass that holds text frosts it a little).
fn optics(look: Look) -> Optics {
    let lit = Optics { blur: 3.0, zone: 0.0, amount: 0.0, glow: 0.26, glow_w: 4.0, shade: 0.05, sharp: 0.75, diffuse: 0.5, hair: 0.18 };
    match look {
        Look::Dock => Optics { blur: 1.0, ..lit },
        Look::Large => Optics { blur: 3.5, ..lit },
        Look::Bar => Optics { blur: 3.5, zone: 4.0, amount: 6.0, glow: 0.0, glow_w: 1.0, shade: 0.0, sharp: 0.0, hair: 0.0, ..lit },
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
/// at 100% (2^5 = 32 px squares: about one line of menu text plus its padding); one level more
/// per doubling of the display scale, so the square stays about 32 DIP (`adapt_level`).
const ADAPT_LEVEL: u32 = 5;

/// The smallest blur (px) that goes to a coarser level so that the rim can stay sharp.
const SHARP_SIGMA: f32 = 2.0;

fn adapt_level(s: f32) -> u32 {
    ADAPT_LEVEL + s.max(1.0).log2().round() as u32
}

/// Everything one glass render needs besides the source texture: the constant buffer (`dst.xy`
/// and `src.xy` are filled in by the caller), the blur's mip level, the margin of backdrop
/// around the glass it samples, and how many mip levels the source copy needs.
struct Plan {
    cb: Cb,
    level: u32,
    margin: i32,
}

/// The shader constants for a `w` x `h` px glass of `look` at DPI scale `s` (shared by the live
/// render and `--liquid-render`, so the PNGs show exactly what the screen shows). `tone`: 0 = the
/// light look, 1 = the dark one, between = turning from one to the other (`tone::Tone::mix`).
fn plan(look: Look, tone: f32, w: u32, h: u32, radius: f32, s: f32) -> Plan {
    if tone <= 0.0 || tone >= 1.0 {
        return plan_for(look, tone >= 1.0, w, h, radius, s);
    }
    let (a, b) = (plan_for(look, false, w, h, radius, s), plan_for(look, true, w, h, radius, s));
    let (l, d) = (a.cb, b.cb);
    let mix = |x: [f32; 4], y: [f32; 4]| std::array::from_fn(|k| x[k] + (y[k] - x[k]) * tone);
    // The adaptive fill whitens one look and darkens the other: it steps back half way.
    let side = if tone < 0.5 { l.adapt } else { d.adapt };
    let cb = Cb {
        refr: mix(l.refr, d.refr),
        mr: mix(l.mr, d.mr),
        mg: mix(l.mg, d.mg),
        mb: mix(l.mb, d.mb),
        fill: mix(l.fill, d.fill),
        lit: mix(l.lit, d.lit),
        edge: mix(l.edge, d.edge),
        adapt: [side[0], side[1], side[2], side[3] * (2.0 * tone - 1.0).abs()],
        ..l
    };
    Plan { cb, ..a }
}

fn plan_for(look: Look, dark: bool, w: u32, h: u32, radius: f32, s: f32) -> Plan {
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
    // (The blur writes into its level, so a glass with a sharp rim blurs a coarser one as soon as
    // the blur is wide enough for it: level 0 then keeps the backdrop as it is.)
    let level: u32 = if sigma > 3.0 || (o.sharp > 0.0 && sigma >= SHARP_SIGMA) { ((sigma / 1.5).log2().floor() as u32).clamp(1, 4) } else { 0 };
    // The glass reads a blurred level above 0 through a cubic B-spline, which adds its own
    // spread (variance 1/3 texel²): the Gaussian makes up only the rest.
    let at_level = sigma / (1u32 << level) as f32;
    let at_level = if level > 0 { (at_level * at_level - 1.0 / 3.0).max(0.1).sqrt() } else { at_level };
    let margin = (amount + 3.0 * sigma + 2.0).ceil() as i32;
    let fx = backdrop::liquid_face(look, dark);
    let col = |c: usize| [fx.face[c], fx.face[4 + c], fx.face[8 + c], fx.face[16 + c]];
    let glow = if dark { o.glow * 0.6 } else { o.glow };
    let cb = Cb {
        dst: [0.0, 0.0, w as f32, h as f32],
        shape: [w as f32 / 2.0, h as f32 / 2.0, crate::ui::gfx::glass_corner(radius, w as f32, h as f32), crate::ui::gfx::glass_exponent(radius, w as f32, h as f32)],
        refr: [zone, amount, glow, o.glow_w * s],
        src: [0.0; 4],
        mr: col(0),
        mg: col(1),
        mb: col(2),
        fill: [fx.fill.r, fx.fill.g, fx.fill.b, fx.fill.a],
        blur: [0.0, 0.0, at_level, level as f32],
        adapt: [adapt_level(s) as f32, fx.target, if fx.darken { 1.0 } else { 0.0 }, fx.adapt],
        lit: [if dark { o.shade * 0.5 } else { o.shade }, 2.0 * o.glow_w * s, if dark { GLOW_FILL_DARK } else { GLOW_FILL }, 0.0],
        cen: [w as f32 / 2.0, h as f32 / 2.0, 0.0, 0.0],
        two: [0.0; 4],
        ptr: [0.0; 4],
        misc: [0.0, s, 0.0, 0.0],
        edge: [if level > 0 { o.sharp } else { 0.0 }, o.diffuse, if dark { 0.0 } else { o.hair }, 0.0],
    };
    Plan { cb, level, margin }
}

/// Mip levels a `w` x `h` copy needs: down to `level` (the blur's and the adaptive average's,
/// whichever is deeper) and the readings', never more than the texture can have.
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
    float4 shape; // half w, half h, corner size, superellipse exponent
    float4 refr;  // zone, amount, glow, glow width (px)
    float4 src;   // glass origin in source texels; 1/source w, 1/source h
    float4 mr; float4 mg; float4 mb; // face matrix, one output channel each (w = offset)
    float4 fill;  // straight-alpha fill
    float4 blur;  // blur: texel step (uv), sigma (texels), source mip; glass: blurred level's size, -, its mip
    float4 adapt; // mip of the local average, target luminance, 1 = darken / 0 = lighten, strength
    float4 lit;   // inner shade, its width (px), fill light / key light, unused
    float4 cen;   // centre of the shape; centre of the second shape (px from the glass origin)
    float4 two;   // second shape: half w, half h, corner size, superellipse exponent (x 0 = none)
    float4 ptr;   // pointer (px from the glass origin), hover, press (0..1)
    float4 misc;  // blend width of the two shapes (px), DIP scale, press spread (0..1), unused
    float4 edge;  // sharp share at the rim; over bright backdrops: extra diffusion, dark hairline; unused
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

// Distance to the glass outline (negative inside) and its outward normal. The outline is the
// one the composition clip, the rim and the contour use (gfx::glass_outline): every corner a
// superellipse quadrant |x|^n + |y|^n = r^n (n 4.6, continuous corners; n 2 for capsules).
// Inside a corner the distance is the superellipse's level set over its gradient length, a close
// estimate; its curvature starts at 0 where the straight edge ends, so the band bends without a
// seam there and follows the rim all the way round.
float outline(float2 q, float4 sh, out float2 n) {
    float2 sg = float2(q.x < 0.0 ? -1.0 : 1.0, q.y < 0.0 ? -1.0 : 1.0);
    float r = max(sh.z, 1e-3);
    float e = sh.w;
    float2 d = abs(q) - sh.xy + r;
    if (d.x > 0.0 && d.y > 0.0) {
        float2 u = d / r;
        float2 p = pow(u, e);
        float k = max(p.x + p.y, 1e-12);
        float s = pow(k, 1.0 / e);
        float2 g = pow(u, e - 1.0) * pow(k, 1.0 / e - 1.0);
        float gl = max(length(g), 1e-4);
        n = g / gl * sg;
        return (s - 1.0) * r / gl;
    }
    n = (d.x > d.y ? float2(1.0, 0.0) : float2(0.0, 1.0)) * sg;
    return max(d.x, d.y) - r;
}

// The glass's distance field: its shape, or two shapes melted together where they come within
// `misc.x` of each other (a polynomial smooth minimum: the neck of two drops of liquid). The
// normal blends the two by how much each one shapes the outline there.
float field(float2 p, out float2 n) {
    float d1 = outline(p - cen.xy, shape, n);
    if (two.x <= 0.0) {
        return d1;
    }
    float2 n2;
    float d2 = outline(p - cen.zw, two, n2);
    float k = max(misc.x, 1e-3);
    float h = max(k - abs(d1 - d2), 0.0) / k;
    float a = saturate(0.5 + 0.5 * (d2 - d1) / k);
    float2 m = lerp(n2, n, a);
    n = m / max(length(m), 1e-4);
    return min(d1, d2) - h * h * k * 0.25;
}

// Cubic B-spline weights of the four texels around fraction v.
float4 bsw(float v) {
    float4 n = float4(1.0, 2.0, 3.0, 4.0) - v;
    float4 s = n * n * n;
    float x = s.x;
    float y = s.y - 4.0 * s.x;
    float z = s.z - 4.0 * s.y + 6.0 * s.x;
    return float4(x, y, z, 6.0 - x - y - z) / 6.0;
}

// Mip `lvl` (`size` texels) at uv, upsampled with a cubic B-spline in four bilinear taps:
// a coarse level magnified bilinearly shows a faint grid of diamonds; this is smooth.
float3 smooth(float2 uv, float2 size, float lvl) {
    float2 t = uv * size - 0.5;
    float2 f = frac(t);
    t -= f;
    float4 xw = bsw(f.x);
    float4 yw = bsw(f.y);
    float4 c = t.xxyy + float2(-0.5, 1.5).xyxy;
    float4 s = float4(xw.xz + xw.yw, yw.xz + yw.yw);
    float4 o = (c + float4(xw.yw, yw.yw) / s) / size.xxyy;
    float3 s0 = tex.SampleLevel(smp, o.xz, lvl).rgb;
    float3 s1 = tex.SampleLevel(smp, o.yz, lvl).rgb;
    float3 s2 = tex.SampleLevel(smp, o.xw, lvl).rgb;
    float3 s3 = tex.SampleLevel(smp, o.yw, lvl).rgb;
    float sx = s.x / (s.x + s.y);
    float sy = s.z / (s.z + s.w);
    return lerp(lerp(s3, s2, sx), lerp(s1, s0, sx), sy);
}

// The backdrop at uv (source texels' uv) from mip `lvl`. Filtered on encoded values, as Core
// Animation blends (blurring in linear light washes dark text on white out to a pale grey that
// macOS glass doesn't show).
float3 backdrop(float2 uv, float lvl, float2 size) {
    return lvl > 0.5 ? smooth(uv, size, lvl) : tex.SampleLevel(smp, uv, lvl).rgb;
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

// Advanced colour displays only (HDR, wide colour): a capture frame there is linear scRGB with
// 1.0 = 80 nits. Turned into what a plain SDR display would hold: SDR white (1 / blur.x) = 1, sRGB
// encoded; highlights above SDR white and colours outside sRGB are clipped. src.xy = the copy's
// origin in the frame.
float4 sdr(VO i) : SV_TARGET {
    float3 c = saturate(tex.Load(int3(i.pos.xy + src.xy, 0)).rgb * blur.x);
    float3 e = c <= 0.0031308 ? c * 12.92 : 1.055 * pow(max(c, 1e-6), 1.0 / 2.4) - 0.055;
    return float4(e, 1.0);
}

float4 glass(VO i) : SV_TARGET {
    float2 p = i.pos.xy - dst.xy;
    // The shape may run past the bottom of the glass (`shape_h`); outside it the glass is clear,
    // antialiased over one pixel (the glass draws its own outline: no clip path to rebuild).
    float2 n;
    float din = -field(p, n);
    float cover = saturate(din + 0.5);
    if (cover <= 0.0) {
        return 0.0;
    }
    // Quarter-circle lens profile: 0 at the inner end of the zone, the full amount at the edge.
    float t = saturate(1.0 - din / refr.x);
    float2 off = refr.y * (1.0 - sqrt(1.0 - t * t)) * n;
    // blur.xy = size of the blurred level; the adaptive level's size follows from it.
    float2 uv = (p + off + src.xy) * src.zw;
    float3 c = backdrop(uv, blur.w, blur.xy);
    float3 avg = backdrop((p + src.xy) * src.zw, adapt.x, blur.xy * exp2(blur.w - adapt.x));
    // Bright backdrops (a white page): more diffusion, so dark text behind turns into soft shade.
    float bright = smoothstep(0.6, 0.95, dot(avg, float3(0.2126, 0.7152, 0.0722)));
    [branch] if (edge.y * bright > 0.0) {
        float wide = min(blur.w + 2.0, adapt.x);
        c = lerp(c, smooth(uv, blur.xy * exp2(blur.w - wide), wide), edge.y * bright);
    }
    // The rim bends the backdrop as it is, the blur takes over toward the centre. The squeezed
    // content is read between levels 0 and 1, or thin lines would shimmer.
    [branch] if (edge.x * t > 0.0) {
        c = lerp(c, tex.SampleLevel(smp, uv, 0.5).rgb, edge.x * t * t);
    }
    float3 o = lerp(face(c), fill.rgb, need(face(avg)));
    // Inner glow: a key light from the upper left and a weaker fill light on the opposite
    // diagonal, strongest at the edge and fading inward (the thin rim line is drawn in software).
    // The pointer over interactive glass turns the light toward itself (at most ~15 degrees)
    // and lights the rim near it; a press blooms from the press point and spreads.
    float2 key = float2(-0.70710678, -0.70710678);
    float2 to = ptr.xy - cen.xy;
    if (ptr.z > 0.0 && dot(to, to) > 1.0) {
        key = normalize(key + 0.27 * ptr.z * normalize(to));
    }
    float d = dot(n, key);
    float e = max(din, 0.0);
    float band = exp(-e / refr.w);
    float l = refr.z * (d > 0.0 ? d : -lit.z * d) * band;
    float2 pp = p - ptr.xy;
    float r2 = dot(pp, pp);
    float hs = 40.0 * misc.y;
    l += ptr.z * 0.10 * exp(-r2 / (2.0 * hs * hs)) * (0.3 + 0.7 * band);
    float ps = (24.0 + 24.0 * misc.z) * misc.y;
    l += ptr.w * 0.16 * exp(-r2 / (2.0 * ps * ps));
    o = 1.0 - (1.0 - o) * (1.0 - saturate(l));
    // Inner shade: the lower edge turns away from the light.
    o *= 1.0 - lit.x * saturate(n.y) * exp(-e / lit.y);
    // Where the backdrop is bright, a dark hairline that starts at the rim and fades inward: white
    // glass on a white window keeps an edge. (A line of its own further in reads as a double
    // border.)
    o *= 1.0 - edge.z * bright * exp(-e / (2.0 * misc.y));
    // Half a code value of noise (interleaved gradient): soft glows and blurred gradients
    // don't band in 8 bits.
    o += (frac(52.9829189 * frac(dot(i.pos.xy, float2(0.06711056, 0.00583715)))) - 0.5) / 255.0;
    return float4(saturate(o) * cover, cover);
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
    cen: [f32; 4],
    two: [f32; 4],
    ptr: [f32; 4],
    misc: [f32; 4],
    edge: [f32; 4],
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
const PS_SDR: &[u8] = include_bytes!("shaders/liquid_sdr.dxbc");
// Release builds never fall back to the runtime compile (d3dcompiler_47.dll, ~100 ms): after
// editing SHADER, run `python -I scripts/build-shaders.py`.
#[cfg(not(debug_assertions))]
const _: () = assert!(PRECOMPILED && is_dxbc(VS) && is_dxbc(PS_BLUR) && is_dxbc(PS_GLASS) && is_dxbc(PS_SDR), "stale src/ui/shaders/liquid_*: run python -I scripts/build-shaders.py");
static BLOBS: [OnceLock<Vec<u8>>; 4] = [const { OnceLock::new() }; 4];

/// Bytecode of `vs`, `blur1`, `sdr` or `glass` (vs_4_0 / ps_4_0, optimization level 3).
fn blob(entry: &str) -> Result<&'static [u8]> {
    let (k, pre, e, t): (usize, &'static [u8], PCSTR, PCSTR) = match entry {
        "vs" => (0, VS, s!("vs"), s!("vs_4_0")),
        "blur1" => (1, PS_BLUR, s!("blur1"), s!("ps_4_0")),
        "sdr" => (3, PS_SDR, s!("sdr"), s!("ps_4_0")),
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
    /// How often this monitor is followed right now, and the interval the running session was
    /// started with (100 ns units; `Cap::wanted`, `Engine::retune`).
    pace: Pace,
    interval: i64,
    /// The session's first frame (a full one: it says nothing about what changes).
    fresh: bool,
    /// Frame interval while glass here follows the screen (100 ns units): the monitor's own
    /// refresh, at most `glass_fps` (`full_interval`).
    full: i64,
    /// The same for ambient motion: (under the Dock, the bar and panels, under desktop glass).
    rest: (i64, i64),
    /// SDR white in scRGB units while Windows composes this monitor in advanced colour: frames
    /// come as half floats then (8 bytes a pixel) and `Engine::copy` turns them into SDR. None =
    /// a plain SDR display (BGRA frames, copied as they are). Read when the capture is made,
    /// so again after every display change.
    white: Option<f32>,
    /// Number of the held frame (unique over all captures, `next_seq`): a glass whose blurred
    /// copy came from it doesn't copy and blur again while it only moves or resizes.
    seq: u64,
}

/// A new number for a held frame.
fn next_seq() -> u64 {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// What a glass's `src` holds after a render: the blurred copy of frame `seq`'s area
/// `ox, oy, w, h` (monitor px) at mip `level` with blur `sigma` (bits). A later render of
/// the same frame whose area lies inside it only runs the glass pass.
#[derive(Clone, Copy, PartialEq)]
struct Blurred {
    seq: u64,
    ox: i32,
    oy: i32,
    w: u32,
    h: u32,
    level: u32,
    sigma: u32,
}

/// 4 frames per second while nothing under the glass changes (100 ns units).
const SLOW: i64 = 2_500_000;
/// While nobody touches anything, the windows over desktop glass are looked at again this often at
/// most (a walk down the window list); a moment after a window moved or came to the front, with
/// every frame.
const COVER_TTL: Duration = Duration::from_millis(250);
/// Ambient motion: what is under a glass is read back this often at most (its brightness; whether
/// it changes at all where Windows reports the whole monitor), not with every render.
const READ_GAP: Duration = Duration::from_millis(200);
/// While ambient motion lasts, whether it stopped is looked at about this often.
const SETTLE_LOOK: Duration = Duration::from_millis(600);
/// A capture session that couldn't be started for a new rate is tried again after this long.
const RETRY: Duration = Duration::from_secs(1);
/// The most a smooth glass follows the screen (Hz), whatever the monitor runs at.
const SMOOTH_HZ: u32 = 90;
/// Rate used when the monitor's refresh is unknown.
const DEFAULT_HZ: u32 = 60;

/// The capture interval (100 ns units) for a monitor at `hz`: its refresh, at most `fps` (config
/// `glass_fps`, 15..=90). Above the cap the glass takes a whole fraction of the refresh (165 Hz ->
/// 82.5, 144 -> 72, 120 -> 60), so every glass frame lands on a display frame, unless that
/// fraction falls far below the cap (75 Hz capped at 60 stays 60, not 37.5).
fn full_interval(hz: u32, fps: u32) -> i64 {
    let hz = if hz > 1 { hz } else { DEFAULT_HZ };
    let cap = fps.clamp(15, SMOOTH_HZ);
    let rate = if hz <= cap {
        hz as f64
    } else {
        let even = hz as f64 / hz.div_ceil(cap) as f64;
        if even * 3.0 >= cap as f64 * 2.0 {
            even
        } else {
            cap as f64
        }
    };
    (10_000_000.0 / rate.max(1.0)).round() as i64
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

/// `--liquid-bench`: no ambient rate, every change is followed at the full one (to compare).
#[cfg(aroot_dev)]
static HOLD_FULL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(aroot_dev)]
pub fn hold_full(on: bool) {
    HOLD_FULL.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The full rate is kept although nothing but the backdrop moves: a window is being dragged (its
/// start was told by `hurry`, the drag can go on for long).
fn held_full() -> bool {
    #[cfg(aroot_dev)]
    if HOLD_FULL.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    crate::app::glass_glue::window_moving()
}

/// Changed rectangles that cover (nearly) the whole `w` x `h` monitor (DWM reports the full
/// monitor every frame while e.g. Windows Terminal animates a spinner): they say nothing about
/// what is under the glass, so the glass goes by its readings instead (`probe::Track`).
/// Overlaps count twice: a false "wide" only costs a reading, never a missed change.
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

/// Most texels per reading (4 bytes each).
const PRINT_TEXELS: u32 = 2048;

/// The mip level a glass's reading takes from a `w` x `h` copy: the finest of 2..=6 (each
/// texel the average of a 4..64 px square) with at most `PRINT_TEXELS` texels, and never past
/// the last level of the texture.
fn print_level(w: u32, h: u32) -> u32 {
    let last = 31 - w.max(h).max(1).leading_zeros();
    (2..=6u32).find(|k| (w >> k) * (h >> k) <= PRINT_TEXELS).unwrap_or(6).min(last)
}

impl Cap {
    fn format(&self) -> DirectXPixelFormat {
        if self.white.is_some() {
            DirectXPixelFormat::R16G16B16A16Float
        } else {
            DirectXPixelFormat::B8G8R8A8UIntNormalized
        }
    }

    /// The interval the session should run at now.
    fn wanted(&self) -> i64 {
        match self.pace.rate() {
            Rate::Full => self.full,
            Rate::Ambient => self.rest.0,
            Rate::Under => self.rest.1,
            Rate::Slow => SLOW,
        }
    }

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

/// A copy that isn't blurred yet: the frame's number, its area (monitor px: origin, size), mip levels.
type Copied = (u64, (i32, i32, u32, u32), u32);

struct Surf {
    hwnd: HWND,
    sprite: SpriteVisual,
    look: Look,
    /// Screen pixels.
    rect: (i32, i32, i32, i32),
    radius: f32,
    /// Height of the shape: the window shows its top `rect.3` pixels (`GlassHost::place_cut`).
    shape_h: i32,
    opacity: f32,
    mon: Option<HMONITOR>,
    surface: Option<(CompositionDrawingSurface, ICompositionDrawingSurfaceInterop, u32, u32)>,
    /// Scratch textures: the region copy + mips (the vertical blur pass writes back into its
    /// blurred level, which the glass then reads) and the horizontal pass. Freed while the glass
    /// is at opacity 0, together with `surface` and `view` (`Surf::free`): hidden menus, panels
    /// and Spotlight keep nothing on the GPU.
    src: Option<Tex>,
    tmp1: Option<Tex>,
    /// What `src` holds blurred (None after a reading alone overwrote it or after `free`).
    blurred: Option<Blurred>,
    /// What `src` holds not blurred yet: frame, area and mip levels of a copy made for a reading
    /// alone. Drawing the glass from it doesn't copy again.
    raw: Option<Copied>,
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
    /// Asynchronous readbacks of what it samples, and what they say on frames where Windows
    /// reports the whole monitor as changed.
    probe: Probe,
    watch: Track,
    /// The next render's content is watched (it came from such a frame).
    track: bool,
    /// The captured frame it was last rendered from.
    seen: u64,
    /// Light or dark: the theme's, or (`adaptive`) what suits the backdrop.
    tone: Tone,
    /// When it was last read back (`READ_GAP`).
    read_at: Option<Instant>,
    /// Desktop glass (`set_under`): it lies under other apps' windows, which the capture shows
    /// in its place. Only changes in the part no window hides count (`see`, screen px, of what it
    /// samples), and nothing while windows hide all of it (`covered`: the last picture stays).
    under: bool,
    covered: bool,
    see: Vec<RECT>,
    /// Something changed only where a window hid it, as far as known: drawn if that turns out
    /// to be visible.
    missed: bool,
    /// When it was last drawn or read, and a change it left for a later frame meanwhile (ambient
    /// motion: desktop glass takes every second frame of the Dock's).
    work: Option<Instant>,
    late: bool,
    /// Two shapes melted into one glass (`place_merged`); None = the window's own shape.
    merge: Option<Merge>,
    /// Interactive glass: the pointer's light (`pointer`).
    ptr: Ptr,
    /// Faded out at: its GPU resources are freed `KEEP_HIDDEN` later unless it shows again first
    /// (a menu or panel opened again right away doesn't build its surface and textures anew).
    hidden_at: Option<Instant>,
}

/// How long a faded-out glass keeps its surface and textures.
const KEEP_HIDDEN: Duration = Duration::from_secs(2);

/// Two glass shapes in one window, melting together where they come within `k` DIP of each
/// other (a shape coming out of another one: Spotlight's results out of its field). Screen
/// pixels and corner radius.
#[derive(Clone, Copy, PartialEq)]
pub struct Merge {
    pub a: (i32, i32, i32, i32, f32),
    pub b: (i32, i32, i32, i32, f32),
    pub k: f32,
}

/// The pointer over interactive glass: where (screen pixels; the last place while fading out),
/// how much it hovers and presses (eased toward the targets on `Engine::ptr_timer`), and how far
/// a press has spread.
#[derive(Clone, Copy, Default)]
struct Ptr {
    at: Option<(i32, i32)>,
    hover: f32,
    hover_to: f32,
    press: f32,
    press_to: f32,
    spread: f32,
    moved: bool,
}

impl Ptr {
    fn busy(&self) -> bool {
        self.moved || self.hover != self.hover_to || self.press != self.press_to || (self.press > 0.0 && self.spread < 1.0)
    }

    /// One step of `dt` seconds toward the targets: hover eases in 120 ms, a press lands in
    /// 60 ms and lets go in 250 ms while it spreads over 350 ms.
    fn step(&mut self, dt: f32) {
        let ease = |v: &mut f32, to: f32, tau: f32| {
            *v += (to - *v) * (1.0 - (-dt / tau).exp());
            if (*v - to).abs() < 0.01 {
                *v = to;
            }
        };
        ease(&mut self.hover, self.hover_to, 0.12);
        let tau = if self.press_to > self.press { 0.06 } else { 0.25 };
        ease(&mut self.press, self.press_to, tau);
        if self.press > 0.0 {
            self.spread = (self.spread + dt / 0.35).min(1.0);
        }
        self.moved = false;
    }
}

impl Surf {
    /// Hidden (opacity 0): everything it holds on the GPU goes, the scratch textures and the
    /// drawing surface with its view. Made again on the next show, whose render draws it whole.
    fn free(&mut self) {
        (self.src, self.tmp1) = (None, None);
        (self.blurred, self.raw) = (None, None);
        self.probe = Probe::default();
        self.watch.reset();
        self.view = None;
        if self.surface.take().is_some() {
            let _ = self.sprite.SetBrush(None::<&CompositionBrush>);
        }
    }
}

/// What one glass samples and how it is drawn (`Engine::area`).
struct Area {
    /// The capture it reads, that capture's held frame, and SDR white if it is a half-float one.
    ci: usize,
    ftex: ID3D11Texture2D,
    white: Option<f32>,
    /// The glass (px) and its place on the monitor.
    w: u32,
    h: u32,
    at: (i32, i32),
    cb: Cb,
    level: u32,
    mips: u32,
    /// The monitor px it samples (not clipped to the monitor).
    need: RECT,
    seq: u64,
    /// The last render's blurred copy covers it; the copy's origin and size (monitor px).
    reuse: bool,
    copy: (i32, i32, u32, u32),
}

/// Draw the part of the half-float capture frame `frame` at `origin` into level 0 of `out` as SDR
/// pixels (`sdr` in SHADER): `white` = SDR white in scRGB units.
unsafe fn to_sdr(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, (vs, ps, cbuf): (&ID3D11VertexShader, &ID3D11PixelShader, &ID3D11Buffer), frame: &ID3D11Texture2D, out: &Tex, origin: (i32, i32), white: f32) -> Result<()> {
    let mut srv = None;
    dev.CreateShaderResourceView(frame, None, Some(&mut srv))?;
    let cb = Cb { src: [origin.0 as f32, origin.1 as f32, 0.0, 0.0], blur: [1.0 / white.max(0.1), 0.0, 0.0, 0.0], ..Cb::default() };
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    ctx.Map(cbuf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
    std::ptr::copy_nonoverlapping(&cb as *const Cb, m.pData as *mut Cb, 1);
    ctx.Unmap(cbuf, 0);
    ctx.RSSetState(None);
    ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ctx.IASetInputLayout(None);
    ctx.VSSetShader(vs, None);
    ctx.PSSetShader(ps, None);
    ctx.PSSetConstantBuffers(0, Some(&[Some(cbuf.clone())]));
    ctx.PSSetShaderResources(0, Some(&[srv]));
    ctx.OMSetBlendState(None, None, 0xffff_ffff);
    ctx.OMSetRenderTargets(Some(&[Some(out.rtv.clone())]), None);
    ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: out.w as f32, Height: out.h as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));
    ctx.Draw(3, 0);
    ctx.PSSetShaderResources(0, Some(&[None]));
    ctx.OMSetRenderTargets(None, None);
    Ok(())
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
    /// Half-float frames into SDR (made on first use: advanced colour displays only).
    ps_sdr: Option<ID3D11PixelShader>,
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
    /// When the windows over desktop glass were last looked at (None = again before it counts),
    /// and whether a change was left out on the word of an older look.
    covers_at: Option<Instant>,
    recheck: bool,
    /// Readings were queued on the GPU since the last flush.
    flush: bool,
    /// Where the pointer was with the last frame.
    cursor: (i32, i32),
    /// The one-shot thread timer (`schedule`) that takes finished readbacks, looks whether a
    /// backdrop stayed dark or bright, frees hidden glass, looks again at windows over desktop
    /// glass, and notices that ambient motion stopped (0 = none set).
    pend_timer: usize,
    pend_due: Option<Instant>,
    /// When a session that failed to start for a new rate is tried again (`retune`).
    retry: Option<Instant>,
    /// Eases the pointer light of interactive glass and the light/dark change of small glass
    /// (runs only while one of them changes) and when it last stepped.
    ptr_timer: usize,
    ptr_last: Option<Instant>,
}

/// What the captures and the glass did since the last report (`at`).
#[derive(Default)]
struct Stats {
    /// Frames, and how many of them came at the ambient rates and at the slow one.
    frames: u32,
    ambient: u32,
    slow: u32,
    /// Frames that held only our own redraws; frames with (nearly) the whole monitor dirty.
    own: u32,
    wide: u32,
    /// Renders, and how many of them at the ambient rates.
    renders: u32,
    calm: u32,
    /// Readings asked for.
    reads: u32,
    /// Glass not drawn: unchanged by its readings (read only), left for the next frame
    /// (desktop glass), changed only under a window.
    same: u32,
    waits: u32,
    hidden: u32,
    /// Capture sessions started (rate changes).
    sessions: u32,
    at: Option<Instant>,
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

/// A window starts moving or another app comes to the front: what lies under the glass is about
/// to change. Captures that slowed down (`pace`: ambient motion, or quiet under the glass) go back
/// to the full rate now, instead of up to a quarter second late, when their next slow frame
/// first shows the window. No new session while a capture already runs at full rate.
pub fn hurry() {
    with(|e| e.hurry());
}

/// The session was unlocked: captures can have ended or hold a black frame, and the device can be
/// gone without any render having noticed. Every capture starts again and all glass is drawn from
/// its first frame. Event-driven only (`app::glass_glue`).
pub fn rearm() {
    with(|e| e.rearm());
}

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
pub fn attach(hwnd: HWND, sprite: &SpriteVisual, look: Look, dark: bool, rect: Option<(i32, i32, i32, i32, f32, i32)>, opacity: f32) -> bool {
    with(|e| e.attach(hwnd, sprite, look, dark, rect, opacity)).unwrap_or(false)
}

pub fn detach(hwnd: HWND) {
    with(|e| e.detach(hwnd));
}

pub fn place(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, radius: f32, shape_h: i32) {
    with(|e| {
        if let Some(i) = e.find(hwnd) {
            let s = &mut e.surfs[i];
            s.rect = (x, y, w, h);
            s.radius = radius;
            s.shape_h = shape_h.max(h);
            // Placed again: a glass that gave up after failed renders tries again.
            s.fails = 0;
            e.locate(i);
            if e.surfs[i].under {
                e.covers_at = None;
            }
            e.sync_caps();
            e.stir(i);
            e.render(i);
        }
    });
}

pub fn opacity(hwnd: HWND, a: f32) {
    with(|e| {
        if let Some(i) = e.find(hwnd) {
            let was = e.surfs[i].opacity;
            e.surfs[i].opacity = a;
            if was != a {
                e.stir(i);
            }
            if (was <= 0.0) != (a <= 0.0) {
                e.sync_caps();
                if a > 0.0 {
                    e.surfs[i].hidden_at = None;
                    e.render(i);
                } else {
                    e.surfs[i].hidden_at = Some(Instant::now());
                    e.schedule(KEEP_HIDDEN);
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
            e.covers_at = None;
        }
    });
}

/// `hwnd`'s glass turns light or dark with what is behind it (`GlassHost::set_adaptive`).
pub fn set_adaptive(hwnd: HWND, on: bool) {
    with(|e| {
        let Some(i) = e.find(hwnd) else { return };
        let s = &mut e.surfs[i];
        if s.tone.adaptive() == on {
            return;
        }
        let theme = s.tone.theme();
        s.tone.set(theme, on);
        // The first reading comes with this render.
        (s.blurred, s.raw, s.read_at) = (None, None, None);
        e.render(i);
    });
}

/// The look adaptive glass has right now: true = dark. None = not Liquid Glass.
pub fn is_dark(hwnd: HWND) -> Option<bool> {
    with(|e| e.find(hwnd).map(|i| e.surfs[i].tone.is_dark())).flatten()
}

/// Adaptive glass took the other look: its owner draws the content to match.
fn tell_tone(hwnd: HWND, dark: bool) {
    let ctrl = crate::app::ctrl_hwnd();
    if !ctrl.is_invalid() {
        unsafe {
            let _ = PostMessageW(Some(ctrl), crate::app::WM_APP_GLASS_TONE, WPARAM(dark as usize), LPARAM(hwnd.0 as isize));
        }
    }
}

/// The one-shot timer fired (`Engine::pend_timer`).
unsafe extern "system" fn pend_tick(_: HWND, _: u32, id: usize, _: u32) {
    let _ = KillTimer(None, id);
    with(|e| {
        if e.pend_timer == id {
            e.pend_timer = 0;
            e.pend_due = None;
        }
        e.flush_pending();
    });
}

/// The pointer-light timer fired (`Engine::ptr_timer`).
unsafe extern "system" fn ptr_tick(_: HWND, _: u32, id: usize, _: u32) {
    with(|e| {
        if e.ptr_timer == id {
            e.step_pointers();
        } else {
            let _ = KillTimer(None, id);
        }
    });
}

/// The pointer over interactive glass (`hwnd`'s): at `at` (screen pixels; None = it left),
/// pressed or not. The light eases in and out on its own; each change renders the glass pass
/// alone (the blurred copy is reused), at most once per timer step.
pub fn pointer(hwnd: HWND, at: Option<(i32, i32)>, press: bool) {
    with(|e| {
        let Some(i) = e.find(hwnd) else { return };
        let p = &mut e.surfs[i].ptr;
        if at.is_some() && at != p.at {
            p.moved = true;
        }
        if press && p.press_to == 0.0 {
            p.spread = 0.0;
        }
        if at.is_some() {
            p.at = at;
        }
        p.hover_to = if at.is_some() { 1.0 } else { 0.0 };
        p.press_to = if press && at.is_some() { 1.0 } else { 0.0 };
        if p.busy() {
            e.stir(i);
            e.start_steps();
        }
    });
}

/// Two shapes in one glass (see `Merge`); the window is placed by the caller around both (a
/// `GlassHost::place_merged`). None = the window's own shape again.
/// `render` = draw it now (when nothing else will: the window didn't move).
pub fn merge(hwnd: HWND, m: Option<Merge>, render: bool) {
    with(|e| {
        if let Some(i) = e.find(hwnd) {
            if e.surfs[i].merge != m {
                e.surfs[i].merge = m;
                if render {
                    e.stir(i);
                    e.render(i);
                }
            }
        }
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

/// A glass's place (x, y, w, h) as a rectangle.
fn rect_of((x, y, w, h): (i32, i32, i32, i32)) -> RECT {
    RECT { left: x, top: y, right: x + w, bottom: y + h }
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
        let (device, ctx) = create_device()?;
        if let Ok(mt) = ctx.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let dxgi: IDXGIDevice = device.cast()?;
        let wdev: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
        let interval = 10_000_000 / fps.clamp(15, SMOOTH_HZ) as i64;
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
            ps_sdr: None,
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
            covers_at: None,
            recheck: false,
            flush: false,
            cursor: (i32::MIN, i32::MIN),
            pend_timer: 0,
            pend_due: None,
            retry: None,
            ptr_timer: 0,
            ptr_last: None,
        })
    }

    fn close(mut self) {
        for t in [self.pend_timer, self.ptr_timer] {
            if t != 0 {
                unsafe {
                    let _ = KillTimer(None, t);
                }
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

    fn attach(&mut self, hwnd: HWND, sprite: &SpriteVisual, look: Look, dark: bool, rect: Option<(i32, i32, i32, i32, f32, i32)>, opacity: f32) -> bool {
        if self.failed {
            return false;
        }
        let i = match self.find(hwnd) {
            Some(i) => {
                let s = &mut self.surfs[i];
                s.look = look;
                let a = s.tone.adaptive();
                s.tone.set(dark, a);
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
                    rect: (0, 0, 0, 0),
                    radius: 0.0,
                    shape_h: 0,
                    opacity,
                    mon: None,
                    surface: None,
                    src: None,
                    tmp1: None,
                    blurred: None,
                    raw: None,
                    stale: false,
                    fails: 0,
                    need: RECT::default(),
                    owned_done: false,
                    owned: Vec::new(),
                    view: None,
                    region: (0, 0),
                    probe: Probe::default(),
                    watch: Track::default(),
                    track: false,
                    seen: 0,
                    tone: Tone::new(dark),
                    read_at: None,
                    under: false,
                    covered: false,
                    see: Vec::new(),
                    missed: false,
                    work: None,
                    late: false,
                    merge: None,
                    ptr: Ptr::default(),
                    hidden_at: None,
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
        if let Some((x, y, w, h, r, sh)) = rect {
            let s = &mut self.surfs[i];
            s.rect = (x, y, w, h);
            s.radius = r;
            s.shape_h = sh.max(h);
            s.opacity = opacity;
            s.fails = 0;
            self.locate(i);
        }
        self.sync_caps();
        self.render(i);
        // A new theme, the same backdrop: its content follows the backdrop, not the theme.
        let tone = &self.surfs[i].tone;
        if tone.is_dark() != tone.theme() {
            tell_tone(hwnd, tone.is_dark());
        }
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
            if self.surfs[i].under {
                // (Asked for every widget in a row: one look at the windows serves them all.)
                let now = Instant::now();
                self.look_covers(now.checked_sub(Duration::from_millis(50)).unwrap_or(now));
            }
        }
        if self.surfs[i].stale && !self.surfs[i].covered {
            self.render(i);
        }
    }

    /// Look at the windows over desktop glass again, unless that was done at `since` or later: one
    /// walk down the window list for all of it. Glass that left out a change under a window and
    /// shows more (or something else) now is `stale`: drawn with this frame, or right away by
    /// whoever asks.
    fn look_covers(&mut self, since: Instant) {
        if self.covers_at.is_some_and(|t| t >= since) {
            return;
        }
        self.covers_at = Some(Instant::now());
        self.recheck = false;
        let mut at: Vec<usize> = Vec::new();
        let mut glass: Vec<(HWND, RECT)> = Vec::new();
        for (i, s) in self.surfs.iter().enumerate() {
            if !s.under || s.opacity <= 0.0 {
                continue;
            }
            let r = rect_of(s.rect);
            // What it samples, once it was drawn here.
            let area = s.mon.and_then(|m| self.cap_index(m)).map_or(r, |ci| {
                let n = shift(s.need, self.caps[ci].origin.0, self.caps[ci].origin.1);
                if cover::within(&r, &n) {
                    n
                } else {
                    r
                }
            });
            at.push(i);
            glass.push((s.hwnd, area));
        }
        if at.is_empty() {
            return;
        }
        for ((i, covers), (_, area)) in at.into_iter().zip(cover::above(&glass)).zip(glass) {
            let s = &mut self.surfs[i];
            let covered = uncovered(rect_of(s.rect), &covers).is_empty();
            let see = uncovered(area, &covers);
            if s.missed && !covered && (s.covered || see != s.see) {
                s.stale = true;
            }
            (s.covered, s.see) = (covered, see);
        }
    }

    /// Capture runs only on monitors where some glass is visible.
    fn sync_caps(&mut self) {
        let mut wanted: Vec<HMONITOR> = Vec::new();
        let now = Instant::now();
        // Desktop glass last: its cover test walks the window list, needed only where no other
        // glass already wants the monitor.
        for under in [false, true] {
            for i in 0..self.surfs.len() {
                let s = &self.surfs[i];
                let Some(m) = s.mon else { continue };
                if s.under != under || s.opacity <= 0.0 || wanted.contains(&m) {
                    continue;
                }
                // A hidden host (the menu bar without its glass) needs no capture.
                let mut shown = self.freeze || unsafe { IsWindowVisible(s.hwnd).as_bool() };
                // Desktop glass under an app's window (a maximised one, full screen): neither.
                if shown && under && !self.freeze {
                    self.look_covers(now);
                    shown = !self.surfs[i].covered;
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
                self.caps[ci].pace = Pace::new(now);
                if let Err(e) = self.start_cap(ci) {
                    crate::util::log(&format!("liquid glass: capture start failed: {e:?}"));
                }
            }
        }
    }

    /// Content is about to move (`hurry`): every capture that slowed down follows the screen at
    /// full rate again, and which windows lie over desktop glass is looked at anew.
    fn hurry(&mut self) {
        self.covers_at = None;
        for ci in 0..self.caps.len() {
            self.caps[ci].pace.stir(Instant::now());
            self.retune(ci);
        }
    }

    /// Glass `i` moves, fades or is pointed at: its monitor is followed at full rate.
    fn stir(&mut self, i: usize) {
        if let Some(ci) = self.surfs[i].mon.and_then(|m| self.cap_index(m)) {
            self.caps[ci].pace.stir(Instant::now());
            self.retune(ci);
        }
    }

    /// The pointer moved over glass one can see since the last frame: that glass doesn't rest, full
    /// rate on its monitor (for capture `ci`, whose frame is being handled, once that is done).
    fn look_pointer(&mut self, ci: usize, now: Instant) {
        let mut p = POINT::default();
        if unsafe { GetCursorPos(&mut p) }.is_err() || (p.x, p.y) == self.cursor {
            return;
        }
        self.cursor = (p.x, p.y);
        let at = RECT { left: p.x, top: p.y, right: p.x + 1, bottom: p.y + 1 };
        let over = self.surfs.iter().find(|s| {
            s.opacity > 0.0
                && overlap(&rect_of(s.rect), &at)
                && (!s.under || s.see.iter().any(|r| overlap(r, &at)))
                && unsafe { IsWindowVisible(s.hwnd).as_bool() }
        });
        if let Some(c) = over.and_then(|s| s.mon).and_then(|m| self.cap_index(m)) {
            self.caps[c].pace.stir(now);
            if c != ci {
                self.retune(c);
            }
        }
    }

    /// A frame of capture `ci` was handled, or a reading found a change: `top` / `under` = it
    /// changed something under the Dock, the bar or a panel / under desktop glass, `own` = only
    /// our own redraws.
    fn paced(&mut self, ci: usize, now: Instant, (top, under): (bool, bool), own: bool) {
        let c = &mut self.caps[ci];
        let was = c.pace.rate();
        if c.pace.seen(now, top, under, own).resting() {
            if !was.resting() && held_full() {
                c.pace.stir(now);
            } else {
                // Notices when the motion stops (`flush_pending`).
                self.schedule(SETTLE_LOOK);
            }
        }
        self.retune(ci);
    }

    /// Capture `ci`'s session runs at the interval its pace asks for (a new session if not: the
    /// rate is fixed per session).
    fn retune(&mut self, ci: usize) {
        let c = &mut self.caps[ci];
        if self.freeze || c.session.is_none() || c.wanted() == c.interval {
            return;
        }
        c.stop();
        if let Err(e) = self.start_cap(ci) {
            crate::util::log(&format!("liquid glass: capture restart failed: {e:?}"));
            // Without a session no frame comes that could start it again: one more try, so glass
            // that just stays where it is doesn't keep an old picture.
            self.retry = Some(Instant::now() + RETRY);
            self.schedule(RETRY);
        }
    }

    /// See the free `rearm`.
    fn rearm(&mut self) {
        if self.freeze || self.failed {
            return;
        }
        if let Err(e) = unsafe { self.device.GetDeviceRemovedReason() } {
            crate::util::log(&format!("liquid glass: device lost: {e:?}"));
            self.failed = true;
            LOST.with(|l| l.set(true));
            return;
        }
        for s in &mut self.surfs {
            s.stale = true;
            (s.blurred, s.raw) = (None, None);
            s.fails = 0;
            s.watch.reset();
        }
        for ci in 0..self.caps.len() {
            if self.caps[ci].session.is_none() {
                continue;
            }
            // The old item may belong to a display path that is gone.
            let fresh = unsafe { self.new_cap(self.caps[ci].mon) };
            let c = &mut self.caps[ci];
            c.stop();
            c.pace = Pace::new(Instant::now());
            if let Ok(mut f) = fresh {
                std::mem::swap(&mut c.item, &mut f.item);
                (c.origin, c.full, c.rest, c.white) = (f.origin, f.full, f.rest, f.white);
            }
            if let Err(e) = self.start_cap(ci) {
                crate::util::log(&format!("liquid glass: capture restart failed: {e:?}"));
            }
        }
        // One that had stopped (its start failed on the way down) gets another try.
        self.sync_caps();
    }

    unsafe fn new_cap(&self, mon: HMONITOR) -> Result<Cap> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = interop.CreateForMonitor(mon)?;
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let hz = monitor_hz(mon);
        let full = full_interval(hz, self.fps);
        Ok(Cap {
            mon,
            origin: (mi.rcMonitor.left, mi.rcMonitor.top),
            size: item.Size()?,
            item,
            pool: None,
            session: None,
            frame: None,
            pace: Pace::new(Instant::now()),
            interval: full,
            fresh: false,
            full,
            rest: rest_intervals(if hz > 1 { hz } else { DEFAULT_HZ }, full),
            white: crate::system::display::advanced_sdr_white(mon),
            seq: 0,
        })
    }

    fn start_cap(&mut self, ci: usize) -> Result<()> {
        let c = &mut self.caps[ci];
        // The SDR brightness slider sends no event: read again with every new session (advanced
        // colour displays only).
        if c.white.is_some() {
            c.white = crate::system::display::advanced_sdr_white(c.mon);
        }
        // The rate is fixed per session (changing it on a running session has no effect).
        let interval = c.wanted();
        c.size = c.item.Size()?;
        // A new pool each time (the old one may still hold the last frame, which stays valid).
        let pool = Direct3D11CaptureFramePool::Create(&self.wdev, c.format(), 3, c.size)?;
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
            crate::util::log(&format!("liquid: capture started, {:?}, interval {} us", c.pace.rate(), interval / 10));
        }
        self.stats.sessions += 1;
        c.interval = interval;
        c.pace.started(Instant::now());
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
        let now = Instant::now();
        let report = crate::util::debug() && self.stats.at.is_some_and(|t| now.duration_since(t).as_secs() >= 5);
        let sample = if report { format!("{:?}", dirty.iter().take(4).map(|d| (d.left, d.top, d.right, d.bottom)).collect::<Vec<_>>()) } else { String::new() };
        // Changes that lie entirely inside one of our own windows are our own redraws (DWM
        // reports them although those windows are not in the frame): re-rendering on them would
        // loop forever.
        let (ox, oy) = self.caps[ci].origin;
        let size = self.caps[ci].size;
        let reported = !dirty.is_empty();
        self.drop_own(&mut dirty, (ox, oy), size);
        let own = reported && !full && dirty.is_empty();
        // No rectangles, or (nearly) the whole monitor: the glass goes by its readings (`Track`).
        // So does a session's first frame, which always is a whole one.
        let fresh = std::mem::take(&mut self.caps[ci].fresh);
        let wide = full || fresh || wide(&dirty, size.Width, size.Height);
        // Plates over translucent title bars read them again where the screen changed.
        if WATCHING.load(std::sync::atomic::Ordering::SeqCst) > 0 {
            let screen: Vec<RECT> = dirty.iter().map(|d| shift(*d, ox, oy)).collect();
            tell_watchers(&RECT { left: ox, top: oy, right: ox + size.Width, bottom: oy + size.Height }, &screen, full);
        }
        let rate = self.caps[ci].pace.rate();
        self.stats.frames += 1;
        self.stats.ambient += rate.resting() as u32;
        self.stats.slow += (rate == Rate::Slow) as u32;
        self.stats.own += own as u32;
        self.stats.wide += wide as u32;
        if report {
            self.report(now, rate, &sample);
        }
        self.stats.at.get_or_insert(now);
        // The first live frame (none held, or only the still of a released capture).
        let first = !self.caps[ci].live();
        if let Some((Some(old), _)) = self.caps[ci].frame.replace((Some(f.clone()), tex)) {
            let _ = old.Close();
        }
        self.caps[ci].seq = next_seq();
        // Resolution changed: a pool of the new size from the next frame on.
        if let Ok(sz) = f.ContentSize() {
            let c = &mut self.caps[ci];
            if sz != c.size {
                c.size = sz;
                let _ = pool.Recreate(&self.wdev, c.format(), 3, sz);
            }
        }
        if self.freeze {
            self.caps[ci].stop();
        }
        let (mon, seq) = (self.caps[ci].mon, self.caps[ci].seq);
        if !self.freeze {
            self.look_pointer(ci, now);
        }
        let resting = !self.freeze && self.caps[ci].pace.rate().resting();
        let (tick, every) = (self.caps[ci].interval, self.caps[ci].rest.1);
        // How old a look at the windows over desktop glass may be (see `COVER_TTL`).
        let look = if self.caps[ci].pace.stirred(now) { now } else { now.checked_sub(COVER_TTL).unwrap_or(now) };
        // Something changed under the Dock, the bar or a panel / under desktop glass.
        let (mut top, mut under) = (false, false);
        // Readings of earlier frames that are back: glass that waited for one draws this frame.
        for i in self.collect() {
            let u = self.surfs[i].under;
            match self.surfs[i].mon.and_then(|m| self.cap_index(m)) {
                Some(c) if c != ci => self.paced(c, now, (!u, u), false),
                _ => (top, under) = (top | !u, under | u),
            }
        }
        let mut visible = false;
        for i in 0..self.surfs.len() {
            let s = &self.surfs[i];
            if s.mon != Some(mon) || s.opacity <= 0.0 {
                continue;
            }
            let near = wide || dirty.iter().any(|d| overlap(d, &s.need));
            let mut hit = s.stale || s.late || first || s.surface.is_none() || near;
            let shown = self.freeze || unsafe { IsWindowVisible(s.hwnd).as_bool() };
            // Desktop glass: a change near it may be a window over it (the capture shows that
            // window, not the wallpaper): looked at only then. What changes under windows alone is
            // not seen, nothing is while they cover all of it, and then it holds no capture; the
            // next change there (a window leaving) looks again.
            if s.under && !self.freeze && shown && (hit || s.covered) {
                self.look_covers(look);
                let s = &mut self.surfs[i];
                let seen = !s.covered && (wide || dirty.iter().any(|d| s.see.iter().any(|r| overlap(&shift(*d, ox, oy), r))));
                if near && !seen {
                    s.missed = true;
                    self.stats.hidden += 1;
                    // Left out on the word of an older look: looked at again soon.
                    if self.covers_at.is_some_and(|t| t < now) {
                        self.recheck = true;
                        self.schedule(COVER_TTL);
                    }
                }
                let s = &self.surfs[i];
                if s.covered {
                    continue;
                }
                hit = seen || s.stale || s.late || first || s.surface.is_none();
            }
            // A hidden window (menus, the panel and the preview hide at a small opacity) needs no
            // render and must not hold the capture at full rate: only marked, and rendered before
            // it is seen again.
            if !shown {
                if hit {
                    self.surfs[i].stale = true;
                }
                continue;
            }
            visible = true;
            let s = &self.surfs[i];
            let must = s.stale || first || s.surface.is_none();
            // Nothing to draw, or drawn from this very frame already (see `collect` above).
            if !hit || (!must && s.seen == seq) {
                continue;
            }
            // Wide dirty says nothing about this glass: while its content keeps changing it draws
            // every frame; once its readings stay the same it only reads (nothing waits for the
            // GPU) and draws when one differs. That counts as a miss below, so the slow rate
            // still comes.
            let quiet = wide && !must && !self.freeze && s.watch.quiet(resting);
            // Ambient motion at the Dock's rate: desktop glass takes every second frame. (One
            // always follows: the next, or the one after the motion stopped, see `flush_pending`.)
            if resting && s.under && !must && s.work.is_some_and(|t| !due(now.duration_since(t), every, tick)) {
                under |= !quiet;
                self.surfs[i].late = true;
                self.stats.waits += 1;
                continue;
            }
            if quiet {
                self.stats.same += 1;
                self.check(i);
                continue;
            }
            (top, under) = (top | !s.under, under | s.under);
            self.surfs[i].track = wide && !self.freeze;
            self.render(i);
        }
        self.flush();
        if self.freeze {
            return;
        }
        if !visible {
            // Every glass here was hidden with ShowWindow at its opacity (the smart dock): the
            // session and pool go like for opacity 0. `place`, `opacity` or `shown` bring them back.
            self.sync_caps();
            return;
        }
        if fresh {
            self.caps[ci].pace.started(now);
            self.retune(ci);
            if self.caps[ci].pace.rate().resting() {
                self.schedule(SETTLE_LOOK);
            }
            return;
        }
        // Slower while the changes are elsewhere or just go on by themselves; full rate again on the
        // first one that reaches glass, or when somebody touches it.
        self.paced(ci, now, (top, under), own);
    }

    /// Take the changes out of `dirty` (px on a monitor of `size` at `ox`, `oy`) that lie entirely
    /// inside one of our own windows. The glass's own place is known; the windows it carries are
    /// asked for only when a change is left over.
    fn drop_own(&self, dirty: &mut Vec<RECT>, (ox, oy): (i32, i32), size: SizeInt32) {
        let mut owned: Option<Vec<RECT>> = None;
        dirty.retain(|d| {
            if wide(std::slice::from_ref(d), size.Width, size.Height) {
                return true;
            }
            let d = shift(*d, ox, oy);
            if self.surfs.iter().any(|s| s.opacity > 0.0 && cover::within(&d, &rect_of(s.rect)) && unsafe { IsWindowVisible(s.hwnd).as_bool() }) {
                return false;
            }
            let owned = owned.get_or_insert_with(|| {
                let wins = self.surfs.iter().filter(|s| s.opacity > 0.0).flat_map(|s| s.owned.iter());
                wins.filter(|h| unsafe { IsWindowVisible(**h).as_bool() })
                    .filter_map(|h| {
                        let mut r = RECT::default();
                        unsafe { GetWindowRect(*h, &mut r) }.ok().map(|_| r)
                    })
                    .collect()
            });
            !owned.iter().any(|o| cover::within(&d, o))
        });
    }

    /// The "liquid stats" line (`AROOT_DEBUG=1`), with the first frame 5 s or more after the last
    /// one. `sample` = some of that frame's changed rectangles, our own included.
    fn report(&mut self, now: Instant, rate: Rate, sample: &str) {
        let s = std::mem::replace(&mut self.stats, Stats { at: Some(now), ..Stats::default() });
        let secs = s.at.map_or(0.0, |t| now.duration_since(t).as_secs_f32());
        crate::util::log(&format!(
            "liquid stats: {secs:.1} s, now {rate:?}; {} frames ({} full rate, {} ambient, {} slow; {} own redraw only, {} full-screen dirty); {} renders ({} ambient), {} readings; not drawn: {} unchanged, {} left for the next frame, {} under a window; {} sessions started; dirty {sample}",
            s.frames,
            s.frames.saturating_sub(s.ambient + s.slow),
            s.ambient,
            s.slow,
            s.own,
            s.wide,
            s.renders,
            s.calm,
            s.reads,
            s.same,
            s.waits,
            s.hidden,
            s.sessions
        ));
    }

    /// Send the readings queued since the last time on their way: once for all glass.
    fn flush(&mut self) {
        if std::mem::take(&mut self.flush) {
            unsafe { self.ctx.Flush() };
        }
    }

    /// Look at hidden glass, readings under way, backdrops that may turn a glass light or dark and
    /// the rest of `flush_pending` in `wait` (one thread timer; one set to fire sooner stays).
    fn schedule(&mut self, wait: Duration) {
        let due = Instant::now() + wait;
        if self.pend_timer != 0 {
            if self.pend_due.is_some_and(|d| d <= due) {
                return;
            }
            unsafe {
                let _ = KillTimer(None, self.pend_timer);
            }
        }
        self.pend_due = Some(due);
        self.pend_timer = unsafe { SetTimer(None, 0, (wait.as_millis() as u32).max(1), Some(pend_tick)) };
    }

    /// Take the readings that are back. Returns the glass it drew because of them. Looks again
    /// soon while some are still under way.
    fn collect(&mut self) -> Vec<usize> {
        let mut drawn = Vec::new();
        let mut wait: Option<Duration> = None;
        for i in 0..self.surfs.len() {
            if !self.surfs[i].probe.busy() {
                continue;
            }
            match unsafe { self.surfs[i].probe.collect(&self.ctx) } {
                Ok(v) => {
                    for r in v {
                        if self.reading(i, &r) {
                            drawn.push(i);
                        }
                    }
                }
                Err(e) => {
                    self.surfs[i].probe = Probe::default();
                    self.surfs[i].watch.reset();
                    self.note_lost(&e);
                }
            }
            let s = &mut self.surfs[i];
            if s.probe.again && s.probe.free() && s.opacity > 0.0 {
                s.probe.again = false;
                self.check(i);
            }
            let s = &self.surfs[i];
            if s.probe.busy() {
                let w = if s.probe.urgent() || !s.tone.known() { READ_WAIT } else { READ_LATE };
                wait = Some(wait.map_or(w, |v| v.min(w)));
            }
        }
        if let Some(w) = wait.filter(|_| !self.failed) {
            self.schedule(w);
        }
        drawn
    }

    /// A reading of glass `i` is back. true = it waited for it and what is behind it did change:
    /// drawn now, from the newest frame.
    fn reading(&mut self, i: usize, r: &Reading) -> bool {
        let seen = self.seen(i);
        let s = &mut self.surfs[i];
        let changed = s.watch.read(r);
        let turn = s.tone.reading(r.luma, Instant::now());
        self.turn(i, turn);
        let s = &mut self.surfs[i];
        if !changed || !r.ask.waits || r.ask.seq <= s.seen {
            return false;
        }
        if !seen {
            s.stale = true;
            return false;
        }
        s.track = true;
        self.render(i);
        true
    }

    /// Is glass `i` on screen (as far as we know without walking the window list)?
    fn seen(&self, i: usize) -> bool {
        let s = &self.surfs[i];
        s.opacity > 0.0 && !s.covered && unsafe { IsWindowVisible(s.hwnd).as_bool() }
    }

    /// What `Tone` decided for glass `i`.
    fn turn(&mut self, i: usize, t: Turn) {
        match t {
            Turn::Stay => {}
            Turn::Wait(d) => self.schedule(d),
            Turn::Fade if self.seen(i) => self.start_steps(),
            Turn::Fade | Turn::Now => {
                let seen = self.seen(i);
                let s = &mut self.surfs[i];
                s.tone.snap();
                s.stale |= !seen;
                tell_tone(s.hwnd, s.tone.is_dark());
                if seen {
                    self.render(i);
                }
            }
        }
    }

    /// Read what glass `i` would sample in the held frame without drawing it.
    fn check(&mut self, i: usize) {
        if !self.surfs[i].probe.free() {
            self.surfs[i].probe.again = true;
            return;
        }
        let r = unsafe {
            match self.area(i) {
                Some(a) => self.copy(i, &a, true),
                None => Ok(()),
            }
        };
        self.surfs[i].work = Some(Instant::now());
        self.surfs[i].late = false;
        if r.is_err() {
            // Drawing it instead finds out (and reports) what is wrong.
            self.surfs[i].watch.reset();
            self.render(i);
        }
    }

    /// Run `step_pointers` until everything it eases is still.
    fn start_steps(&mut self) {
        if self.ptr_timer == 0 {
            self.ptr_last = Some(Instant::now());
            self.ptr_timer = unsafe { SetTimer(None, 0, 8, Some(ptr_tick)) };
        }
    }

    /// One step of every pointer light and light/dark change under way; the timer stops once all
    /// are still.
    fn step_pointers(&mut self) {
        let now = Instant::now();
        let dt = self.ptr_last.map(|t| now.duration_since(t).as_secs_f32()).unwrap_or(0.016).clamp(0.001, 0.1);
        self.ptr_last = Some(now);
        let mut busy = false;
        for i in 0..self.surfs.len() {
            let s = &mut self.surfs[i];
            let (lit, fade) = (s.ptr.busy(), s.tone.fading());
            if !lit && !fade {
                continue;
            }
            if lit {
                s.ptr.step(dt);
                if s.ptr.hover == 0.0 && s.ptr.press == 0.0 {
                    s.ptr.at = None;
                }
            }
            if fade && s.tone.step(dt) {
                tell_tone(s.hwnd, s.tone.is_dark());
            }
            busy |= s.ptr.busy() || s.tone.fading();
            if self.surfs[i].opacity > 0.0 {
                self.render(i);
            }
        }
        if !busy && self.ptr_timer != 0 {
            unsafe {
                let _ = KillTimer(None, self.ptr_timer);
            }
            self.ptr_timer = 0;
        }
    }

    /// The one-shot timer (`schedule`): readings that are back, backdrops that stayed dark or
    /// bright long enough, hidden glass to free, changes left out under a window that may have
    /// left, and ambient motion that stopped.
    fn flush_pending(&mut self) {
        for i in self.collect() {
            // A change reached this glass.
            let u = self.surfs[i].under;
            if let Some(ci) = self.surfs[i].mon.and_then(|m| self.cap_index(m)) {
                self.paced(ci, Instant::now(), (!u, u), false);
            }
        }
        self.flush();
        for i in 0..self.surfs.len() {
            if self.surfs[i].tone.waiting() {
                let t = self.surfs[i].tone.check(Instant::now());
                self.turn(i, t);
            }
        }
        for s in self.surfs.iter_mut() {
            let Some(t) = s.hidden_at else { continue };
            if s.opacity > 0.0 {
                s.hidden_at = None;
            } else if t.elapsed() >= KEEP_HIDDEN {
                s.hidden_at = None;
                s.free();
            }
        }
        if let Some(wait) = self.surfs.iter().filter_map(|s| s.hidden_at).map(|t| KEEP_HIDDEN.saturating_sub(t.elapsed())).min() {
            self.schedule(wait.max(Duration::from_millis(50)));
        }
        let now = Instant::now();
        if self.recheck {
            match self.covers_at.map(|t| now.duration_since(t)).filter(|a| *a < COVER_TTL) {
                Some(age) => self.schedule(COVER_TTL - age),
                None => {
                    self.look_covers(now);
                    for i in 0..self.surfs.len() {
                        if self.surfs[i].under && self.surfs[i].stale && self.seen(i) {
                            self.render(i);
                        }
                    }
                }
            }
        }
        // A change of rate that failed: once more (`sync_caps` starts what has no session; if that
        // fails too, the next `place`, `shown` or display change tries).
        if let Some(t) = self.retry {
            if now < t {
                self.schedule(t - now);
            } else {
                self.retry = None;
                self.sync_caps();
            }
        }
        // Ambient motion that stopped: a new session at full rate, whose first frame shows the glass
        // the last picture for sure (one that came too soon after another may have been left out).
        // After it nothing runs any more: no frames, no timer.
        for ci in 0..self.caps.len() {
            let c = &mut self.caps[ci];
            if c.session.is_none() || !c.pace.rate().resting() {
                continue;
            }
            match c.pace.settle(now) {
                Some(wait) => self.schedule(wait),
                None => self.retune(ci),
            }
        }
    }

    fn render(&mut self, i: usize) {
        if self.failed || self.surfs[i].opacity <= 0.0 || self.surfs[i].fails >= FAIL_MAX {
            return;
        }
        let ci = self.surfs[i].mon.and_then(|m| self.cap_index(m));
        let seq = ci.map_or(0, |ci| self.caps[ci].seq);
        self.stats.renders += 1;
        self.stats.calm += ci.is_some_and(|ci| self.caps[ci].pace.rate().resting()) as u32;
        let r = crate::ui::motion::prof_phase(crate::ui::motion::PH_LIQUID, || unsafe { self.render_inner(i) });
        self.surfs[i].track = false;
        match r {
            Ok(()) => {
                let s = &mut self.surfs[i];
                s.seen = seq;
                s.work = Some(Instant::now());
                (s.late, s.missed) = (false, false);
                if s.fails > 0 {
                    crate::util::log(&format!("liquid glass: render works again after {} failures", s.fails));
                    s.fails = 0;
                }
            }
            Err(e) => {
                if self.note_lost(&e) {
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

    /// Is `e` the device going away? Then shut down as soon as the engine is free (`with` ->
    /// `device_lost`).
    fn note_lost(&mut self, e: &Error) -> bool {
        let lost = e.code() == DXGI_ERROR_DEVICE_REMOVED || e.code() == DXGI_ERROR_DEVICE_RESET || unsafe { self.device.GetDeviceRemovedReason() }.is_err();
        if lost {
            crate::util::log(&format!("liquid glass: device lost: {e:?}"));
            self.failed = true;
            LOST.with(|l| l.set(true));
        }
        lost
    }

    /// What glass `i` samples in its monitor's held frame now. None = nothing to render (no size,
    /// no capture or no frame yet).
    unsafe fn area(&mut self, i: usize) -> Option<Area> {
        let (x, y, w, h) = self.surfs[i].rect;
        if w < 2 || h < 2 {
            return None;
        }
        let ci = self.cap_index(self.surfs[i].mon?)?;
        let (_, ftex) = self.caps[ci].frame.clone()?;
        let (w, h) = (w as u32, h as u32);
        // The copy stays inside the frame's own texture: right after a resolution change the
        // held frame still comes from the old pool, while `size` already has the new content size.
        let mut fd = D3D11_TEXTURE2D_DESC::default();
        ftex.GetDesc(&mut fd);
        let (mw, mh) = ((self.caps[ci].size.Width.max(1) as u32).min(fd.Width).max(1), (self.caps[ci].size.Height.max(1) as u32).min(fd.Height).max(1));
        let (mx, my) = (x - self.caps[ci].origin.0, y - self.caps[ci].origin.1);
        let s = GetDpiForWindow(self.surfs[i].hwnd).max(96) as f32 / 96.0;
        let shape_h = (self.surfs[i].shape_h.max(h as i32)) as u32;
        let (look, tone) = (self.surfs[i].look, self.surfs[i].tone.mix());
        let Plan { mut cb, level, margin } = match self.surfs[i].merge {
            // The lens and light follow the first shape; the second melts into it.
            Some(m) => {
                let (ax, ay, aw, ah, ar) = m.a;
                let (bx, by, bw, bh, br) = m.b;
                let mut p = plan(look, tone, aw.max(1) as u32, ah.max(1) as u32, ar, s);
                let (bwf, bhf) = (bw.max(0) as f32, bh.max(0) as f32);
                p.cb.cen = [(ax - x) as f32 + aw as f32 / 2.0, (ay - y) as f32 + ah as f32 / 2.0, (bx - x) as f32 + bwf / 2.0, (by - y) as f32 + bhf / 2.0];
                if bw > 0 && bh > 0 {
                    p.cb.two = [bwf / 2.0, bhf / 2.0, crate::ui::gfx::glass_corner(br, bwf, bhf), crate::ui::gfx::glass_exponent(br, bwf, bhf)];
                    p.cb.misc[0] = m.k * s;
                }
                p
            }
            None => plan(look, tone, w, shape_h, self.surfs[i].radius, s),
        };
        let ptr = self.surfs[i].ptr;
        if let Some((px, py)) = ptr.at {
            cb.ptr = [(px - x) as f32, (py - y) as f32, ptr.hover, ptr.press];
            cb.misc[2] = ptr.spread;
        }

        // Region to copy: the glass plus the margin it samples, padded to a multiple of 64
        // and kept inside the monitor (every texel of the copy is real screen content).
        let (nx0, ny0) = (mx - margin, my - margin);
        let (nw, nh) = (w + 2 * margin as u32, h + 2 * margin as u32);
        let need = RECT { left: nx0, top: ny0, right: nx0 + nw as i32, bottom: ny0 + nh as i32 };
        // Same frame, same blur, and what this render samples (kept inside the monitor) lies in
        // the copy the last render blurred: a glass that only moves or resizes (Dock
        // magnification, a panel blooming open, Spotlight's morph) runs the glass pass alone.
        let seq = self.caps[ci].seq;
        let reuse = self.surfs[i].blurred.filter(|b| {
            let (x0, y0) = (nx0.max(0), ny0.max(0));
            let (x1, y1) = ((nx0 + nw as i32).min(mw as i32), (ny0 + nh as i32).min(mh as i32));
            b.seq == seq && b.level == level && b.sigma == cb.blur[2].to_bits() && b.ox <= x0 && b.oy <= y0 && b.ox + b.w as i32 >= x1 && b.oy + b.h as i32 >= y1
        });
        let copy = match reuse {
            Some(b) => (b.ox, b.oy, b.w, b.h),
            None => {
                let keep = |last: u32, need: u32| if last >= need && last <= need + need / 2 + 128 { last } else { up(need, 64) };
                let (lw0, lh0) = self.surfs[i].region;
                let cw = keep(lw0, nw).min(mw);
                let ch = keep(lh0, nh).min(mh);
                self.surfs[i].region = (cw, ch);
                // Any extra room goes evenly to both sides.
                let ox = (nx0 - (cw as i32 - nw as i32) / 2).clamp(0, (mw - cw) as i32);
                let oy = (ny0 - (ch as i32 - nh as i32) / 2).clamp(0, (mh - ch) as i32);
                (ox, oy, cw, ch)
            }
        };
        // Mips down to the readings' and the adaptive average's level too (under 0.4% more memory).
        let mips = mip_count(level.max(cb.adapt[0] as u32), copy.2, copy.3);
        // Half-float frames: an advanced colour display.
        let white = (fd.Format == DXGI_FORMAT_R16G16B16A16_FLOAT).then(|| self.caps[ci].white.unwrap_or(1.0));
        Some(Area { ci, ftex, white, w, h, at: (mx, my), cb, level, mips, need, seq, reuse: reuse.is_some(), copy })
    }

    /// Glass `i`'s region copy for `a`: the pixels, their mips, and a reading of them when one is
    /// wanted (`waits` = only the reading: the glass isn't drawn from this copy).
    unsafe fn copy(&mut self, i: usize, a: &Area, waits: bool) -> Result<()> {
        let (ox, oy, cw, ch) = a.copy;
        (self.surfs[i].blurred, self.surfs[i].raw) = (None, None);
        ensure(&self.device, &mut self.surfs[i].src, cw, ch, a.mips).map_err(|e| Error::new(e.code(), format!("src {cw}x{ch} mips {}: {}", a.mips, e.message())))?;
        if let Some(white) = a.white {
            if let Err(e) = self.copy_sdr(i, a, white) {
                // This frame can't be converted here: ask for SDR frames from now on.
                if !self.note_lost(&e) && self.caps[a.ci].white.take().is_some() {
                    self.caps[a.ci].stop();
                    let _ = self.start_cap(a.ci);
                }
                return Err(e);
            }
        }
        let s = &mut self.surfs[i];
        let src = some(s.src.as_ref())?;
        if a.white.is_none() {
            let bx = D3D11_BOX { left: ox as u32, top: oy as u32, front: 0, right: ox as u32 + cw, bottom: oy as u32 + ch, back: 1 };
            self.ctx.CopySubresourceRegion(&src.tex, 0, 0, 0, 0, &a.ftex, 0, Some(&bx));
        }
        // Every level: the blur reads mip `level`, the adaptive legibility a coarse average.
        self.ctx.GenerateMips(&src.srv);
        s.raw = Some((a.seq, a.copy, a.mips));
        // Ambient motion: not with every render. (The frame that ends it is read again.)
        let calm = self.caps[a.ci].pace.rate().resting() && s.read_at.is_some_and(|t| t.elapsed() < READ_GAP);
        if !waits && (calm || (!s.track && (!s.tone.adaptive() || self.freeze))) {
            // What the glass shows was not read. The last reading still tells whether the next one
            // is news, unless it is under way and would come back as if it were about this picture.
            if !s.track || s.probe.busy() {
                s.watch.reset();
            }
            return Ok(());
        }
        // Before the blur writes into its level (the reading may use the same one).
        let in_copy = |r: RECT| RECT { left: r.left - ox, top: r.top - oy, right: r.right - ox, bottom: r.bottom - oy };
        let glass = RECT { left: a.at.0, top: a.at.1, right: a.at.0 + a.w as i32, bottom: a.at.1 + a.h as i32 };
        let spot = probe::spot(print_level(cw, ch), cw, ch, in_copy(a.need), in_copy(glass));
        // Desktop glass: only what no window hides.
        let (mx, my) = self.caps[a.ci].origin;
        let parts = if s.under { probe::parts(&spot, s.see.iter().map(|r| in_copy(shift(*r, -mx, -my)))) } else { Vec::new() };
        let ask = Ask { seq: a.seq, epoch: s.watch.epoch, waits, copy: a.copy };
        // The glass waits for it, or finds out whether it is light or dark: soon. Else the next
        // frame takes it along.
        let wait = if waits || !s.tone.known() { READ_WAIT } else { READ_LATE };
        match s.probe.ask(&self.device, &self.ctx, &src.tex, spot, parts, ask) {
            Ok(true) => {
                s.read_at = Some(Instant::now());
                self.stats.reads += 1;
                self.flush |= waits;
                self.schedule(wait);
            }
            // Both readings under way, or no staging texture: nothing is known about this
            // picture until the next one.
            other => {
                s.watch.reset();
                s.probe.again = other.is_ok();
            }
        }
        Ok(())
    }

    /// The same region of a half-float frame (advanced colour display), converted to SDR.
    unsafe fn copy_sdr(&mut self, i: usize, a: &Area, white: f32) -> Result<()> {
        if self.ps_sdr.is_none() {
            self.device.CreatePixelShader(blob("sdr")?, None, Some(&mut self.ps_sdr))?;
        }
        let ps = some(self.ps_sdr.clone())?;
        let src = some(self.surfs[i].src.as_ref())?;
        to_sdr(&self.device, &self.ctx, (&self.vs, &ps, &self.cbuf), &a.ftex, src, (a.copy.0, a.copy.1), white)
    }

    unsafe fn render_inner(&mut self, i: usize) -> Result<()> {
        let Some(a) = self.area(i) else { return Ok(()) };
        self.exclude_owned(i);
        // Its window moved over the same copy: the last readings were of another place.
        if a.reuse && self.surfs[i].need != a.need {
            self.surfs[i].watch.reset();
        }
        if self.surfs[i].under && self.surfs[i].need != a.need {
            // What windows leave of it is another area now.
            self.covers_at = None;
        }
        self.surfs[i].need = a.need;
        // (A reading may have copied this very area of this frame already.)
        if !a.reuse && self.surfs[i].raw != Some((a.seq, a.copy, a.mips)) {
            self.copy(i, &a, false)?;
        }
        let Area { mut cb, level, w, h, seq, reuse, at: (mx, my), copy: (ox, oy, cw, ch), .. } = a;

        let dev = self.device.clone();
        let ctx = self.ctx.clone();
        let surf = &mut self.surfs[i];
        // Error context, formatted only when something failed.
        fn at(what: &str) -> impl Fn(Error) -> Error + '_ {
            move |e: Error| Error::new(e.code(), format!("{what}: {}", e.message()))
        }
        let (lw, lh) = ((cw >> level).max(1), (ch >> level).max(1));
        if !reuse {
            ensure(&dev, &mut surf.tmp1, lw, lh, 1).map_err(at("tmp1"))?;
        }
        // The blurred result goes back into the copy's own mip `level` (exactly lw x lh, same
        // filter and clamp as a separate texture would have): no second scratch texture.
        let out = some(surf.src.as_mut())?.level_rtv(&dev, level).map_err(at("level view"))?;
        let (src, t1) = (some(surf.src.as_ref())?, some(surf.tmp1.as_ref())?);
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
        if !reuse {
            surf.raw = None;
            let sigma = cb.blur[2];
            upload(&cb)?;
            pass(&t1.rtv, &src.srv, &self.ps_blur, full(lw, lh));
            cb.blur = [0.0, 1.0 / lh as f32, sigma, 0.0];
            upload(&cb)?;
            pass(&out, &t1.srv, &self.ps_blur, full(lw, lh));
            surf.blurred = Some(Blurred { seq, ox, oy, w: cw, h: ch, level, sigma: sigma.to_bits() });
        }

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
            cb.blur = [lw as f32, lh as f32, 0.0, level as f32];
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
        // The monitor's refresh, at most `glass_fps` (90 Hz), on whole fractions of it.
        let at = |hz: f64| (10_000_000.0 / hz).round() as i64;
        assert_eq!(full_interval(60, 90), at(60.0));
        assert_eq!(full_interval(75, 90), at(75.0));
        assert_eq!(full_interval(165, 90), at(82.5));
        assert_eq!(full_interval(144, 90), at(72.0));
        assert_eq!(full_interval(120, 90), at(60.0));
        assert_eq!(full_interval(75, 60), at(60.0));
        assert_eq!(full_interval(165, 60), at(55.0));
        assert_eq!(full_interval(50, 60), at(50.0));
        assert_eq!(full_interval(144, 40), at(36.0));
        // Unknown refresh: 60.
        assert_eq!(full_interval(0, 60), at(60.0));
    }

    /// Turning from light to dark: the ends are the two looks, the way between has no jump, and the
    /// adaptive fill steps back where it changes sides.
    #[test]
    fn tone_blends_the_looks() {
        for look in [Look::Dock, Look::Bar, Look::Regular] {
            let at = |t: f32| plan(look, t, 400, 80, 24.0, 1.5).cb;
            let (l, d) = (plan_for(look, false, 400, 80, 24.0, 1.5).cb, plan_for(look, true, 400, 80, 24.0, 1.5).cb);
            assert!(at(0.0).fill == l.fill && at(1.0).fill == d.fill && at(1.0).mr == d.mr);
            assert!(at(0.5).adapt[3] < 1e-6);
            let mut last = at(0.0);
            for k in 1..=50 {
                let c = at(k as f32 / 50.0);
                for (x, y) in [(c.fill, last.fill), (c.mr, last.mr), (c.edge, last.edge), (c.lit, last.lit)] {
                    assert!(x.iter().zip(y).all(|(a, b)| (a - b).abs() < 0.05), "{look:?} {k}");
                }
                last = c;
            }
        }
    }

    /// The blur leaves level 0 (the sharp rim) alone wherever a sharp rim is asked for.
    #[test]
    fn sharp_rim_keeps_level_0() {
        for look in [Look::Dock, Look::Regular, Look::Large, Look::Bar] {
            for s in [1.0, 1.25, 1.5, 1.75, 2.0, 3.0] {
                let p = plan(look, 0.0, 400, 80, 24.0, s);
                assert!(p.cb.edge[0] == 0.0 || p.level > 0, "{look:?} at {s}");
            }
        }
        assert!(plan(Look::Regular, 0.0, 400, 300, 12.0, 1.0).cb.edge[0] > 0.0, "menus at 100% too");
    }

    /// A frame of an advanced colour display (linear, SDR white at 2.5 = 200 nits) comes out as
    /// the pixels an SDR display would have held, on the software renderer.
    #[test]
    fn hdr_frame_becomes_sdr() {
        unsafe {
            let (mut dev, mut ctx) = (None, None);
            if D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx)).is_err() {
                return;
            }
            let (dev, ctx) = (dev.unwrap(), ctx.unwrap());
            let white = 2.5f32;
            let lin = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
            // 260 x 2: the 256 encoded greys, then above white, far above, black and out of gamut.
            let (w, h) = (260usize, 2usize);
            let val = |x: usize| match x {
                0..=255 => lin(x as f32 / 255.0) * white,
                256 => white * 1.5,
                257 => 100.0,
                258 => 0.0,
                _ => -0.2,
            };
            let px: Vec<f32> = (0..w * h).flat_map(|i| [val(i % w), val(i % w), val(i % w), 1.0]).collect();
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w as u32,
                Height: h as u32,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let init = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr() as *const _, SysMemPitch: w as u32 * 16, SysMemSlicePitch: 0 };
            let mut frame = None;
            dev.CreateTexture2D(&desc, Some(&init), Some(&mut frame)).unwrap();
            let (mut vs, mut ps, mut cbuf) = (None, None, None);
            dev.CreateVertexShader(blob("vs").unwrap(), None, Some(&mut vs)).unwrap();
            dev.CreatePixelShader(blob("sdr").unwrap(), None, Some(&mut ps)).unwrap();
            let cd = D3D11_BUFFER_DESC { ByteWidth: std::mem::size_of::<Cb>() as u32, Usage: D3D11_USAGE_DYNAMIC, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32, MiscFlags: 0, StructureByteStride: 0 };
            dev.CreateBuffer(&cd, None, Some(&mut cbuf)).unwrap();
            // From x = 4 on: the copy's origin counts.
            let out = texture(&dev, 256, 2, 1).unwrap();
            to_sdr(&dev, &ctx, (&vs.unwrap(), &ps.unwrap(), &cbuf.unwrap()), &frame.unwrap(), &out, (4, 0), white).unwrap();
            let sd = D3D11_TEXTURE2D_DESC { Width: 256, Format: FORMAT, Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..desc };
            let mut st = None;
            dev.CreateTexture2D(&sd, None, Some(&mut st)).unwrap();
            let st = st.unwrap();
            ctx.CopyResource(&st, &out.tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
            let got = std::slice::from_raw_parts(m.pData as *const u8, 256 * 4);
            for x in 0..256usize {
                let want = match x + 4 {
                    v @ 0..=255 => v as i32,
                    256 | 257 => 255,
                    _ => 0,
                };
                assert!((got[x * 4 + 1] as i32 - want).abs() <= 1, "{x}: {} for {want}", got[x * 4 + 1]);
            }
            ctx.Unmap(&st, 0);
        }
    }
}
