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
//!   frames a second, desktop glass at 10 (`pace`), half of that on battery, with nobody at the
//!   PC or on a display without the Dock, and only where no window hides it (`cover`). After five
//!   minutes without input it is not followed at all until somebody is back (`wake`);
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
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::UI::Composition::*;

use crate::ui::backdrop::{self, Look};

mod adapter; // which GPU renders
mod cover; // which part of desktop glass no window hides
mod pace; // how often a capture wakes us
mod probe; // asynchronous readback: did what is under a glass change, how bright is it
mod tone; // small glass turning light or dark with what is behind it
mod wake; // tells that input is back while the picture is held

pub(crate) use adapter::create_device;
use cover::{overlap, shift, uncovered};
use pace::{due, rest_intervals, stretch, Pace, Rate};
use probe::{own_change, Ask, Own, Probe, Reading, Track, READ_LATE, READ_WAIT};
use tone::{Tone, Turn};

// ---------------------------------------------------------------- optics

/// How one kind of glass bends, blurs and catches light, as measured on macOS 27 (vault: Liquid
/// Glass Analysis §6). `d` = the shorter side of the shape in DIP: the lens follows the size, not
/// the corners. A pixel near the edge shows what lies `amount` further *inside*, so the backdrop
/// folds back on itself along the rim like in a thick pane; the centre isn't bent at all.
#[derive(Clone, Copy)]
struct Optics {
    /// Gaussian sigma of the backdrop blur (DIP).
    blur: f32,
    /// How far inside the outermost pixel looks, and how deep the lens reaches (DIP).
    amount: f32,
    zone: f32,
    /// Share of the unblurred backdrop at the rim, falling to none at the inner end of the lens.
    sharp: f32,
    /// Share of a wide, unbent blur laid into it (frosts big glass that holds text).
    frost: f32,
    /// The bright line along the top and bottom edge: how bright it is, how much of it is mixed in
    /// at the very edge, and how fast it fades toward the vertical sides (exponent of |n.y|).
    rim: (f32, f32, f32),
}

/// `t` = `glass_tint`: more of it frosts big glass more.
fn optics(look: Look, dark: bool, d: f32, t: f32) -> Optics {
    // Small glass is clear, big glass frosted.
    let big = ((d - 64.0) / 96.0).clamp(0.0, 1.0);
    let regular = Optics {
        blur: 1.2 + 2.8 * big,
        amount: (d / 2.0).min(60.0),
        zone: (d / 4.0).min(20.0),
        sharp: 0.5,
        frost: 0.8 * big * (0.35 + 1.2 * t).min(1.0),
        rim: (1.2, if dark { 0.17 } else { 0.13 }, 7.0),
    };
    match look {
        Look::Dock => Optics { blur: 1.0, amount: 0.18 * d, zone: 0.08 * d, frost: 0.0, rim: if dark { (0.83, 0.50, 2.7) } else { (1.0, 0.42, 2.7) }, ..regular },
        Look::Widget => Optics { blur: 1.0, frost: 0.0, rim: (0.95, 0.34, 4.0), ..regular },
        Look::Tile => Optics { blur: 2.0, amount: 80.0, zone: (0.225 * d).min(25.0), frost: 0.0, rim: (0.95, 0.30, 4.0), ..regular },
        // The menu bar has no edge.
        Look::Bar => Optics { blur: 3.5, amount: 0.0, zone: 1.0, sharp: 0.0, frost: 0.0, rim: (1.0, 0.0, 7.0) },
        _ => regular,
    }
}

/// The lens of a glass whose shorter side is `d` DIP, for pictures made on the CPU: how far inside its
/// edge looks and how deep it reaches (DIP), and its bright line (brightness, share, exponent of |n.y|).
pub fn lens(look: Look, dark: bool, d: f32) -> (f32, f32, (f32, f32, f32)) {
    let o = optics(look, dark, d, backdrop::tint());
    (o.amount, o.zone, o.rim)
}

/// Coloured edge (ADR-050): how much more than green the lens bends blue, and less red (share of
/// the bend). The bend is the largest at the rim and gone at the inner end of the band, so the
/// colours are too.
const PRISM: f32 = 0.30;
/// ... and how strong the light it splits shows along the rim (a plain wallpaper has nothing there
/// that could fringe).
const SHEEN: f32 = 0.80;

thread_local! {
    /// What the glass uses of it now: the bend and the sheen (0 = off; the renderer lives on the
    /// UI thread).
    static PRISM_NOW: Cell<(f32, f32)> = const { Cell::new((0.0, 0.0)) };
}

/// Switch the coloured edge (`glass_prism`); then call `GlassHost::set_dark`, which draws the glass
/// again.
pub fn set_prism(on: bool) {
    PRISM_NOW.with(|p| p.set(if on { (PRISM, SHEEN) } else { (0.0, 0.0) }));
}

/// `--liquid-render --prism K --sheen K`: other strengths, to judge by eye.
#[cfg(aroot_dev)]
pub fn try_prism(bend: f32, sheen: f32) {
    PRISM_NOW.with(|p| p.set((bend.clamp(0.0, 1.0), sheen.clamp(0.0, 1.0))));
}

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
        face: mix(l.face, d.face),
        rim: mix(l.rim, d.rim),
        fill: mix(l.fill, d.fill),
        lit: mix(l.lit, d.lit),
        edge: mix(l.edge, d.edge),
        adapt: [side[0], side[1], side[2], side[3] * (2.0 * tone - 1.0).abs()],
        ..l
    };
    Plan { cb, ..a }
}

fn plan_for(look: Look, dark: bool, w: u32, h: u32, radius: f32, s: f32) -> Plan {
    let short = w.min(h) as f32;
    let o = optics(look, dark, short / s, backdrop::tint());
    let radius = radius.clamp(0.0, short / 2.0);
    let (zone, amount) = ((o.zone * s).max(1.0), o.amount * s);
    let sigma = o.blur * s;
    // (The blur writes into its level, so a glass with a sharp rim blurs a coarser one as soon as
    // the blur is wide enough for it: level 0 then keeps the backdrop as it is.)
    let level: u32 = if sigma > 3.0 || (o.sharp > 0.0 && sigma >= SHARP_SIGMA) { ((sigma / 1.5).log2().floor() as u32).clamp(1, 4) } else { 0 };
    // The glass reads a blurred level above 0 through a cubic B-spline, which adds its own
    // spread (variance 1/3 texel²): the Gaussian makes up only the rest.
    let at_level = sigma / (1u32 << level) as f32;
    let at_level = if level > 0 { (at_level * at_level - 1.0 / 3.0).max(0.1).sqrt() } else { at_level };
    // (The bar has no edge to colour.)
    let (prism, sheen) = if look == Look::Bar { (0.0, 0.0) } else { PRISM_NOW.with(|p| p.get()) };
    // The lens looks inside: past the glass only where it is smaller than the bend, plus the blur.
    let margin = ((amount * (1.0 + prism) - short).max(0.0) + 3.0 * sigma + 2.0).ceil() as i32;
    let fx = backdrop::liquid_face(look, dark, short / s);
    let cb = Cb {
        dst: [0.0, 0.0, w as f32, h as f32],
        shape: [w as f32 / 2.0, h as f32 / 2.0, crate::ui::gfx::glass_corner(radius, w as f32, h as f32), crate::ui::gfx::glass_exponent(radius, w as f32, h as f32)],
        // (The lens's own corners are rounder than the shape's where it reaches deeper than them:
        // sharp ones would show a crease along the diagonal.)
        refr: [zone, amount, (1.25 * zone).max(radius).min(short / 2.0), 4.0 * s],
        src: [0.0; 4],
        face: [fx.black, fx.white, fx.sat, fx.limit],
        rim: [o.rim.0, o.rim.1, 0.95 * s, o.rim.2],
        fill: [fx.fill.r, fx.fill.g, fx.fill.b, fx.fill.a],
        blur: [0.0, 0.0, at_level, level as f32],
        adapt: [adapt_level(s) as f32, fx.target, if fx.darken { 1.0 } else { 0.0 }, fx.adapt],
        lit: [0.03, 0.0, 0.0, sheen],
        cen: [w as f32 / 2.0, h as f32 / 2.0, 0.0, 0.0],
        two: [0.0; 4],
        ptr: [0.0; 4],
        misc: [0.0, s, 0.0, 0.0],
        edge: [if level > 0 { o.sharp } else { 0.0 }, o.frost, if dark { 1.0 } else { 0.0 }, prism],
        neck: [0.0; 4],
        pour: [0.0; 4],
        trim: [0.0; 4],
    };
    Plan { cb, level, margin }
}

