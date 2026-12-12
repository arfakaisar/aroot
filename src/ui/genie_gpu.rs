//! GPU renderer for the genie: the snapshot as a texture (full mip chain built on the GPU), the
//! genie curve as a triangle strip (one pair of vertices per source row sample), sampled with
//! anisotropic filtering, MSAA edges (4x; 2x on 4K-size areas), and presented through a
//! DirectComposition swap chain in step with the display (frame-latency waitable, max latency 1).
//!
//! See-through apps (Terminal acrylic) need the live blur of what is behind them under the
//! genie. Then the frame goes into a Windows.UI.Composition drawing surface instead of the swap
//! chain, in the same compositor (and the same commit) as the host-backdrop sprite clipped to the
//! genie outline, so blur and window always move together; the blur sprite is also shrunk to the
//! outline's bounds every frame. The wallpaper behind stays live (animated wallpapers keep moving).
//!
//! It only does work while a genie runs (a handful of draw calls per frame, so 165 Hz is easy
//! even for a full-screen window). Everything sized per animation (swap chain, MSAA target,
//! texture) is freed when it ends; the device itself is dropped by the app a few seconds after the
//! last animation, when a game starts or when the genie is switched off. Never created in game mode.
//! While Liquid Glass runs, the renderer uses its D3D11 device (`with_device`) instead of a second
//! one; its own device is the fallback (Liquid off, or sharing failed).

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_HOSTBACKDROPBRUSH};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Graphics::{IGeometrySource2D, IGeometrySource2D_Impl};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::System::WinRT::Composition::{ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop};
use windows::Win32::System::WinRT::Graphics::Direct2D::{IGeometrySource2DInterop, IGeometrySource2DInterop_Impl};
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionDrawingSurface, CompositionGraphicsDevice, CompositionPath, CompositionPathGeometry, Compositor, ContainerVisual, SpriteVisual,
};
use windows_numerics::{Vector2, Vector3};

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Vertex {
    pub x: f32,
    pub y: f32,
    pub u: f32,
    pub v: f32,
}

// Precompiled to src/ui/shaders/genie_*.dxbc by `python -I scripts/build-shaders.py`: run it
// after editing this source (until then debug builds compile it at run time, see `blob`, and
// release builds don't build).
const SHADER: &str = r#"
cbuffer C : register(b0) { float2 view; float opacity; float pad; };
struct VI { float2 pos : POSITION; float2 uv : TEXCOORD0; };
struct VO { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; };
VO vs(VI i) {
    VO o;
    o.pos = float4(i.pos.x / view.x * 2.0 - 1.0, 1.0 - i.pos.y / view.y * 2.0, 0.0, 1.0);
    o.uv = i.uv;
    return o;
}
Texture2D tex : register(t0);
SamplerState smp : register(s0);
float4 ps(VO i) : SV_TARGET { return tex.Sample(smp, i.uv) * opacity; }
"#;

const FORMAT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;
/// MSAA by overlay size: 4x up to the area of a 1440p / 1600p ultrawide (100 % scale displays,
/// where edge steps show), 2x up to a 4K one (half the memory: 4x of a 4K area alone was ~133 MB;
/// 4K panels run at 150 % and up, where 2x edges look the same), none above.
const MSAA_4X_MAX_PX: u64 = 3840 * 1600;
const MSAA_2X_MAX_PX: u64 = 3840 * 2400;
/// Largest texture / overlay side every feature level we create (10_0 and up) supports.
pub const MAX_SIDE: u32 = 8192;

/// Can the GPU draw an overlay of `w` x `h` with a `tw` x `th` snapshot? (Else the CPU warp.)
pub fn fits(w: u32, h: u32, tw: u32, th: u32) -> bool {
    [w, h, tw, th].iter().all(|&v| (1..=MAX_SIDE).contains(&v))
}

struct Frame {
    /// Glass mode (see the module doc): no swap chain, the frame goes into `surface`.
    mask: bool,
    swap: Option<IDXGISwapChain1>,
    surface: Option<(CompositionDrawingSurface, ICompositionDrawingSurfaceInterop)>,
    /// Glass mode with MSAA: the resolved frame (copied into the surface's atlas slot).
    resolved: Option<ID3D11Texture2D>,
    waitable: HANDLE,
    msaa: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
    samples: u32,
    w: u32,
    h: u32,
}

impl Drop for Frame {
    fn drop(&mut self) {
        if !self.waitable.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.waitable);
            }
        }
    }
}