/// `plan` for glass pouring out of the Dock (`Pour`), in a window at `x`, `y`.
fn plan_pour(look: Look, tone: f32, m: &Pour, (x, y): (i32, i32)) -> Plan {
    let (x, y, s) = (x as f32, y as f32, m.s);
    let [bx, by, bw, bh] = m.body;
    let mut p = plan(look, tone, bw.round().max(1.0) as u32, bh.round().max(1.0) as u32, m.radius, s);
    let [px, py, pw, ph] = m.plate;
    p.cb.shape = [bw / 2.0, bh / 2.0, m.corner.0, m.corner.1];
    p.cb.cen = [bx - x + bw / 2.0, by - y + bh / 2.0, px - x + pw / 2.0, py - y + ph / 2.0];
    p.cb.two = [pw / 2.0, ph / 2.0, crate::ui::gfx::glass_corner(m.plate_r, pw, ph), crate::ui::gfx::glass_exponent(m.plate_r, pw, ph)];
    p.cb.neck = [m.neck[0] - x, m.neck[1] - y, m.neck[2] - x, m.neck[3] - y];
    p.cb.pour = [m.half, m.k.max(0.01), m.fade.max(0.01), 0.0];
    p.cb.misc[3] = m.join.max(0.01);
    p.cb.trim = [0.0, 0.0, 0.75 * s, m.contour * m.light];
    p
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
    float4 refr;  // lens: how deep it reaches, how far inside its rim looks, its corners' radius; width of the pointer's light (px)
    float4 src;   // glass origin in source texels; 1/source w, 1/source h
    float4 face;  // luma goes to black .. white, saturation, luma limit of bright backdrops
    float4 rim;   // the bright line: brightness, share at the edge, width (px), exponent of |n.y|
    float4 fill;  // straight-alpha fill
    float4 blur;  // blur: texel step (uv), sigma (texels), source mip; glass: blurred level's size, -, its mip
    float4 adapt; // mip of the local average, target luminance, 1 = darken / 0 = lighten, strength
    float4 lit;   // the bright line's soft tail; several pieces: how dark the screen around them is, how far that fades (px); coloured edge: strength of its sheen
    float4 cen;   // centre of the shape; centre of the second shape (px from the glass origin)
    float4 two;   // second shape: half w, half h, corner size, superellipse exponent (x 0 = none)
    float4 ptr;   // pointer (px from the glass origin), hover, press (0..1)
    float4 misc;  // blend width of the two shapes (px), DIP scale, press spread (0..1); pouring glass: blend width of shape and plate (px)
    float4 edge;  // sharp share at the rim; frost; 1 = dark glass; coloured edge: how much further blue bends than green
    // (Several pieces: `neck` = the middle and half size of the dimmed area.)
    float4 neck;  // pouring glass (`Pour`): the neck's end in the shape and the one in the plate (`two`)
    float4 pour;  // half width of the neck (below 0: parted), its blend width (0 = none), how deep it reaches into the plate (px), -
    float4 trim;  // pouring glass: -, -, the dark side line's width (px) and strength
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
//
// Deeper than a few pixels the normal turns into the one of a shape with rounder corners
// (`refr.z`): the lens reaches past the centre of small corners, where the outline's own normal
// jumps from one side to the other and would leave a crease.
float2 round_normal(float2 q, float2 hs, float2 own, float depth) {
    float2 d = abs(q) - hs + min(refr.z, min(hs.x, hs.y));
    float2 u = max(d, 0.0);
    float l = length(u);
    if (l < 1e-3) {
        return own;
    }
    float2 m = lerp(own, u / l * float2(q.x < 0.0 ? -1.0 : 1.0, q.y < 0.0 ? -1.0 : 1.0), smoothstep(0.0, 3.0 * misc.y, depth));
    return m / max(length(m), 1e-4);
}

// How deep the lens has it here: the outline's own depth at the edge, further in the one of that
// rounder shape (same reason).
float lens_depth(float2 q, float2 hs, float din) {
    float r = min(refr.z, min(hs.x, hs.y));
    float2 d = abs(q) - hs + r;
    float dl = length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - r;
    return lerp(din, -dl, smoothstep(0.0, refr.x, din));
}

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
        float o = (s - 1.0) * r / gl;
        n = round_normal(q, sh.xy, g / gl * sg, -o);
        return o;
    }
    float o = max(d.x, d.y) - r;
    n = round_normal(q, sh.xy, (d.x > d.y ? float2(1.0, 0.0) : float2(0.0, 1.0)) * sg, -o);
    return o;
}

// Two outlines melted together within k of each other, as `field` does.
float melt(float d1, float2 n1, float d2, float2 n2, float k, out float2 n) {
    float h = max(k - abs(d1 - d2), 0.0) / k;
    float2 m = lerp(n2, n1, saturate(0.5 + 0.5 * (d2 - d1) / k));
    n = m / max(length(m), 1e-4);
    return min(d1, d2) - h * h * k * 0.25;
}

// Glass pouring out of a plate: the shape and the plate (`two`) hardly melt into each other once
// they are apart (`misc.w`), only the neck between them does, into both. As it gets thinner than
// nothing it parts in the middle and the two cones left draw back. `open` = how much of the glass
// here is not just the plate, which its own glass draws: 0 along the plate's edge, fading out inside
// it (the deeper, the softer its sides), so one runs into the other.
// `ui::pour::Run::mouth` follows the same field along the plate's edge.
float poured(float2 p, out float2 n, out float open) {
    float2 n1, n2, na, nb;
    float d1 = outline(p - cen.xy, shape, n1);
    float d2 = outline(p - cen.zw, two, n2);
    float2 ab = neck.zw - neck.xy;
    float2 v = p - neck.xy;
    v -= ab * saturate(dot(v, ab) / max(dot(ab, ab), 1e-3));
    float l = length(v);
    float d = l - pour.x;
    float2 m = v / max(l, 1e-3);
    float a = melt(d1, n1, d, m, pour.y, na);
    float b = melt(d2, n2, d, m, pour.y * 1.25, nb);
    float f = melt(a, na, b, nb, misc.w, n);
    // No crease along the middle of the neck, where its two sides meet.
    float own = saturate(0.5 + 0.5 * (min(d1, d2) - d) / pour.y);
    n *= lerp(1.0, saturate(l / max(pour.x * 0.8, 1.0)), own);
    open = smoothstep(0.0, 2.0 * misc.y + 1.2 * max(-d2, 0.0), d2 - f) * smoothstep(-pour.z, 0.0, d2);
    return f;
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

static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);

// The face: bright backdrops are held back (`face.w`), then the luma goes to black .. white and the
// colour gets stronger, then the variant's fill. `backdrop::liquid_px` is its mirror on the CPU.
float3 tone(float3 c) {
    float y = dot(c, LUMA);
    float k = saturate(1.0 - y * (1.0 - face.w));
    c = k * y + k * (1.0 + 0.3 * (1.0 - k)) * (c - y);
    y = dot(c, LUMA);
    return lerp(saturate(face.x + (face.y - face.x) * y + face.z * (c - y)), fill.rgb, fill.a);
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
    // Several pieces of glass in one window: the screen around them is dimmed a little.
    float dim = 0.0;
    [branch] if (lit.y > 0.0) {
        dim = lit.y * (1.0 - smoothstep(0.0, lit.z, length(max(abs(p - neck.xy) - neck.zw, 0.0))));
    }
    if (refr.x <= 0.0) {
        return float4(0.0, 0.0, 0.0, dim);
    }
    // The shape may run past the bottom of the glass (`shape_h`); outside it the glass is clear,
    // antialiased over one pixel (the glass draws its own outline: no clip path to rebuild).
    float2 n;
    float din, rest = 0.0, open = 1.0;
    [branch] if (pour.y > 0.0) {
        din = -poured(p, n, open);
        // Its dark side line lies outside (the software chrome draws it for glass at rest).
        rest = trim.w * saturate(din + 0.5 + trim.z) * open * n.x * n.x;
    } else {
        din = -field(p, n);
    }
    float cover = saturate(din + 0.5) * open;
    if (cover + rest <= 0.0) {
        return float4(0.0, 0.0, 0.0, dim);
    }
    float deep = two.x > 0.0 || pour.y > 0.0 ? din : lens_depth(p - cen.xy, shape.xy, din);
    // Quarter-circle lens: nothing at its inner end, at the edge the backdrop from `refr.y` further
    // inside. Between the two the picture folds back on itself.
    float t = saturate(1.0 - deep / refr.x);
    float root = sqrt(max(1.0 - t * t, 1e-4));
    float2 off = -refr.y * (1.0 - root) * n;
    // blur.xy = size of the blurred level; the adaptive level's size follows from it.
    float2 uv = (p + off + src.xy) * src.zw;
    float3 c = backdrop(uv, blur.w, blur.xy);
    float3 avg = backdrop((p + src.xy) * src.zw, adapt.x, blur.xy * exp2(blur.w - adapt.x));
    // The rim shows the backdrop as it is, the blur takes over toward the centre. The lens squeezes it
    // along the normal: four reads over the texels one pixel covers, or thin lines would shimmer.
    [branch] if (edge.x * t > 0.0) {
        float2 w = n * clamp(abs(1.0 - refr.y / refr.x * t / root), 1.0, 8.0) * 0.25 * src.zw;
        float3 crisp = tex.SampleLevel(smp, uv - 1.5 * w, 0.0).rgb + tex.SampleLevel(smp, uv - 0.5 * w, 0.0).rgb
            + tex.SampleLevel(smp, uv + 0.5 * w, 0.0).rgb + tex.SampleLevel(smp, uv + 1.5 * w, 0.0).rgb;
        c = lerp(c, crisp * 0.25, edge.x * t);
    }
    // Coloured edge: glass bends blue more than green and red less, so what has contrast behind the
    // rim gets thin coloured fringes, and a plain backdrop stays as it is (the glass has no colour
    // of its own). Five steps through the spectrum: three alone show three separate pictures.
    [branch] if (edge.w * t > 0.0) {
        float2 st = off * edge.w * src.zw;
        float lv = blur.w > 0.5 ? 0.5 : 0.0;
        float3 mid = tex.SampleLevel(smp, uv, lv).rgb;
        float3 r1 = tex.SampleLevel(smp, uv - st, lv).rgb;
        float3 r0 = tex.SampleLevel(smp, uv - 0.5 * st, lv).rgb;
        float3 b0 = tex.SampleLevel(smp, uv + 0.5 * st, lv).rgb;
        float3 b1 = tex.SampleLevel(smp, uv + st, lv).rgb;
        float3 bent = float3((2.0 * r1.r + r0.r) / 3.0, (r0.g + 2.0 * mid.g + b0.g) / 4.0, (b0.b + 2.0 * b1.b) / 3.0);
        c = saturate(c + (bent - mid) * (blur.w > 0.5 ? edge.x * t : 1.0));
    }
    // Frost: a wide blur of what really lies here, unbent. Dark glass first loses what is brighter
    // than it, light glass what is darker, so text behind goes before colour does.
    [branch] if (edge.y > 0.0) {
        float wide = min(blur.w + 2.0, adapt.x);
        float3 b = smooth((p + src.xy) * src.zw, blur.xy * exp2(blur.w - wide), wide);
        float3 held = c - 0.9 * lerp(min(c - b, 0.0), max(c - b, 0.0), edge.z);
        c = lerp(c, lerp(held, b, 0.5), min(edge.y * 2.0, 1.0) * saturate(deep / refr.x));
        c = lerp(c, b, max(edge.y * 2.0 - 1.0, 0.0));
    }
    float3 o = tone(c);
    o = lerp(o, fill.rgb, need(tone(avg)));
    // The bright line along the top and the bottom, in the colour of the glass there; the vertical sides
    // have none (a dark line outside sets them off, `gfx::side_line`).
    float e = max(din, 0.0);
    float up = pow(max(abs(n.y), 1e-4), rim.w);
    float3 hue = o / max(max(o.r, max(o.g, o.b)), 0.05);
    float line_ = rim.y * exp(-(e * e) / (rim.z * rim.z)) + lit.x * exp(-e / (3.0 * misc.y));
    o = lerp(o, rim.x * lerp(1.0, hue, 0.45), saturate(line_ * up));
    // The pointer over interactive glass lights what is near it, the rim most; a press blooms from
    // the press point and spreads.
    float band = exp(-e / refr.w);
    float2 pp = p - ptr.xy;
    float r2 = dot(pp, pp);
    float hs = 40.0 * misc.y;
    float l = ptr.z * 0.10 * exp(-r2 / (2.0 * hs * hs)) * (0.3 + 0.7 * band);
    float ps = (24.0 + 24.0 * misc.z) * misc.y;
    l += ptr.w * 0.16 * exp(-r2 / (2.0 * ps * ps));
    o = 1.0 - (1.0 - saturate(o)) * (1.0 - saturate(l));
    // Coloured edge: the light in the rim is split up like mother-of-pearl: one soft line whose hue
    // drifts slowly along the outline (never stripes beside each other), brightest where light falls
    // from the upper left and the lower right.
    [branch] if (lit.w * band > 0.004) {
        // (From the middle of the shape: glass pouring out of the Dock is drawn by two windows.)
        float2 m = p - cen.xy;
        float w = cos((m.x - 0.6 * m.y - 5.0 * e) / (38.0 * misc.y));
        float3 pearl = lerp(float3(0.74, 0.60, 1.0), w > 0.0 ? float3(1.0, 0.64, 0.56) : float3(0.44, 0.88, 1.0), abs(w));
        float d = dot(n, float2(-0.70710678, -0.70710678));
        o = lerp(o, pearl, lit.w * (d > 0.0 ? d : -0.8 * d) * exp(-e / (1.7 * misc.y)));
    }
    // Half a code value of noise (interleaved gradient): soft glows and blurred gradients
    // don't band in 8 bits.
    o += (frac(52.9829189 * frac(dot(i.pos.xy, float2(0.06711056, 0.00583715)))) - 0.5) / 255.0;
    float a = cover + rest * (1.0 - cover);
    return float4(saturate(o) * cover, a + dim * (1.0 - a));
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Cb {
    dst: [f32; 4],
    shape: [f32; 4],
    refr: [f32; 4],
    src: [f32; 4],
    face: [f32; 4],
    rim: [f32; 4],
    fill: [f32; 4],
    blur: [f32; 4],
    adapt: [f32; 4],
    lit: [f32; 4],
    cen: [f32; 4],
    two: [f32; 4],
    ptr: [f32; 4],
    misc: [f32; 4],
    edge: [f32; 4],
    neck: [f32; 4],
    pour: [f32; 4],
    trim: [f32; 4],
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
    /// The pool of an earlier session that `frame` still belongs to (see `retire`).
    held: Option<Direct3D11CaptureFramePool>,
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
    /// Given back since then because no glass showed (`release`): glass that shows again starts it.
    released: Option<Instant>,
    /// Given back although glass shows: its picture is held (`Rate::Held`) until `retune` sees another
    /// rate. Nothing else starts it.
    parked: bool,
    /// Frame interval while glass here follows the screen (100 ns units): the monitor's own
    /// refresh, at most `glass_fps` (`full_interval`).
    full: i64,
    /// The same for ambient motion: (under the Dock, the bar and panels, under desktop glass), and how
    /// many times longer they are now (`pace::stretch`).
    rest: (i64, i64),
    calm: i64,
    /// `DISPLAY1`, for the log, and what happened here (`AROOT_DEBUG=1` "liquid stats" lines).
    name: String,
    stats: Stats,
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
/// every frame. (One look costs more than two renders: with ambient motion slowed down
/// further, on battery or with nobody there, it comes as much less often, `Engine::cover_ttl`.)
const COVER_TTL: Duration = Duration::from_millis(250);
/// Ambient motion: what is under a glass is read back this often at most (its brightness; whether
/// it changes at all where Windows reports the whole monitor), not with every render.
const READ_GAP: Duration = Duration::from_millis(200);
/// While ambient motion lasts, whether it stopped is looked at about this often.
const SETTLE_LOOK: Duration = Duration::from_millis(600);
/// The same at the full rate, for changes inside our own windows (`own_change`).
const OWN_GAP: Duration = Duration::from_millis(100);
/// The still of a capture nobody looks at is kept this long: a menu opened again or a Dock called
/// back right away shows it at once. Later the screen looks different anyway, and it is as big as the
/// display (16 MB at 2560x1600): the glass waits for the first frame instead.
const KEEP_STILL: Duration = Duration::from_secs(10);
/// A capture session that couldn't be started for a new rate is tried again after this long.
const RETRY: Duration = Duration::from_secs(1);
/// The most a smooth glass follows the screen (Hz), whatever the monitor runs at.
const SMOOTH_HZ: u32 = 90;
/// Rate used when the monitor's refresh is unknown.
const DEFAULT_HZ: u32 = 60;

/// The capture interval (100 ns units) for a monitor at `hz`: its refresh, at most `fps` (config
/// `glass_fps`, 15..=90). Above the cap the glass takes a whole fraction of the refresh (165 Hz ->
/// 82.5, 144 -> 72, 120 -> 60), so every glass frame lands on a display frame, unless that
/// fraction falls far below the cap (75 Hz capped at 60 stays 60, not 37.5). On whole fractions
/// the interval is a quarter of a refresh shorter, as in `rest_intervals`: a frame composed a
/// little early is not left for the next refresh. (It can't come sooner than on the refresh it is
/// meant for. The plain cap has none to land on: a shorter interval there would lift the rate.)
fn full_interval(hz: u32, fps: u32) -> i64 {
    let hz = if hz > 1 { hz } else { DEFAULT_HZ };
    let cap = fps.clamp(15, SMOOTH_HZ);
    let n = hz.div_ceil(cap);
    let even = hz as f64 / n as f64;
    let secs = if n == 1 || even * 3.0 >= cap as f64 * 2.0 { (n as f64 - 0.25) / hz as f64 } else { 1.0 / cap as f64 };
    (secs * 10_000_000.0).round() as i64
}

/// The refresh rate of monitor `mon` (Hz; 0 if unknown) and its device name.
fn monitor_hz(mon: HMONITOR) -> (u32, String) {
    unsafe {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(mon, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
            return (0, String::new());
        }
        let name = crate::util::from_wide(&mi.szDevice).trim_start_matches(r"\\.\").to_string();
        let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
        let hz = if EnumDisplaySettingsW(PCWSTR(mi.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm).as_bool() { dm.dmDisplayFrequency } else { 0 };
        (hz, name)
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
            Rate::Ambient => self.rest.0 * self.calm,
            Rate::Under => self.rest.1 * self.calm,
            Rate::Slow => SLOW,
            // (Runs no session.)
            Rate::Held => self.interval,
        }
    }

    /// Its place on the desktop (px).
    fn rect(&self) -> RECT {
        rect_of((self.origin.0, self.origin.1, self.size.Width, self.size.Height))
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
    /// session's first frame. (For `KEEP_STILL`, unless the glass still shows: `parked`.)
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
        self.close_pools();
        self.released = Some(Instant::now());
    }

    /// How long the still of a released capture is kept from now on (zero = no longer); None = there
    /// is none, or glass shows it.
    fn still_for(&self) -> Option<Duration> {
        let since = self.released.filter(|_| !self.parked && self.session.is_none() && self.frame.is_some())?;
        Some(KEEP_STILL.saturating_sub(since.elapsed()))
    }

    /// Holds a live capture frame (its pool must stay open).
    fn live(&self) -> bool {
        matches!(self.frame, Some((Some(_), _)))
    }

    /// `old` was replaced by a new session's pool. It is always closed, never just dropped: a
    /// dropped one keeps its Windows thread and about 15 handles for as long as Aroot runs. The
    /// one the held frame came from closes with that frame (`let_go`), any other right away.
    fn retire(&mut self, old: Direct3D11CaptureFramePool) {
        if self.live() && self.held.is_none() {
            self.held = Some(old);
        } else {
            let _ = old.Close();
        }
    }

    /// The held frame was closed: nothing needs an earlier session's pool any more.
    fn let_go(&mut self) {
        if let Some(p) = self.held.take() {
            let _ = p.Close();
        }
    }

    /// Both pools, once the held frame is closed.
    fn close_pools(&mut self) {
        self.let_go();
        if let Some(p) = self.pool.take() {
            let _ = p.Close();
        }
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
        self.close_pools();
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
    /// How often they were looked for in vain, and when last (`look_for_owned`).
    owned_looks: u32,
    owned_at: Option<Instant>,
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
    /// Something changed inside our own window over it since: ours, or behind it (`own_change`).
    doubt: bool,
    /// Two shapes melted into one glass (`place_merged`); None = the window's own shape.
    merge: Option<Merge>,
    tiles: Option<Tiles>,
    /// Pouring out of the Dock (`pour`): instead of all of these shapes.
    pour: Option<Pour>,
    /// Interactive glass: the pointer's light (`pointer`).
    ptr: Ptr,
    /// Its light or look took a step that isn't drawn yet (`step`, `settle`).
    lit: bool,
    /// Faded out at: its GPU resources are freed `KEEP_HIDDEN` later unless it shows again first
    /// (a menu or panel opened again right away doesn't build its surface and textures anew).
    hidden_at: Option<Instant>,
}

/// Look for the content windows a glass owns now? They are made after it, but before it first shows:
/// looked for with its first renders, then once a second at most. Some glass never has any (the
/// second shape of Spotlight, the neck of a pour), and it is the glass that renders every frame.
fn look_for_owned(looks: u32, since: Option<Duration>) -> bool {
    looks < 3 || since.is_none_or(|t| t >= Duration::from_secs(1))
}

/// How long a faded-out glass keeps its surface and textures.
const KEEP_HIDDEN: Duration = Duration::from_secs(2);
/// A capture started ahead (`warm`) is kept this long for the glass to come.
const WARM_FOR: Duration = Duration::from_millis(1200);

/// Two glass shapes in one window, melting together where they come within `k` DIP of each
/// other (a shape coming out of another one: Spotlight's results out of its field). Screen
/// pixels and corner radius.
#[derive(Clone, Copy, PartialEq)]
pub struct Merge {
    pub a: (i32, i32, i32, i32, f32),
    pub b: (i32, i32, i32, i32, f32),
    pub k: f32,
}

/// Several pieces of glass in one window, each with its own lens and light, over a screen dimmed a
/// little (Control Center). Pixels in the window; a piece: x, y, w, h and corner radius.
#[derive(Clone, PartialEq, Debug)]
pub struct Tiles {
    pub list: Vec<(i32, i32, i32, i32, f32)>,
    /// The dimmed area (x, y, w, h) and how far around it that fades out.
    pub area: (i32, i32, i32, i32),
    pub fade: f32,
}

/// How much darker the screen is around them (macOS 27; `backdrop::liquid_face`'s tile counts on it).
const TILES_DIM: f32 = 0.10;

impl Tiles {
    /// The passes over a glass whose shared constants are `base`: the dimmed screen first, then
    /// every piece (its rect in the window).
    fn passes(&self, base: &Cb, s: f32) -> Vec<(Cb, (i32, i32, u32, u32))> {
        let (ax, ay, aw, ah) = self.area;
        let mid = (ax as f32 + aw as f32 / 2.0, ay as f32 + ah as f32 / 2.0);
        let full = (0, 0, base.dst[2] as u32, base.dst[3] as u32);
        let at = |cb: Cb, x: i32, y: i32| Cb {
            src: [base.src[0] + x as f32, base.src[1] + y as f32, base.src[2], base.src[3]],
            blur: base.blur,
            neck: [mid.0 - x as f32, mid.1 - y as f32, aw as f32 / 2.0, ah as f32 / 2.0],
            lit: [cb.lit[0], TILES_DIM, self.fade.max(1.0), cb.lit[3]],
            ptr: [base.ptr[0] - x as f32, base.ptr[1] - y as f32, base.ptr[2], base.ptr[3]],
            misc: [0.0, cb.misc[1], base.misc[2], 0.0],
            ..cb
        };
        let mut v = vec![(at(Cb { refr: [0.0; 4], ..*base }, 0, 0), full)];
        v.extend(self.list.iter().filter(|r| r.2 > 1 && r.3 > 1).map(|&(x, y, w, h, r)| (at(plan(Look::Tile, 1.0, w as u32, h as u32, r, s).cb, x, y), (x, y, w as u32, h as u32))));
        v
    }
}

/// Glass pouring out of the Dock's plate (`ui::pour`): the shape, the plate and the neck that joins
/// them. Screen pixels; fractions count, so it moves evenly.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Pour {
    /// The shape now: x, y, w, h, and the size and exponent of its corners (`gfx::glass_corner`).
    pub body: [f32; 4],
    pub corner: (f32, f32),
    /// The corner radius its lens follows.
    pub radius: f32,
    /// The Dock's plate and its corner radius.
    pub plate: [f32; 4],
    pub plate_r: f32,
    /// The neck's end in the shape and its end in the plate (x, y each), its half width (below 0 =
    /// parted: what is left of it draws back into both) and how far it melts into them.
    pub neck: [f32; 4],
    pub half: f32,
    pub k: f32,
    /// How far the shape and the plate melt into each other themselves.
    pub join: f32,
    /// How deep into the plate this glass reaches while it turns into the Dock's.
    pub fade: f32,
    /// How much of the dark line outside its sides the shader draws (the software chrome of the content
    /// takes over), and how dark that is (`gfx::side_dark`).
    pub light: f32,
    pub contour: f32,
    /// Display scale of the Dock (a window just moved to another display can still have the old one).
    pub s: f32,
}

/// The pointer over interactive glass: where (screen pixels; the last place while fading out),
/// how much it hovers and presses (eased toward the targets by `Engine::ease`), and how far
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
    /// How often the windows over desktop glass were looked at (`AROOT_DEBUG=1`).
    looks: u32,
    /// The displays the window that moves was on when captures last hurried for it (`moved`).
    hurried: Vec<HMONITOR>,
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
    /// When `presence` last looked.
    presence_at: Option<Instant>,
    /// The pointer light of interactive glass and the light/dark change of small glass ease with the
    /// app's animation frames (`step`); where those don't run (developer tools), on this timer.
    /// Both only while something changes; when the last step was.
    easing: bool,
    ptr_timer: usize,
    ptr_last: Option<Instant>,
    /// Glass is about to come up on this monitor: its capture runs already, until then at most
    /// (see the free `warm`).
    warm: Option<(HMONITOR, Instant)>,
}

/// What one display's capture and its glass did since the last report (`at`).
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
    /// Capture sessions started (rate changes, glass that showed again).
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
    /// Lost twice in a row: off until somebody starts it.
    static GAVE_UP: Cell<bool> = const { Cell::new(false) };
    /// The last reason `start` failed (logged once, not on every display change).
    static START_ERR: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Render failures in a row (not device loss) before a glass stops trying until it is placed.
const FAIL_MAX: u32 = 5;

/// `app::WM_APP_LIQUID_LOST` WPARAM: restart the engine, then recover the glass hosts.
pub const LOST_RESTART: usize = 0;
/// `app::WM_APP_LIQUID_LOST` WPARAM: only recover the glass hosts (DWM glass), no restart.
pub const LOST_RECOVER: usize = 1;

/// Window `hwnd` starts moving or comes to the front: what lies under the glass of its display (or
/// displays) is about to change. Captures there that slowed down (`pace`: ambient motion, or quiet
/// under the glass) go back to the full rate now, instead of up to half a second late, when their
/// slow frames show the window. The other displays keep their pace. No new session while a
/// capture already runs at full rate.
pub fn hurry(hwnd: HWND) {
    with(|e| e.hurry(place_of(hwnd), true));
}

/// Window `hwnd` moved (every location event): like `hurry` with the first one of a burst (`start`),
/// then again only for a display it comes to on its way.
pub fn moved(hwnd: HWND, start: bool) {
    with(|e| e.hurry(place_of(hwnd), start));
}

/// Where a window is, for `hurry`; None = on no display (minimized, gone) or on all of them (the
/// desktops slide). The desktop itself reaches over every display while nothing on any of them
/// moves: the display with the pointer (somebody clicked there).
fn place_of(hwnd: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe {
        if crate::system::sysinfo::is_desktop_switcher(hwnd) {
            return None;
        }
        if crate::system::sysinfo::is_shell_window(hwnd) {
            let mut p = POINT::default();
            return GetCursorPos(&mut p).ok().map(|_| RECT { left: p.x, top: p.y, right: p.x + 1, bottom: p.y + 1 });
        }
        GetWindowRect(hwnd, &mut r).ok().filter(|_| !MonitorFromRect(&r, MONITOR_DEFAULTTONULL).is_invalid()).map(|_| r)
    }
}

/// Which of `displays` (those with a capture) the window at `r` is on: without its invisible borders,
/// which reach a few px over the edge of a maximized window's display. Not known where: all.
fn concerned(displays: &[RECT], r: Option<RECT>) -> Vec<usize> {
    let Some(r) = r else { return (0..displays.len()).collect() };
    let edge = 16.min((r.right - r.left) / 4).min((r.bottom - r.top) / 4).max(0);
    let r = RECT { left: r.left + edge, top: r.top + edge, right: r.right - edge, bottom: r.bottom - edge };
    (0..displays.len()).filter(|&i| overlap(&displays[i], &r)).collect()
}

/// On battery? (Read with the energy saver whenever Windows reports a power change,
/// `backdrop::refresh_solid`.)
static BATTERY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The power source changed: ambient motion is followed at half its rate on battery.
pub fn set_battery(on: bool) {
    if BATTERY.swap(on, std::sync::atomic::Ordering::Relaxed) != on {
        with(|e| e.presence());
    }
}

/// How long nobody has touched the PC.
fn idle_for() -> Duration {
    let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        if !GetLastInputInfo(&mut li).as_bool() {
            return Duration::ZERO;
        }
        // (Half the counter's range and more: input newer than the tick just read.)
        let ms = windows::Win32::System::SystemInformation::GetTickCount().wrapping_sub(li.dwTime) as i32;
        Duration::from_millis(ms.max(0) as u64)
    }
}

/// Something reached us that can mean somebody is back (a window event, the clock's minute): while a
/// picture is held, look whether there was input since. Else one flag is read.
pub fn input_back() {
    if wake::waiting() && idle_for() < Duration::from_secs(60) {
        input_seen();
    }
}

/// There was input: held pictures are followed again, at full rate from here.
fn input_seen() {
    with(|e| e.back());
}

/// One animation frame of the glass that turns light or dark or carries the pointer's light: every
/// value takes its step. Returns where one can see that. What of it the frame doesn't draw anyway,
/// `settle` draws at its end: one render per glass and frame.
pub fn step() -> Vec<RECT> {
    with(|e| {
        if !e.easing {
            return Vec::new();
        }
        e.easing = e.ease();
        e.surfs.iter().filter(|s| s.lit && s.opacity > 0.0).map(|s| rect_of(s.rect)).collect()
    })
    .unwrap_or_default()
}

/// The end of that frame (see `step`). true = the glass needs another one.
pub fn settle() -> bool {
    with(|e| {
        e.draw_lit();
        e.easing
    })
    .unwrap_or(false)
}

/// The session was unlocked: captures can have ended or hold a black frame, and the device can be
/// gone without any render having noticed. Every capture starts again and all glass is drawn from
/// its first frame. Event-driven only (`app::glass_glue`).
pub fn rearm() {
    with(|e| e.rearm());
}

thread_local! {
    /// Nobody sees the screen (`pause`).
    static PAUSED: Cell<bool> = const { Cell::new(false) };
}

/// The session was locked (true): every capture ends and none starts, also in a renderer that is
/// started meanwhile; the glass keeps its last picture. Back (false), `rearm` must follow.
pub fn pause(on: bool) {
    PAUSED.with(|p| p.set(on));
    if on {
        with(|e| e.sync_caps());
    }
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
        GAVE_UP.with(|g| g.set(true));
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

/// Will `start` work, as far as known? (Not on a Windows it can't run on, after a start that
/// failed, or once it was given up.) For what is only worth doing without Liquid Glass.
pub fn expected() -> bool {
    capture_ok() != Some(false) && !GAVE_UP.with(|g| g.get()) && START_ERR.with(|s| s.borrow().is_empty())
}

/// Start the renderer (`fps` = frame cap for what is behind the glass). `freeze` = test mode,
/// see `Engine::freeze`. false = not available here (old Windows, no GPU): DWM glass is used.
pub fn start(comp: &Compositor, fps: u32, freeze: bool) -> bool {
    PARAMS.with(|p| *p.borrow_mut() = Some((comp.clone(), fps, freeze)));
    GAVE_UP.with(|g| g.set(false));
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
        // The Dock's pictures live on this device (ADR-049).
        crate::ui::dock::comp::release();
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
            // (A look at every window for desktop glass elsewhere: not with each frame of a Dock
            // that magnifies, only when this glass's own capture is missing.)
            let s = &e.surfs[i];
            if s.under {
                e.covers_at = None;
                e.sync_caps();
            } else if s.opacity > 0.0 && s.mon.is_some_and(|m| e.cap_index(m).is_none_or(|c| e.caps[c].session.is_none())) {
                e.sync_caps();
            }
            e.stir(i);
            e.render(i);
        }
    });
}