pub struct Gpu {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    factory: IDXGIFactory2,
    dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    visual: IDCompositionVisual,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    layout: ID3D11InputLayout,
    sampler: ID3D11SamplerState,
    blend: ID3D11BlendState,
    raster: ID3D11RasterizerState,
    cbuf: ID3D11Buffer,
    vbuf: ID3D11Buffer,
    vcap: usize,
    /// MSAA the device supports: (2x, 4x).
    samples: (bool, bool),
    frame: Option<Frame>,
    hwnd: HWND,
    /// Windows.UI.Composition tree for see-through apps (created on the UI thread on first use).
    glass: Option<Glass>,
    /// Liquid Glass generation of a shared device (None = own device).
    shared: Option<u32>,
}

/// Glass mode: the system's acrylic blur (host backdrop) clipped to the genie outline, with the
/// genie frame (a drawing surface) above it; one compositor, so both change in the same commit.
struct Glass {
    target: DesktopWindowTarget,
    _root: ContainerVisual,
    backdrop: SpriteVisual,
    content: SpriteVisual,
    geom: CompositionPathGeometry,
    d2d: ID2D1Factory,
    gdev: CompositionGraphicsDevice,
    comp: Compositor,
}

impl Drop for Glass {
    fn drop(&mut self) {
        // Free the window's composition target, so a new device can create one for it.
        let _ = self.target.Close();
    }
}

/// An `ID2D1Geometry` handed to Windows.UI.Composition as a path.
#[windows_core::implement(IGeometrySource2D, IGeometrySource2DInterop)]
struct PathSource(ID2D1Geometry);

impl IGeometrySource2D_Impl for PathSource_Impl {}

impl IGeometrySource2DInterop_Impl for PathSource_Impl {
    fn GetGeometry(&self) -> Result<ID2D1Geometry> {
        Ok(self.0.clone())
    }
    fn TryGetGeometryUsingFactory(&self, _factory: Ref<ID2D1Factory>) -> Result<ID2D1Geometry> {
        Err(Error::from(E_NOTIMPL))
    }
}

/// Glass request for one animation (see-through app): the compositor to build the layer with.
/// The app's own opacity is already in the snapshot's alpha; the blur under it stays full.
pub struct GlassReq<'a> {
    pub comp: &'a Compositor,
}

unsafe fn compile(entry: PCSTR, target: PCSTR) -> Result<Vec<u8>> {
    let mut code: Option<ID3DBlob> = None;
    let mut err: Option<ID3DBlob> = None;
    let r = D3DCompile(SHADER.as_ptr() as *const _, SHADER.len(), PCSTR::null(), None, None, entry, target, D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, &mut code, Some(&mut err));
    if let Err(e) = r {
        if let Some(err) = err {
            let msg = std::slice::from_raw_parts(err.GetBufferPointer() as *const u8, err.GetBufferSize());
            crate::util::log(&format!("genie gpu: shader: {}", String::from_utf8_lossy(msg)));
        }
        return Err(e);
    }
    let blob = code.ok_or_else(|| Error::from(E_FAIL))?;
    Ok(std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()).to_vec())
}

/// The blobs in src/ui/shaders were built from this very SHADER (checked at build time).
const PRECOMPILED: bool = crate::ui::liquid::fnv1a(SHADER) == crate::ui::liquid::hex64(include_str!("shaders/genie.fnv"));
const VS: &[u8] = include_bytes!("shaders/genie_vs.dxbc");
const PS: &[u8] = include_bytes!("shaders/genie_ps.dxbc");
// Release builds never fall back to the runtime compile: after editing SHADER, run
// `python -I scripts/build-shaders.py`.
#[cfg(not(debug_assertions))]
const _: () = assert!(PRECOMPILED && crate::ui::liquid::is_dxbc(VS) && crate::ui::liquid::is_dxbc(PS), "stale src/ui/shaders/genie_*: run python -I scripts/build-shaders.py");
static BLOBS: [std::sync::OnceLock<Vec<u8>>; 2] = [const { std::sync::OnceLock::new() }; 2];

/// Bytecode of `vs` or `ps` (vs_4_0 / ps_4_0, optimization level 3); thread-safe (the renderer
/// is built on a worker thread).
fn blob(vertex: bool) -> Result<&'static [u8]> {
    let (k, pre, e, t): (usize, &'static [u8], PCSTR, PCSTR) = if vertex { (0, VS, s!("vs"), s!("vs_4_0")) } else { (1, PS, s!("ps"), s!("ps_4_0")) };
    crate::ui::liquid::shader_blob(PRECOMPILED.then_some(pre), &BLOBS[k], || unsafe { compile(e, t) })
}

fn some<T>(v: Option<T>) -> Result<T> {
    v.ok_or_else(|| Error::from(E_FAIL))
}

impl Gpu {
    /// Device, shaders and a composition target on `hwnd` (a no-redirection-bitmap window).
    pub fn new(hwnd: HWND) -> Result<Gpu> {
        unsafe {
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
            Self::build(hwnd, device, ctx, None)
        }
    }

    /// The same renderer on Liquid Glass's device (`liquid::device`, generation `generation`):
    /// no second D3D device, no second set of driver threads, no cold start. Its pipeline state
    /// is set in full on every draw, so whatever Liquid left bound doesn't matter (and Liquid
    /// does the same). Dropped by the genie once `liquid::generation` moves on.
    pub fn with_device(hwnd: HWND, device: ID3D11Device, generation: u32) -> Result<Gpu> {
        unsafe {
            let ctx = device.GetImmediateContext()?;
            Self::build(hwnd, device, ctx, Some(generation))
        }
    }

    /// Shared device: the Liquid Glass generation it belongs to (None = own device).
    pub fn shared(&self) -> Option<u32> {
        self.shared
    }

    unsafe fn build(hwnd: HWND, device: ID3D11Device, ctx: ID3D11DeviceContext, shared: Option<u32>) -> Result<Gpu> {
        // The compositor may use the device from its own threads (glass mode drawing surface).
        if let Ok(mt) = ctx.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let dxgi: IDXGIDevice = device.cast()?;
        let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
        let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
        let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
        let visual = dcomp.CreateVisual()?;
        target.SetRoot(&visual)?;

        let vsb = blob(true)?;
        let psb = blob(false)?;
        let mut vs = None;
        device.CreateVertexShader(vsb, None, Some(&mut vs))?;
        let mut ps = None;
        device.CreatePixelShader(psb, None, Some(&mut ps))?;
        let elems = [
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: s!("POSITION"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 0,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 8,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
        ];
        let mut layout = None;
        device.CreateInputLayout(&elems, vsb, Some(&mut layout))?;

        let sd = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_ANISOTROPIC,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 8,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };
        let mut sampler = None;
        device.CreateSamplerState(&sd, Some(&mut sampler))?;

        let rt = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let bd = D3D11_BLEND_DESC { AlphaToCoverageEnable: false.into(), IndependentBlendEnable: false.into(), RenderTarget: [rt; 8] };
        let mut blend = None;
        device.CreateBlendState(&bd, Some(&mut blend))?;

        let rd = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            FrontCounterClockwise: false.into(),
            DepthBias: 0,
            DepthBiasClamp: 0.0,
            SlopeScaledDepthBias: 0.0,
            DepthClipEnable: true.into(),
            ScissorEnable: false.into(),
            MultisampleEnable: true.into(),
            AntialiasedLineEnable: false.into(),
        };
        let mut raster = None;
        device.CreateRasterizerState(&rd, Some(&mut raster))?;

        let cd = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut cbuf = None;
        device.CreateBuffer(&cd, None, Some(&mut cbuf))?;
        let vcap = 2048;
        let vbuf = Self::vertex_buffer(&device, vcap)?;