/// Glass comes up on the display `r` in a moment (the Dock is being called there): its capture
/// starts now, so the glass shows that display from its first frame. Given back when nothing came.
pub fn warm(r: RECT) {
    with(|e| {
        if e.freeze || e.failed {
            return;
        }
        let mon = unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST) };
        let new = e.warm.is_none_or(|w| w.0 != mon);
        e.warm = Some((mon, Instant::now() + WARM_FOR));
        if let Some(ci) = e.cap_index(mon).filter(|c| e.caps[*c].parked) {
            e.caps[ci].pace.stir(Instant::now());
            e.retune(ci);
        }
        if new {
            e.sync_caps();
        }
        e.schedule(WARM_FOR);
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
                e.surfs[i].owned_looks = 0;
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
            e.ptr_timer = if e.ease() { id } else { 0 };
            if e.ptr_timer == 0 {
                let _ = KillTimer(None, id);
            }
            e.draw_lit();
        } else {
            let _ = KillTimer(None, id);
        }
    });
}

/// The pointer over interactive glass (`hwnd`'s): at `at` (screen pixels; None = it left),
/// pressed or not. The light eases in and out on its own; each change renders the glass pass
/// alone (the blurred copy is reused), at most once per animation frame.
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

/// Several pieces of glass in one window (see `Tiles`; `GlassHost::place_tiles`). None = the window's
/// own shape again. `render` = draw it now.
pub fn tiles(hwnd: HWND, t: Option<Tiles>, render: bool) {
    with(|e| {
        if let Some(i) = e.find(hwnd) {
            if e.surfs[i].tiles != t {
                e.surfs[i].tiles = t;
                if render {
                    e.stir(i);
                    e.render(i);
                }
            }
        }
    });
}