        let msaa = |n: u32| device.CheckMultisampleQualityLevels(FORMAT, n).unwrap_or(0) > 0;
        let samples = (msaa(2), msaa(4));
        Ok(Gpu {
            device,
            ctx,
            factory,
            dcomp,
            _target: target,
            visual,
            vs: some(vs)?,
            ps: some(ps)?,
            layout: some(layout)?,
            sampler: some(sampler)?,
            blend: some(blend)?,
            raster: some(raster)?,
            cbuf: some(cbuf)?,
            vbuf,
            vcap,
            samples,
            frame: None,
            hwnd,
            glass: None,
            shared,
        })
    }

    unsafe fn vertex_buffer(device: &ID3D11Device, n: usize) -> Result<ID3D11Buffer> {
        let vd = D3D11_BUFFER_DESC {
            ByteWidth: (n * std::mem::size_of::<Vertex>()) as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_VERTEX_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut b = None;
        device.CreateBuffer(&vd, None, Some(&mut b))?;
        some(b)
    }

    /// Prepare one animation: a `w` x `h` swap chain and the snapshot (`tw` x `th`, premultiplied
    /// BGRA) as a mipmapped texture.
    /// On failure nothing stays visible (the glass layer is hidden again) and nothing is kept.
    pub fn begin(&mut self, w: u32, h: u32, px: &[u32], tw: u32, th: u32, glass: Option<GlassReq>) -> Result<()> {
        self.end();
        let r = self.begin_inner(w, h, px, tw, th, glass);
        if r.is_err() {
            self.hide_glass();
            unsafe {
                self.ctx.ClearState();
                self.ctx.Flush();
            }
        }
        r
    }

    fn begin_inner(&mut self, w: u32, h: u32, px: &[u32], tw: u32, th: u32, glass: Option<GlassReq>) -> Result<()> {
        // UpdateSubresource reads tw * th pixels from `px`.
        if !fits(w, h, tw, th) || px.len() < tw as usize * th as usize {
            return Err(Error::new(E_INVALIDARG, "genie gpu: size out of range"));
        }
        unsafe {
            let area = w as u64 * h as u64;
            let samples = match self.samples {
                (_, true) if area <= MSAA_4X_MAX_PX => 4,
                (true, _) if area <= MSAA_2X_MAX_PX => 2,
                _ => 1,
            };
            let md = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: FORMAT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: samples, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut msaa = None;
            self.device.CreateTexture2D(&md, None, Some(&mut msaa))?;
            let msaa: ID3D11Texture2D = some(msaa)?;
            let mut rtv = None;
            self.device.CreateRenderTargetView(&msaa, None, Some(&mut rtv))?;
            let rtv: ID3D11RenderTargetView = some(rtv)?;

            let td = D3D11_TEXTURE2D_DESC {
                Width: tw,
                Height: th,
                MipLevels: 0,
                ArraySize: 1,
                Format: FORMAT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
            };
            let mut tex = None;
            self.device.CreateTexture2D(&td, None, Some(&mut tex))?;
            let tex: ID3D11Texture2D = some(tex)?;
            self.ctx.UpdateSubresource(&tex, 0, None, px.as_ptr() as *const _, tw * 4, 0);
            let mut srv = None;
            self.device.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
            let srv: ID3D11ShaderResourceView = some(srv)?;
            self.ctx.GenerateMips(&srv);

            // Glass mode: the frame goes into a drawing surface next to the blur (same commit).
            let surface = match glass {
                Some(g) => match self.setup_glass(g, w, h) {
                    Ok(sf) => Some(sf),
                    Err(e) => {
                        crate::util::log(&format!("genie gpu: no glass: {e:?}"));
                        self.hide_glass();
                        None
                    }
                },
                None => None,
            };
            if surface.is_some() {
                let resolved = if samples > 1 {
                    let rd = D3D11_TEXTURE2D_DESC {
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                        ..md
                    };
                    let mut r = None;
                    self.device.CreateTexture2D(&rd, None, Some(&mut r))?;
                    Some(some(r)?)
                } else {
                    None
                };
                self.visual.SetContent(None::<&IUnknown>)?;
                self.dcomp.Commit()?;
                self.frame = Some(Frame { mask: true, swap: None, surface, resolved, waitable: HANDLE::default(), msaa, rtv, srv, samples, w, h });
                return Ok(());
            }

            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: FORMAT,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
            };
            let swap = self.factory.CreateSwapChainForComposition(&self.device, &desc, None)?;
            // Last (nothing below can fail before the frame owns and closes it).
            let mut waitable = HANDLE::default();
            if let Ok(s2) = swap.cast::<IDXGISwapChain2>() {
                let _ = s2.SetMaximumFrameLatency(1);
                waitable = s2.GetFrameLatencyWaitableObject();
            }
            // Owned by the frame from here on, so an error below still closes the waitable.
            let frame = Frame { mask: false, swap: Some(swap), surface: None, resolved: None, waitable, msaa, rtv, srv, samples, w, h };
            if let Some(sw) = &frame.swap {
                self.visual.SetContent(sw)?;
            }
            self.dcomp.Commit()?;
            self.frame = Some(frame);
        }
        Ok(())
    }

    /// The current animation draws through the compositor (glass mode): its frames reach the
    /// screen with the next commit, not at once (the caller holds the capture view a little longer).
    pub fn glass_mode(&self) -> bool {
        self.frame.as_ref().is_some_and(|f| f.mask)
    }

    fn hide_glass(&self) {
        if let Some(g) = &self.glass {
            let _ = g.backdrop.SetIsVisible(false);
            let _ = g.content.SetIsVisible(false);
            let _ = g.content.SetBrush(None::<&windows::UI::Composition::CompositionBrush>);
        }
    }

    /// Glass mode setup: the composition tree (once) and a `w` x `h` drawing surface for this
    /// animation, shown above the blur.
    unsafe fn setup_glass(&mut self, g: GlassReq, w: u32, h: u32) -> Result<(CompositionDrawingSurface, ICompositionDrawingSurfaceInterop)> {
        if self.glass.is_none() {
            let on: BOOL = TRUE;
            DwmSetWindowAttribute(self.hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as *const _, 4)?;
            let interop: ICompositorDesktopInterop = g.comp.cast()?;
            let target = interop.CreateDesktopWindowTarget(self.hwnd, false)?;
            let root = g.comp.CreateContainerVisual()?;
            let backdrop = g.comp.CreateSpriteVisual()?;
            backdrop.SetBrush(&g.comp.CreateHostBackdropBrush()?)?;
            let geom = g.comp.CreatePathGeometry()?;
            backdrop.SetClip(&g.comp.CreateGeometricClipWithGeometry(&geom)?)?;
            let content = g.comp.CreateSpriteVisual()?;
            root.Children()?.InsertAtTop(&backdrop)?;
            root.Children()?.InsertAtTop(&content)?;
            target.SetRoot(&root)?;
            let gdev = g.comp.cast::<ICompositorInterop>()?.CreateGraphicsDevice(&self.device)?;
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            self.glass = Some(Glass { target, _root: root, backdrop, content, geom, d2d, gdev, comp: g.comp.clone() });
        }
        let gl = self.glass.as_ref().ok_or_else(|| Error::from(E_FAIL))?;
        let size = windows::Foundation::Size { Width: w as f32, Height: h as f32 };
        let surface = gl.gdev.CreateDrawingSurface(
            size,
            windows::Graphics::DirectX::DirectXPixelFormat::B8G8R8A8UIntNormalized,
            windows::Graphics::DirectX::DirectXAlphaMode::Premultiplied,
        )?;
        let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
        gl.content.SetBrush(&gl.comp.CreateSurfaceBrushWithSurface(&surface)?)?;
        gl.content.SetSize(Vector2 { X: w as f32, Y: h as f32 })?;
        gl.content.SetIsVisible(true)?;
        gl.backdrop.SetOpacity(1.0)?;
        gl.backdrop.SetIsVisible(true)?;
        Ok((surface, interop))
    }

    /// Clip the blur to this frame's genie outline (left edge down, right edge back up). The blur
    /// sprite itself only covers the outline's bounds: DWM blurs less as the window shrinks.
    unsafe fn clip_glass(&self, verts: &[Vertex], opacity: f32, w: u32, h: u32) -> Result<()> {
        let Some(g) = &self.glass else { return Ok(()) };
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for v in verts {
            x0 = x0.min(v.x);
            y0 = y0.min(v.y);
            x1 = x1.max(v.x);
            y1 = y1.max(v.y);
        }
        let (x0, y0) = ((x0.floor() - 2.0).max(0.0), (y0.floor() - 2.0).max(0.0));
        let (x1, y1) = ((x1.ceil() + 2.0).min(w as f32), (y1.ceil() + 2.0).min(h as f32));
        let path = g.d2d.CreatePathGeometry()?;
        let sink = path.Open()?;
        let pt = |v: &Vertex| Vector2 { X: v.x - x0, Y: v.y - y0 };
        sink.BeginFigure(pt(&verts[0]), D2D1_FIGURE_BEGIN_FILLED);
        for v in verts.iter().step_by(2).skip(1) {
            sink.AddLine(pt(v));
        }
        for v in verts.iter().skip(1).step_by(2).rev() {
            sink.AddLine(pt(v));
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        let src: IGeometrySource2D = PathSource(path.cast()?).into();
        g.geom.SetPath(&CompositionPath::Create(&src)?)?;
        g.backdrop.SetOffset(Vector3 { X: x0, Y: y0, Z: 0.0 })?;
        g.backdrop.SetSize(Vector2 { X: (x1 - x0).max(1.0), Y: (y1 - y0).max(1.0) })?;
        g.backdrop.SetOpacity(opacity)?;
        Ok(())
    }

    /// Draw the strip (`verts`, canvas pixels + texture uv) at `opacity` and present it.
    pub fn draw(&mut self, verts: &[Vertex], opacity: f32) -> Result<()> {
        unsafe {
            if verts.len() > self.vcap {
                // The buffer first: a failed create must not leave `vcap` above the old buffer's
                // size (the copy below trusts it).
                let cap = verts.len().next_power_of_two();
                self.vbuf = Self::vertex_buffer(&self.device, cap)?;
                self.vcap = cap;
            }
            let f = self.frame.as_ref().ok_or_else(|| Error::from(E_FAIL))?;
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&self.cbuf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
            std::ptr::copy_nonoverlapping([f.w as f32, f.h as f32, opacity, 0.0].as_ptr(), m.pData as *mut f32, 4);
            self.ctx.Unmap(&self.cbuf, 0);
            self.ctx.Map(&self.vbuf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
            std::ptr::copy_nonoverlapping(verts.as_ptr(), m.pData as *mut Vertex, verts.len());
            self.ctx.Unmap(&self.vbuf, 0);

            let c = &self.ctx;
            c.ClearRenderTargetView(&f.rtv, &[0.0; 4]);
            c.OMSetRenderTargets(Some(&[Some(f.rtv.clone())]), None);
            c.OMSetBlendState(&self.blend, None, 0xffff_ffff);
            c.RSSetState(&self.raster);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: f.w as f32, Height: f.h as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));
            c.IASetInputLayout(&self.layout);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            let stride = std::mem::size_of::<Vertex>() as u32;
            let offset = 0u32;
            c.IASetVertexBuffers(0, 1, Some(&Some(self.vbuf.clone())), Some(&stride), Some(&offset));
            c.VSSetShader(&self.vs, None);
            c.VSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            c.PSSetShader(&self.ps, None);
            c.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            c.PSSetShaderResources(0, Some(&[Some(f.srv.clone())]));
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            if !verts.is_empty() {
                c.Draw(verts.len() as u32, 0);
            }
            if let Some((_, interop)) = &f.surface {
                // Glass mode: frame into the drawing surface, outline onto the blur, same commit.
                let src = match &f.resolved {
                    Some(r) => {
                        c.ResolveSubresource(r, 0, &f.msaa, 0, FORMAT);
                        r
                    }
                    None => &f.msaa,
                };
                let mut off = POINT::default();
                let dst: ID3D11Texture2D = interop.BeginDraw(None, &mut off)?;
                c.CopySubresourceRegion(&dst, 0, off.x as u32, off.y as u32, 0, src, 0, None);
                interop.EndDraw()?;
                if verts.len() > 2 {
                    if let Err(e) = self.clip_glass(verts, opacity, f.w, f.h) {
                        crate::util::log(&format!("genie gpu: glass clip: {e:?}"));
                    }
                } else if let Some(g) = &self.glass {
                    let _ = g.backdrop.SetOpacity(0.0);
                }
                return Ok(());
            }
            let Some(swap) = &f.swap else { return Err(Error::from(E_FAIL)) };
            let back: ID3D11Texture2D = swap.GetBuffer(0)?;
            if f.samples > 1 {
                c.ResolveSubresource(&back, 0, &f.msaa, 0, FORMAT);
            } else {
                c.CopyResource(&back, &f.msaa);
            }
            swap.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }

    /// Wait until the swap chain takes a new frame (about one display refresh), at most `ms`
    /// (the window may be hidden or the display asleep: never stall the UI thread).
    pub fn wait(&self, ms: u32) -> bool {
        match &self.frame {
            Some(f) if !f.waitable.is_invalid() => {
                unsafe {
                    WaitForSingleObject(f.waitable, ms);
                }
                true
            }
            _ => false,
        }
    }

    /// Animation over: drop the swap chain, MSAA target and texture (the device stays for the
    /// next one). The pipeline still references the last render target and texture, so it is
    /// cleared too, or the driver would keep that memory until the next animation.
    pub fn end(&mut self) {
        if let Some(f) = self.frame.take() {
            if f.mask {
                self.hide_glass();
            }
            unsafe {
                let _ = self.visual.SetContent(None::<&IUnknown>);
                let _ = self.dcomp.Commit();
            }
            drop(f);
            unsafe {
                self.ctx.ClearState();
                self.ctx.Flush();
            }
        }
    }
}