/// The glass pours out of the Dock (see `Pour`): the window shows the part of it that lies over it.
/// None = its own shape again. `render` = draw it now.
pub fn pour(hwnd: HWND, p: Option<Pour>, render: bool) {
    with(|e| {
        if let Some(i) = e.find(hwnd) {
            if e.surfs[i].pour != p {
                e.surfs[i].pour = p;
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
    EXTRA.with(|x| {
        let mut x = x.borrow_mut();
        x.retain(|h| unsafe { IsWindow(Some(*h)).as_bool() });
        x.push(hwnd);
    });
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
        adapter::log_displays();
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
            looks: 0,
            hurried: Vec::new(),
            covers_at: None,
            recheck: false,
            flush: false,
            cursor: (i32::MIN, i32::MIN),
            pend_timer: 0,
            pend_due: None,
            retry: None,
            presence_at: None,
            easing: false,
            ptr_timer: 0,
            ptr_last: None,
            warm: None,
        })
    }

    fn close(mut self) {
        wake::wait(false);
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
                    owned_looks: 0,
                    owned_at: None,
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
                    doubt: false,
                    merge: None,
                    tiles: None,
                    pour: None,
                    ptr: Ptr::default(),
                    lit: false,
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
        // Windows that are gone (their handles can be another window's one day).
        self.excluded.retain(|h| unsafe { IsWindow(Some(*h)).as_bool() });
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
    /// created after the host, so they are looked for more than once, `look_for_owned`).
    fn exclude_owned(&mut self, i: usize) {
        let s = &mut self.surfs[i];
        if s.owned_done || self.freeze || !look_for_owned(s.owned_looks, s.owned_at.map(|t| t.elapsed())) {
            return;
        }
        s.owned_looks = s.owned_looks.saturating_add(1);
        s.owned_at = Some(Instant::now());
        let host = s.hwnd;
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
            let s = &mut self.surfs[i];
            // Out of sight on its way (the Dock called to another display): neither the other
            // display's picture nor the look it had there come along.
            if s.mon.is_some() && s.opacity <= 0.0 {
                s.free();
                s.tone.forget();
            }
            s.mon = Some(mon);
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
            let released = s.mon.and_then(|m| self.cap_index(m)).map(|ci| &self.caps[ci]).is_some_and(|c| c.session.is_none() && c.released.is_some() && !c.parked);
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
        self.looks += 1;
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
        let warm = self.warm.filter(|w| now < w.1 && !self.freeze).map(|w| w.0);
        if let Some(m) = warm.filter(|m| !wanted.contains(m)) {
            wanted.push(m);
        }
        if PAUSED.with(|p| p.get()) {
            wanted.clear();
        }
        // A capture nobody looks at gives back its session and frame pool (`Cap::release`);
        // one for a monitor without any glass (or with no glass attached at all) goes whole.
        if !self.freeze || self.surfs.is_empty() {
            let (dev, ctx) = (self.device.clone(), self.ctx.clone());
            let surfs = &self.surfs;
            self.caps.retain(|c| surfs.iter().any(|s| s.mon == Some(c.mon)) || warm == Some(c.mon));
            for c in &mut self.caps {
                if wanted.contains(&c.mon) {
                    continue;
                }
                if std::mem::take(&mut c.parked) {
                    // Its glass went meanwhile: like any other released one from here.
                    c.released = Some(now);
                } else if c.session.is_some() || c.pool.is_some() {
                    c.release(&dev, &ctx);
                }
            }
            if let Some(wait) = self.caps.iter().filter_map(|c| c.still_for()).min() {
                self.schedule(wait);
            }
        }
        self.sync_wake();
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
            if c.session.is_none() && !c.parked && !(self.freeze && c.frame.is_some()) {
                self.caps[ci].pace = Pace::new(now);
                if let Err(e) = self.start_cap(ci) {
                    crate::util::log(&format!("liquid glass: capture start failed: {e:?}"));
                }
            }
        }
    }

    /// Content is about to move at `r` (see the free `hurry` and `moved`): captures there that slowed
    /// down follow the screen at full rate again, and which windows lie over desktop glass is
    /// looked at anew (the window order counts everywhere).
    fn hurry(&mut self, r: Option<RECT>, start: bool) {
        let rects: Vec<RECT> = self.caps.iter().map(|c| c.rect()).collect();
        let on = concerned(&rects, r);
        let was = std::mem::take(&mut self.hurried);
        for &ci in &on {
            let mon = self.caps[ci].mon;
            self.hurried.push(mon);
            if start || !was.contains(&mon) {
                self.covers_at = None;
                self.caps[ci].pace.stir(Instant::now());
                self.retune(ci);
            }
        }
        if start {
            self.covers_at = None;
        }
    }

    fn cover_ttl(&self) -> Duration {
        COVER_TTL * self.caps.iter().map(|c| c.calm).max().unwrap_or(1) as u32
    }

    /// The display the Dock is on (or was last): glass on another one is followed more slowly.
    fn dock_mon(&self) -> Option<HMONITOR> {
        self.surfs.iter().find(|s| s.look == Look::Dock && !s.under).and_then(|s| s.mon)
    }

    /// How many times longer the ambient intervals of `mon` are now.
    fn calm(&self, mon: HMONITOR, idle: Duration) -> i64 {
        stretch(BATTERY.load(std::sync::atomic::Ordering::Relaxed), idle, self.dock_mon().is_some_and(|m| m != mon))
    }

    /// How much slower ambient motion is followed right now, and whether it still is with nobody
    /// there: read when a capture comes to rest, with the frames that come after that (now and
    /// then), with each look at whether the motion goes on, and when the power source changes. No
    /// timer of its own.
    fn presence(&mut self) {
        let (now, idle) = (Instant::now(), idle_for());
        self.presence_at = Some(now);
        for ci in 0..self.caps.len() {
            let calm = self.calm(self.caps[ci].mon, idle);
            if std::mem::replace(&mut self.caps[ci].calm, calm) != calm && self.caps[ci].pace.rate().resting() {
                self.retune(ci);
            }
            if self.caps[ci].session.is_some() && !self.freeze && !held_full() && self.caps[ci].pace.hold(now, idle) {
                self.park(ci);
            }
        }
    }

    /// Nobody is there: capture `ci` ends and its glass keeps the picture it has. (A still of the
    /// frame stays, so that glass that is touched draws at once.)
    fn park(&mut self, ci: usize) {
        if !wake::wait(true) {
            // Nobody would tell when to go on.
            self.caps[ci].pace.stir(Instant::now());
            return;
        }
        // Desktop glass that left the last change for a later frame: there is none.
        for i in 0..self.surfs.len() {
            if self.surfs[i].late && self.surfs[i].mon == Some(self.caps[ci].mon) && self.seen(i) {
                self.render(i);
            }
        }
        let c = &mut self.caps[ci];
        c.release(&self.device, &self.ctx);
        c.parked = true;
        if crate::util::debug() {
            crate::util::log(&format!("liquid: nobody there, picture held on {}", c.name));
        }
    }

    /// Input is waited for only while a picture is held.
    fn sync_wake(&self) {
        if wake::waiting() && !self.caps.iter().any(|c| c.parked) {
            wake::wait(false);
        }
    }

    /// Somebody is there again: what was held is followed at full rate from here.
    fn back(&mut self) {
        for ci in 0..self.caps.len() {
            if self.caps[ci].parked {
                self.caps[ci].pace.stir(Instant::now());
                self.retune(ci);
            }
        }
        self.sync_wake();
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
        if c.pace.seen(now, top, under, own).resting() && !was.resting() {
            if held_full() {
                c.pace.stir(now);
            } else {
                self.presence();
            }
        } else if self.presence_at.is_none_or(|t| now.duration_since(t) >= SETTLE_LOOK) && !c.pace.stirred(now) {
            // (One question to Windows; the slow rate has no timer that would ask it.)
            self.presence();
        }
        if self.caps[ci].pace.watched() {
            // Notices when the motion stops (`flush_pending`).
            self.schedule(SETTLE_LOOK);
        }
        self.retune(ci);
    }

    /// Capture `ci`'s session runs at the interval its pace asks for (a new session if not: the
    /// rate is fixed per session).
    fn retune(&mut self, ci: usize) {
        let c = &mut self.caps[ci];
        let still = if c.parked { c.pace.rate() == Rate::Held } else { c.session.is_none() || c.wanted() == c.interval };
        if self.freeze || still {
            return;
        }
        c.stop();
        c.parked = false;
        self.sync_wake();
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
            // The old item may belong to a display path that is gone. (Also of a capture that was
            // given back, by `pause` too: `sync_caps` below starts it from this item.)
            let fresh = unsafe { self.new_cap(self.caps[ci].mon) };
            let c = &mut self.caps[ci];
            let ran = c.session.is_some();
            c.stop();
            c.pace = Pace::new(Instant::now());
            c.parked = false;
            if let Ok(mut f) = fresh {
                std::mem::swap(&mut c.item, &mut f.item);
                (c.origin, c.full, c.rest, c.white) = (f.origin, f.full, f.rest, f.white);
            }
            if !ran {
                continue;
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
        let (hz, name) = monitor_hz(mon);
        let full = full_interval(hz, self.fps);
        Ok(Cap {
            mon,
            origin: (mi.rcMonitor.left, mi.rcMonitor.top),
            size: item.Size()?,
            item,
            pool: None,
            held: None,
            session: None,
            frame: None,
            pace: Pace::new(Instant::now()),
            interval: full,
            fresh: false,
            released: None,
            parked: false,
            full,
            rest: rest_intervals(if hz > 1 { hz } else { DEFAULT_HZ }, full),
            calm: self.calm(mon, idle_for()),
            name,
            stats: Stats::default(),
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
            crate::util::log(&format!("liquid: capture started on {}, {:?}, interval {} us", c.name, c.pace.rate(), interval / 10));
        }
        c.stats.sessions += 1;
        c.interval = interval;
        c.pace.started(Instant::now());
        c.fresh = true;
        c.released = None;
        if let Some(old) = c.pool.replace(pool) {
            c.retire(old);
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
        let report = crate::util::debug() && self.caps[ci].stats.at.is_some_and(|t| now.duration_since(t).as_secs() >= 5);
        let sample = if report { format!("{:?}", dirty.iter().take(4).map(|d| (d.left, d.top, d.right, d.bottom)).collect::<Vec<_>>()) } else { String::new() };
        // Changes that lie entirely inside one of our own windows are our own redraws (DWM
        // reports them although those windows are not in the frame): re-rendering on them would
        // loop forever.
        let (ox, oy) = self.caps[ci].origin;
        let size = self.caps[ci].size;
        let reported = !dirty.is_empty();
        let ours = self.drop_own(&mut dirty, (ox, oy), size);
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
        let st = &mut self.caps[ci].stats;
        st.frames += 1;
        st.ambient += rate.resting() as u32;
        st.slow += (rate == Rate::Slow) as u32;
        st.own += own as u32;
        st.wide += wide as u32;
        if report {
            self.report(ci, now, rate, &sample);
        }
        self.caps[ci].stats.at.get_or_insert(now);
        // The first live frame (none held, or only the still of a released capture).
        let first = !self.caps[ci].live();
        if let Some((Some(old), _)) = self.caps[ci].frame.replace((Some(f.clone()), tex)) {
            let _ = old.Close();
        }
        self.caps[ci].let_go();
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
        let (tick, every) = (self.caps[ci].interval, self.caps[ci].rest.1 * self.caps[ci].calm);
        // How old a look at the windows over desktop glass may be (see `COVER_TTL`).
        let look = if self.caps[ci].pace.stirred(now) { now } else { now.checked_sub(self.cover_ttl()).unwrap_or(now) };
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
        let mut visible = self.warm.is_some_and(|w| w.0 == mon && now < w.1);
        for i in 0..self.surfs.len() {
            let s = &self.surfs[i];
            if s.mon != Some(mon) || s.opacity <= 0.0 {
                continue;
            }
            let near = wide || dirty.iter().any(|d| overlap(d, &s.need));
            // Or only something inside our own window over it: our redraw, or not (`own_change`).
            let mut ours_near = !near && !self.freeze && ours.iter().any(|d| overlap(d, &s.need));
            let mut hit = s.stale || s.late || first || s.surface.is_none() || near;
            let shown = self.freeze || unsafe { IsWindowVisible(s.hwnd).as_bool() };
            // Desktop glass: a change near it may be a window over it (the capture shows that
            // window, not the wallpaper): looked at only then. What changes under windows alone is
            // not seen, nothing is while they cover all of it, and then it holds no capture; the
            // next change there (a window leaving) looks again.
            if s.under && !self.freeze && shown && (hit || ours_near || s.covered) {
                self.look_covers(look);
                let s = &mut self.surfs[i];
                let seen = !s.covered && (wide || dirty.iter().any(|d| s.see.iter().any(|r| overlap(&shift(*d, ox, oy), r))));
                if near && !seen {
                    s.missed = true;
                    self.caps[ci].stats.hidden += 1;
                    // Left out on the word of an older look: looked at again soon.
                    if self.covers_at.is_some_and(|t| t < now) {
                        self.recheck = true;
                        self.schedule(self.cover_ttl());
                    }
                }
                let s = &self.surfs[i];
                if s.covered {
                    continue;
                }
                hit = seen || s.stale || s.late || first || s.surface.is_none();
                ours_near &= ours.iter().any(|d| s.see.iter().any(|r| overlap(&shift(*d, ox, oy), r)));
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
            if ours_near && !hit {
                match self.own_change(i, now) {
                    Own::Draw => hit = true,
                    Own::Read => self.check(i),
                    Own::Later(wait) => {
                        self.surfs[i].doubt = true;
                        self.schedule(wait);
                    }
                }
            }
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
                self.caps[ci].stats.waits += 1;
                continue;
            }
            if quiet {
                self.caps[ci].stats.same += 1;
                self.check(i);
                continue;
            }
            (top, under) = (top | !s.under, under | s.under);
            self.surfs[i].track = (wide || ours_near) && !self.freeze;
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
            if self.caps[ci].pace.watched() {
                self.schedule(SETTLE_LOOK);
            }
            return;
        }
        // Slower while the changes are elsewhere or just go on by themselves; full rate again on the
        // first one that reaches glass, or when somebody touches it.
        // (Not our own after all when glass was drawn for it.)
        self.paced(ci, now, (top, under), own && !top && !under);
    }

    /// What glass `i` does about a change inside our own window over it.
    fn own_change(&self, i: usize, now: Instant) -> Own {
        let s = &self.surfs[i];
        let resting = s.mon.and_then(|m| self.cap_index(m)).is_some_and(|ci| self.caps[ci].pace.rate().resting());
        own_change(s.watch.moves(), s.work.map(|t| now.saturating_duration_since(t)), if resting { READ_GAP } else { OWN_GAP })
    }

    /// Take the changes out of `dirty` (px on a monitor of `size` at `ox`, `oy`) that lie entirely
    /// inside one of our own windows, and return them. The glass's own place is known; the windows it
    /// carries are asked for only when a change is left over.
    fn drop_own(&self, dirty: &mut Vec<RECT>, (ox, oy): (i32, i32), size: SizeInt32) -> Vec<RECT> {
        let mut owned: Option<Vec<RECT>> = None;
        let mine = |d: &mut RECT| {
            if wide(std::slice::from_ref(d), size.Width, size.Height) {
                return false;
            }
            let d = shift(*d, ox, oy);
            if self.surfs.iter().any(|s| s.opacity > 0.0 && cover::within(&d, &rect_of(s.rect)) && unsafe { IsWindowVisible(s.hwnd).as_bool() }) {
                return true;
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
            owned.iter().any(|o| cover::within(&d, o))
        };
        dirty.extract_if(.., mine).collect()
    }

    /// The "liquid stats" line of capture `ci` (`AROOT_DEBUG=1`), with its first frame 5 s or more
    /// after the last one. `sample` = some of that frame's changed rectangles, our own included.
    fn report(&mut self, ci: usize, now: Instant, rate: Rate, sample: &str) {
        let pools = self.caps.iter().map(|c| c.pool.is_some() as u32 + c.held.is_some() as u32).sum::<u32>();
        let looks = std::mem::take(&mut self.looks);
        let c = &mut self.caps[ci];
        let s = std::mem::replace(&mut c.stats, Stats { at: Some(now), ..Stats::default() });
        let secs = s.at.map_or(0.0, |t| now.duration_since(t).as_secs_f32());
        crate::util::log(&format!(
            "liquid stats {}: {secs:.1} s, now {rate:?} every {:.1} ms (x{}), {:.1} frames/s, {:.1} renders/s; {} frames ({} full rate, {} ambient, {} slow; {} own redraw only, {} full-screen dirty); {} renders ({} ambient), {} readings; not drawn: {} unchanged, {} left for the next frame, {} under a window; {} sessions started; all displays: {looks} looks at windows, {pools} frame pools; dirty {sample}",
            c.name,
            c.interval as f64 / 10_000.0,
            c.calm,
            s.frames as f32 / secs.max(0.001),
            s.renders as f32 / secs.max(0.001),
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
        (self.surfs[i].late, self.surfs[i].doubt) = (false, false);
        if r.is_err() {
            // Drawing it instead finds out (and reports) what is wrong.
            self.surfs[i].watch.reset();
            self.render(i);
        }
    }

    /// Run `ease` until everything it eases is still: with the app's animation frames, or on a timer
    /// where there are none.
    fn start_steps(&mut self) {
        if self.ptr_timer != 0 {
            return;
        }
        if !self.easing {
            self.ptr_last = None;
        }
        self.easing = crate::app::want_frames();
        if !self.easing {
            self.ptr_timer = unsafe { SetTimer(None, 0, 8, Some(ptr_tick)) };
        }
    }

    /// Draw what took a step and wasn't drawn since.
    fn draw_lit(&mut self) {
        for i in 0..self.surfs.len() {
            if std::mem::take(&mut self.surfs[i].lit) && self.surfs[i].opacity > 0.0 {
                self.render(i);
            }
        }
    }

    /// One step of every pointer light and light/dark change under way; the glass concerned is
    /// marked `lit`. false = all are still now.
    fn ease(&mut self) -> bool {
        let now = crate::ui::motion::now();
        let dt = self.ptr_last.map(|t| now.saturating_duration_since(t).as_secs_f32()).unwrap_or(0.016).clamp(0.001, 0.1);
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
            s.lit = true;
        }
        busy
    }

    /// The one-shot timer (`schedule`): readings that are back, backdrops that stayed dark or
    /// bright long enough, hidden glass to free, changes left out under a window that may have
    /// left, and ambient motion that stopped.
    fn flush_pending(&mut self) {
        if let Some((_, until)) = self.warm {
            let now = Instant::now();
            if now >= until {
                self.warm = None;
                self.sync_caps();
            } else {
                self.schedule(until - now);
            }
        }
        for i in self.collect() {
            // A change reached this glass.
            let u = self.surfs[i].under;
            if let Some(ci) = self.surfs[i].mon.and_then(|m| self.cap_index(m)) {
                self.paced(ci, Instant::now(), (!u, u), false);
            }
        }
        // Changes inside our own windows that came too soon after the glass was drawn or read.
        for i in 0..self.surfs.len() {
            if !self.surfs[i].doubt {
                continue;
            }
            if !self.seen(i) {
                (self.surfs[i].doubt, self.surfs[i].stale) = (false, true);
                continue;
            }
            match self.own_change(i, Instant::now()) {
                Own::Later(wait) => self.schedule(wait),
                Own::Draw | Own::Read => self.check(i),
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
        for ci in 0..self.caps.len() {
            match self.caps[ci].still_for() {
                Some(wait) if wait.is_zero() => self.caps[ci].frame = None,
                Some(wait) => self.schedule(wait),
                None => {}
            }
        }
        let now = Instant::now();
        if self.recheck {
            let ttl = self.cover_ttl();
            match self.covers_at.map(|t| now.duration_since(t)).filter(|a| *a < ttl) {
                Some(age) => self.schedule(ttl - age),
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
        if self.caps.iter().any(|c| c.pace.rate().resting()) {
            self.presence();
        }
        for ci in 0..self.caps.len() {
            let c = &mut self.caps[ci];
            if c.session.is_none() || !c.pace.watched() {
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
        if let Some(c) = ci.map(|ci| &mut self.caps[ci]) {
            c.stats.renders += 1;
            c.stats.calm += c.pace.rate().resting() as u32;
        }
        self.surfs[i].lit = false;
        let r = crate::ui::motion::prof_phase(crate::ui::motion::PH_LIQUID, || unsafe { self.render_inner(i) });
        self.surfs[i].track = false;
        match r {
            Ok(()) => {
                let s = &mut self.surfs[i];
                s.seen = seq;
                s.work = Some(Instant::now());
                (s.late, s.missed, s.doubt) = (false, false, false);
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
        let Plan { mut cb, level, margin } = match (self.surfs[i].pour, self.surfs[i].merge) {
            (Some(m), _) => plan_pour(look, tone, &m, (x, y)),
            // The lens and light follow the first shape; the second melts into it.
            (None, Some(m)) => {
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
            (None, None) if self.surfs[i].tiles.is_some() => {
                // Every piece shares the copy and its blur: room for the smallest one's lens.
                let short = self.surfs[i].tiles.iter().flat_map(|t| &t.list).map(|r| r.2.min(r.3)).min().unwrap_or(1).max(1) as u32;
                let p = plan(Look::Tile, 1.0, short, short, 0.0, s);
                Plan { cb: Cb { dst: [0.0, 0.0, w as f32, h as f32], ..p.cb }, ..p }
            }
            (None, None) => plan(look, tone, w, shape_h, self.surfs[i].radius, s),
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
                self.caps[a.ci].stats.reads += 1;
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

    /// Everything up to the glass pass: what glass `i` samples, copied and blurred. None = nothing to
    /// render.
    unsafe fn prepare(&mut self, i: usize) -> Result<Option<Face>> {
        let Some(a) = self.area(i) else { return Ok(None) };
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

        let surf = &mut self.surfs[i];
        let (lw, lh) = ((cw >> level).max(1), (ch >> level).max(1));
        if !reuse {
            ensure(&self.device, &mut surf.tmp1, lw, lh, 1).map_err(at("tmp1"))?;
        }
        // The blurred result goes back into the copy's own mip `level` (exactly lw x lh, same
        // filter and clamp as a separate texture would have): no second scratch texture.
        let out = some(surf.src.as_mut())?.level_rtv(&self.device, level).map_err(at("level view"))?;
        cb.src = [(mx - ox) as f32, (my - oy) as f32, 1.0 / cw as f32, 1.0 / ch as f32];
        cb.blur[0] = 1.0 / lw as f32;
        self.set_state();
        // Separable Gaussian at mip `level`: horizontal into tmp1, vertical back into that level.
        if !reuse {
            let (src, t1) = (some(self.surfs[i].src.as_ref())?, some(self.surfs[i].tmp1.as_ref())?);
            let sigma = cb.blur[2];
            self.upload(&cb)?;
            self.pass(&t1.rtv, &src.srv, &self.ps_blur, (0, 0, lw, lh));
            cb.blur = [0.0, 1.0 / lh as f32, sigma, 0.0];
            self.upload(&cb)?;
            self.pass(&out, &t1.srv, &self.ps_blur, (0, 0, lw, lh));
            let surf = &mut self.surfs[i];
            surf.raw = None;
            surf.blurred = Some(Blurred { seq, ox, oy, w: cw, h: ch, level, sigma: sigma.to_bits() });
        }
        cb.blur = [lw as f32, lh as f32, 0.0, level as f32];
        Ok(Some(Face { cb, w, h }))
    }

    /// The pipeline state every pass shares. (The genie draws with this device too and leaves its own
    /// rasterizer state: default here.)
    unsafe fn set_state(&self) {
        let ctx = &self.ctx;
        ctx.RSSetState(None);
        ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.IASetInputLayout(None);
        ctx.VSSetShader(&self.vs, None);
        ctx.PSSetSamplers(0, Some(&[Some(self.smp.clone())]));
        ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
        ctx.OMSetBlendState(None, None, 0xffff_ffff);
    }

    unsafe fn upload(&self, cb: &Cb) -> Result<()> {
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        self.ctx.Map(&self.cbuf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
        std::ptr::copy_nonoverlapping(cb as *const Cb, m.pData as *mut Cb, 1);
        self.ctx.Unmap(&self.cbuf, 0);
        Ok(())
    }

    /// One pass of `ps` over `srv` into `rtv` at x, y, w, h.
    unsafe fn pass(&self, rtv: &ID3D11RenderTargetView, srv: &ID3D11ShaderResourceView, ps: &ID3D11PixelShader, (x, y, w, h): (i32, i32, u32, u32)) {
        let ctx = &self.ctx;
        ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
        ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: x as f32, TopLeftY: y as f32, Width: w as f32, Height: h as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));
        ctx.PSSetShader(ps, None);
        ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
        ctx.Draw(3, 0);
        ctx.PSSetShaderResources(0, Some(&[None]));
        ctx.OMSetRenderTargets(None, None);
    }

    /// The glass pass of glass `i` into `rtv`, its top left corner at `x`, `y` there.
    unsafe fn paint(&self, i: usize, f: &Face, rtv: &ID3D11RenderTargetView, (x, y): (i32, i32)) -> Result<()> {
        let src = some(self.surfs[i].src.as_ref())?;
        if let Some(t) = &self.surfs[i].tiles {
            for (cb, (px, py, pw, ph)) in t.passes(&f.cb, f.cb.misc[1]) {
                let (px, py) = (x + px, y + py);
                self.upload(&Cb { dst: [px as f32, py as f32, pw as f32, ph as f32], ..cb })?;
                self.pass(rtv, &src.srv, &self.ps_glass, (px, py, pw, ph));
            }
            return Ok(());
        }
        self.upload(&Cb { dst: [x as f32, y as f32, f.w as f32, f.h as f32], ..f.cb })?;
        self.pass(rtv, &src.srv, &self.ps_glass, (x, y, f.w, f.h));
        Ok(())
    }

    unsafe fn render_inner(&mut self, i: usize) -> Result<()> {
        let Some(face) = self.prepare(i)? else { return Ok(()) };
        let (w, h) = (face.w, face.h);
        let surf = &mut self.surfs[i];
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
        let interop = interop.clone();
        let mut off = POINT::default();
        let upd = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        // A new or resized surface has no content yet: the first draw must cover all of it.
        let dst: ID3D11Texture2D = interop.BeginDraw(if grow { None } else { Some(&upd) }, &mut off).map_err(at("begin draw"))?;
        let cached = surf.view.as_ref().filter(|(t, _)| *t == dst).map(|(_, v)| v.clone());
        let rtv = match cached {
            Some(v) => Some(v),
            None => {
                let mut v = None;
                match self.device.CreateRenderTargetView(&dst, None, Some(&mut v)) {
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
            if let Err(e) = self.paint(i, &face, &rtv, (off.x, off.y)) {
                // Never leave the surface open: a graphics device draws one surface at a time,
                // so every later BeginDraw (of any glass) would fail.
                let _ = interop.EndDraw();
                return Err(e);
            }
        }
        interop.EndDraw().map_err(at("end draw"))?;
        self.surfs[i].stale = false;
        Ok(())
    }
}

/// Error context, formatted only when something failed.
fn at(what: &str) -> impl Fn(Error) -> Error + '_ {
    move |e: Error| Error::new(e.code(), format!("{what}: {}", e.message()))
}

/// A glass ready for its last pass: the backdrop under it is copied and blurred.
struct Face {
    cb: Cb,
    w: u32,
    h: u32,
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
#[path = "pour_render.rs"]
mod pour_offline; // glass pouring out of the Dock, moment by moment (--pour-render)
#[cfg(aroot_dev)]
pub use pour_offline::render_png as render_pour_png;

#[cfg(aroot_dev)]
mod cost; // what a render costs the UI thread (--liquid-cost-render)
#[cfg(aroot_dev)]
pub use cost::cost_report;

#[cfg(aroot_dev)]
mod still; // the shader over a still picture (--desk-liquid)
#[cfg(aroot_dev)]
pub use still::{render_still, StillGlass};

#[cfg(aroot_dev)]
/// Frames received and renders done since the last call.
pub fn take_stats() -> (u32, u32) {
    with(|e| {
        e.caps.iter_mut().fold((0, 0), |n, c| (n.0 + std::mem::take(&mut c.stats.frames), n.1 + std::mem::take(&mut c.stats.renders)))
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
        // The monitor's refresh, at most `glass_fps` (90 Hz), on whole fractions of it, a quarter of a
        // refresh early.
        let on = |hz: f64, n: f64| ((n - 0.25) * 10_000_000.0 / hz).round() as i64;
        assert_eq!(full_interval(60, 90), on(60.0, 1.0));
        assert_eq!(full_interval(75, 90), on(75.0, 1.0));
        assert_eq!(full_interval(165, 90), on(165.0, 2.0));
        assert_eq!(full_interval(144, 90), on(144.0, 2.0));
        assert_eq!(full_interval(120, 90), on(120.0, 2.0));
        // (No whole fraction near the cap: the cap itself, not a little more.)
        assert_eq!(full_interval(75, 60), 166_667);
        assert_eq!(full_interval(165, 60), on(165.0, 3.0));
        assert_eq!(full_interval(50, 60), on(50.0, 1.0));
        assert_eq!(full_interval(144, 40), on(144.0, 4.0));
        // Unknown refresh: 60.
        assert_eq!(full_interval(0, 60), on(60.0, 1.0));
        // Monitors run a little beside their rounded rate (74.973, 165.0003 Hz): the refresh meant is
        // late enough and the one before it too early, whatever the jitter within a fifth.
        for (hz, real) in [(75u32, 74.973), (165, 165.0003), (60, 59.94), (144, 143.98), (50, 50.0)] {
            let (v, frame) = (full_interval(hz, 90) as f64, 10_000_000.0 / real);
            let n = (v / frame).ceil();
            assert!(n * frame - v > 0.2 * frame && v - (n - 1.0) * frame > 0.2 * frame, "{hz} Hz");
        }
    }

    #[test]
    fn owned_windows_are_not_looked_for_every_frame() {
        // A shape that never has one, rendered every 16 ms for two seconds.
        let (mut looks, mut at) = (0u32, None::<u64>);
        for t in (0..2000u64).step_by(16) {
            if look_for_owned(looks, at.map(|a| Duration::from_millis(t - a))) {
                (looks, at) = (looks + 1, Some(t));
            }
        }
        assert_eq!(looks, 4, "its first three renders and once a second later");
    }

    #[test]
    fn only_the_display_concerned() {
        // A 75 Hz monitor and the laptop panel beside it.
        let d = [r(0, 0, 1920, 1080), r(1920, 0, 4480, 1600)];
        assert_eq!(concerned(&d, Some(r(100, 100, 900, 700))), [0]);
        assert_eq!(concerned(&d, Some(r(-8, -8, 1928, 1048))), [0], "maximized: its invisible borders don't count");
        assert_eq!(concerned(&d, Some(r(1500, 100, 2500, 700))), [0, 1], "dragged across");
        assert_eq!(concerned(&d, Some(r(2000, 50, 2001, 51))), [1], "the pointer");
        assert!(concerned(&d[1..], Some(r(100, 100, 900, 700))).is_empty(), "on a display without glass");
        // Minimized or gone: every display.
        assert_eq!(concerned(&d, None), [0, 1]);
    }

    /// Turning from light to dark: the ends are the two looks, the way between has no jump, and the
    /// adaptive fill steps back where it changes sides.
    #[test]
    fn tone_blends_the_looks() {
        for look in [Look::Dock, Look::Bar, Look::Regular, Look::Widget] {
            let at = |t: f32| plan(look, t, 400, 80, 24.0, 1.5).cb;
            let (l, d) = (plan_for(look, false, 400, 80, 24.0, 1.5).cb, plan_for(look, true, 400, 80, 24.0, 1.5).cb);
            assert!(at(0.0).fill == l.fill && at(1.0).fill == d.fill && at(1.0).face == d.face);
            assert!(at(0.5).adapt[3] < 1e-6);
            let mut last = at(0.0);
            for k in 1..=50 {
                let c = at(k as f32 / 50.0);
                for (x, y) in [(c.fill, last.fill), (c.face, last.face), (c.rim, last.rim), (c.edge, last.edge), (c.lit, last.lit)] {
                    assert!(x.iter().zip(y).all(|(a, b)| (a - b).abs() < 0.05), "{look:?} {k}");
                }
                last = c;
            }
        }
    }

    /// macOS 27's lens: by the shorter side (not the corners), looking inside, never further out than the
    /// copy reaches.
    #[test]
    fn lens_follows_the_size_and_looks_inside() {
        let lens = |look: Look, w: u32, h: u32, r: f32| plan(look, 1.0, w, h, r, 1.0);
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        for r in [6.0, 12.0, 26.0] {
            let p = lens(Look::Regular, 250, 200, r);
            assert!(near(p.cb.refr[0], 20.0) && near(p.cb.refr[1], 60.0));
        }
        let card = lens(Look::Regular, 340, 75, 20.0).cb.refr;
        assert!(near(card[0], 18.75) && near(card[1], 37.5));
        let dock = lens(Look::Dock, 600, 64, 20.0).cb.refr;
        assert!(near(dock[0], 5.12) && near(dock[1], 11.52));
        // A small tile looks past its other side: that much more of the screen is copied.
        let tile = lens(Look::Tile, 64, 64, 32.0);
        assert!(tile.margin as f32 >= 80.0 - 64.0 && near(tile.cb.refr[0], 14.4));
    }

    /// The blur leaves level 0 (the sharp rim) alone wherever a sharp rim is asked for.
    #[test]
    fn coloured_edge_is_off_until_switched_on() {
        let at = |look: Look| plan(look, 0.0, 400, 80, 24.0, 1.0);
        let plain = at(Look::Dock);
        assert_eq!((plain.cb.edge[3], plain.cb.lit[3]), (0.0, 0.0));
        set_prism(true);
        let (dock, menu, bar) = (at(Look::Dock), at(Look::Regular), at(Look::Bar));
        set_prism(false);
        for p in [&dock, &menu] {
            assert_eq!((p.cb.edge[3], p.cb.lit[3]), (PRISM, SHEEN));
        }
        assert_eq!((bar.cb.edge[3], bar.cb.lit[3]), (0.0, 0.0));
    }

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
