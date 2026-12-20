//! Icons & images.
//!  - App icons via IShellItemImageFactory (official Shell API), from the app's largest image
//!    (256 px / the package's biggest logo) resampled once per size, high-quality cubic.
//!  - Icon analysis: content area (transparent padding removed) + whether the icon is
//!    "full-bleed" (a filled square) so it can be clipped into a macOS-style squircle.
//!  - General images (custom logo, wallpaper) via WIC.
//!  - `IconLoader`: shell icons are loaded on background threads (a pin on an unreachable
//!    network path can block for the SMB timeout); results are posted back to the UI thread.
//!  - Wallpaper tone (menu bar text colour), computed off the UI thread.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, PostMessageW, HICON, ICONINFO};

#[derive(Clone)]
pub struct Pixels {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>, // BGRA premultiplied, top-down
    /// Content box (x0, y0, x1, y1) in pixels; transparent padding removed.
    pub bbox: (u32, u32, u32, u32),
    /// The icon is a filled square (has its own background).
    pub full: bool,
}

impl Pixels {
    fn analyze(mut self) -> Pixels {
        let (w, h) = (self.w as usize, self.h as usize);
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0usize, 0usize);
        for y in 0..h {
            for x in 0..w {
                if self.data[(y * w + x) * 4 + 3] > 20 {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x + 1);
                    y1 = y1.max(y + 1);
                }
            }
        }
        if x1 <= x0 || y1 <= y0 {
            self.bbox = (0, 0, self.w, self.h);
            return self;
        }
        self.bbox = (x0 as u32, y0 as u32, x1 as u32, y1 as u32);
        // Full-bleed: nearly every pixel inside the box (minus corners) is opaque, and it's square.
        let (bw, bh) = ((x1 - x0) as f32, (y1 - y0) as f32);
        let aspect = bw / bh;
        let inset = (bw.min(bh) * 0.12) as usize;
        let (mut solid, mut total) = (0usize, 0usize);
        for y in (y0 + inset)..(y1.saturating_sub(inset)) {
            for x in (x0 + inset)..(x1.saturating_sub(inset)) {
                total += 1;
                if self.data[(y * w + x) * 4 + 3] > 230 {
                    solid += 1;
                }
            }
        }
        self.full = total > 0 && solid as f32 / total as f32 > 0.97 && (0.92..1.09).contains(&aspect);
        self
    }
}

/// `parsing` = a file path, "shell:AppsFolder\<AUMID>", or "::{CLSID}".
pub fn load(parsing: &str, size: i32) -> Option<Pixels> {
    load_for(parsing, &[size], false).pop().and_then(|(_, p)| p)
}

/// Requested sizes from this up come from the app's largest image (`best_source`); smaller ones
/// keep Windows' own pick, a hand-tuned 16-64 px image close to the size (sharper there).
const HIRES_MIN: i32 = 72;

/// Apps: their icon resources have a 256 px image (or the package a targetsize-256 logo).
fn hires(parsing: &str) -> bool {
    let l = parsing.to_ascii_lowercase();
    l.starts_with("shell:appsfolder") || l.ends_with(".exe") || l.ends_with(".lnk") || l.ends_with(".appref-ms")
}

/// `parsing` at each of `sizes`. For apps the largest source is read once and resampled to every
/// size (high-quality cubic), so a magnified Dock icon is as sharp as the app's art allows; the
/// source is dropped on return. `light` = for a light tile (`light_logo`).
fn load_for(parsing: &str, sizes: &[i32], light: bool) -> Vec<(i32, Option<Pixels>)> {
    if parsing.is_empty() {
        return sizes.iter().map(|&s| (s, None)).collect();
    }
    let src = (hires(parsing) && sizes.iter().any(|&s| s >= HIRES_MIN)).then(|| best_source(parsing, light)).flatten();
    sizes
        .iter()
        .map(|&sz| {
            let px = src.as_ref().filter(|_| sz >= HIRES_MIN).and_then(|s| resample(s, sz.clamp(1, 512) as u32)).map(Pixels::analyze);
            (sz, px.or_else(|| load_direct(parsing, sz)))
        })
        .collect()
}

fn load_direct(parsing: &str, size: i32) -> Option<Pixels> {
    match parsing {
        TRASH_EMPTY => return load_stock(SIID_RECYCLER, size),
        TRASH_FULL => return load_stock(SIID_RECYCLERFULL, size),
        _ => {}
    }
    unsafe { shell_image(parsing, size, SIIGBF_ICONONLY) }.map(Pixels::analyze)
}

/// The shell's image of the item (file path or parsing name: never the running process).
unsafe fn shell_image(parsing: &str, size: i32, flags: SIIGBF) -> Option<Pixels> {
    let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(parsing), None).ok()?;
    let hbmp = factory.GetImage(SIZE { cx: size, cy: size }, flags).ok()?;
    let px = hbitmap_to_pixels(hbmp);
    let _ = DeleteObject(hbmp.into());
    px
}

/// The app's largest icon: the shell's 256 px image (packaged apps: their targetsize-256 /
/// scale-400 logo, resolved by the shell item), else the jumbo / 48 px system image list.
/// An icon that is really a small image centred on the 256 canvas (Windows does that for apps
/// without a jumbo icon) is cut back to that small image (`native`).
fn best_source(parsing: &str, light: bool) -> Option<Pixels> {
    if let Some(px) = light.then(|| light_logo(parsing)).flatten() {
        return Some(px);
    }
    let px = unsafe { shell_image(parsing, 256, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK) }
        .or_else(|| imagelist_icon(parsing, SHIL_JUMBO))
        .or_else(|| imagelist_icon(parsing, SHIL_EXTRALARGE))?;
    Some(native(px.analyze()))
}

/// Tiles are light (set by the Dock with its look): packaged apps' logos are read for them.
static LIGHT_TILES: AtomicBool = AtomicBool::new(false);

pub fn set_light_tiles(on: bool) {
    LIGHT_TILES.store(on, Ordering::Relaxed);
}

/// Does `parsing`'s picture depend on the tile it goes on (`light_logo`)? Packaged apps.
pub fn by_tile(parsing: &str) -> bool {
    parsing.get(..16).is_some_and(|p| p.eq_ignore_ascii_case("shell:appsfolder")) && parsing.contains('!')
}

/// A packaged app's logo without a plate made for light backgrounds, if the package has one.
/// The shell already gives the unplated logo, but the one for Windows' own theme: a white glyph
/// would go on our white tile.
fn light_logo(parsing: &str) -> Option<Pixels> {
    // System.AppUserModel.PackageInstallPath, System.Tile.SmallLogoPath
    const FOLDER: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 15 };
    const LOGO: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x86D40B4D_9069_443C_819A_2A54090DCCEC), pid: 2 };
    if !by_tile(parsing) {
        return None;
    }
    let item: IShellItem2 = unsafe { SHCreateItemFromParsingName(&HSTRING::from(parsing), None) }.ok()?;
    let text = |key: &PROPERTYKEY| unsafe {
        let p = item.GetString(key).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.is_empty())
    };
    let file = light_logo_file(&text(&FOLDER)?, &text(&LOGO)?)?;
    std::path::Path::new(&file).is_file().then(|| load_image(&file, 256, 256)).flatten()
}

/// `Assets\Logo.png` in `folder` -> its 256 px picture for light backgrounds, no plate.
fn light_logo_file(folder: &str, logo: &str) -> Option<String> {
    let inside = std::path::Path::new(logo).components().all(|c| matches!(c, std::path::Component::Normal(_)));
    let stem = logo.strip_suffix(".png").filter(|_| inside)?;
    Some(format!("{}\\{stem}.targetsize-256_altform-lightunplated.png", folder.trim_end_matches('\\')))
}

/// A small icon padded onto a big canvas (content box at most half the canvas): the centred
/// square of the icon size it came from (16..128 px), so it is scaled up as itself rather than
/// shrunk with its padding. Anything else is returned as is.
fn native(px: Pixels) -> Pixels {
    let (x0, y0, x1, y1) = px.bbox;
    let side = (x1 - x0).max(y1 - y0);
    let canvas = px.w.min(px.h);
    if canvas < 128 || side * 2 > canvas {
        return px;
    }
    let n = [16, 20, 24, 32, 40, 48, 64, 72, 80, 96, 128].into_iter().find(|&n| n >= side).unwrap_or(side);
    let (cx, cy) = (px.w / 2, px.h / 2);
    let (l, t) = (cx.saturating_sub(n / 2), cy.saturating_sub(n / 2));
    // Not centred after all: crop the content box itself.
    let (l, t, n) = if x0 >= l && y0 >= t && x1 <= l + n && y1 <= t + n && l + n <= px.w && t + n <= px.h {
        (l, t, n)
    } else {
        let n = side.min(px.w - x0).min(px.h - y0);
        (x0, y0, n)
    };
    let mut data = Vec::with_capacity((n * n * 4) as usize);
    for y in t..t + n {
        let i = ((y * px.w + l) * 4) as usize;
        data.extend_from_slice(&px.data[i..i + (n * 4) as usize]);
    }
    Pixels { w: n, h: n, data, bbox: (0, 0, n, n), full: false }.analyze()
}

/// `px` fitted into a `size` square (centred), high-quality cubic (WIC, on the loading thread).
fn resample(px: &Pixels, size: u32) -> Option<Pixels> {
    if px.w == size && px.h == size {
        return Some(px.clone());
    }
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let bmp = wic.CreateBitmapFromMemory(px.w, px.h, &GUID_WICPixelFormat32bppPBGRA, px.w * 4, &px.data).ok()?;
        let k = size as f32 / px.w.max(px.h) as f32;
        let (nw, nh) = (((px.w as f32 * k).round() as u32).clamp(1, size), ((px.h as f32 * k).round() as u32).clamp(1, size));
        let scaler = wic.CreateBitmapScaler().ok()?;
        scaler.Initialize(&bmp, nw, nh, WICBitmapInterpolationModeHighQualityCubic).ok()?;
        let mut tmp = vec![0u8; (nw * nh * 4) as usize];
        scaler.CopyPixels(std::ptr::null(), nw * 4, &mut tmp).ok()?;
        let mut data = vec![0u8; (size * size * 4) as usize];
        let (ox, oy) = ((size - nw) / 2, (size - nh) / 2);
        for y in 0..nh {
            let d = (((oy + y) * size + ox) * 4) as usize;
            let s = (y * nw * 4) as usize;
            data[d..d + (nw * 4) as usize].copy_from_slice(&tmp[s..s + (nw * 4) as usize]);
        }
        // Cubic overshoot: keep it valid premultiplied colour.
        for p in data.as_chunks_mut::<4>().0 {
            p[0] = p[0].min(p[3]);
            p[1] = p[1].min(p[3]);
            p[2] = p[2].min(p[3]);
        }
        Some(Pixels { w: size, h: size, data, bbox: (0, 0, size, size), full: false })
    }
}

/// The item's icon from a system image list (`SHIL_JUMBO` 256, `SHIL_EXTRALARGE` 48).
fn imagelist_icon(parsing: &str, shil: u32) -> Option<Pixels> {
    unsafe {
        let mut pidl = std::ptr::null_mut();
        SHParseDisplayName(&HSTRING::from(parsing), None, &mut pidl, 0, None).ok()?;
        let mut sfi = SHFILEINFOW::default();
        let r = SHGetFileInfoW(
            PCWSTR(pidl as *const u16),
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut sfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_PIDL | SHGFI_SYSICONINDEX,
        );
        CoTaskMemFree(Some(pidl as *const _));
        if r == 0 {
            return None;
        }
        let list: windows::Win32::UI::Controls::IImageList = SHGetImageList(shil as i32).ok()?;
        let hicon = list.GetIcon(sfi.iIcon, windows::Win32::UI::Controls::ILD_TRANSPARENT.0).ok()?;
        icon_pixels(hicon)
    }
}

/// Aroot's own icon at `size` px, from the exe's resources (build.rs links assets/aroot.ico as 1).
pub fn own(size: i32) -> Option<Pixels> {
    const ICON_ID: usize = 1;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{LoadImageW, IMAGE_ICON, LR_DEFAULTCOLOR};
    unsafe {
        let exe = GetModuleHandleW(None).ok()?;
        let h = LoadImageW(Some(exe.into()), PCWSTR(ICON_ID as *const u16), IMAGE_ICON, 256, 256, LR_DEFAULTCOLOR).ok()?;
        resample(&icon_pixels(HICON(h.0))?, size.max(1) as u32)
    }
}

/// The colour image of `hicon` (destroys it).
unsafe fn icon_pixels(hicon: HICON) -> Option<Pixels> {
    if hicon.is_invalid() {
        return None;
    }
    let mut ii = ICONINFO::default();
    let px = if windows::Win32::UI::WindowsAndMessaging::GetIconInfo(hicon, &mut ii).is_ok() {
        let px = hbitmap_to_pixels(ii.hbmColor);
        let _ = DeleteObject(ii.hbmColor.into());
        let _ = DeleteObject(ii.hbmMask.into());
        px
    } else {
        None
    };
    let _ = DestroyIcon(hicon);
    px
}

unsafe fn hbitmap_to_pixels(hbmp: HBITMAP) -> Option<Pixels> {
    let mut bm = BITMAP::default();
    if GetObjectW(hbmp.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _)) == 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut bmi = BITMAPINFO {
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
    let mut data = vec![0u8; (w * h * 4) as usize];
    let hdc = GetDC(None);
    let lines = GetDIBits(hdc, hbmp, 0, h as u32, Some(data.as_mut_ptr() as *mut _), &mut bmi, DIB_RGB_COLORS);
    ReleaseDC(None, hdc);
    if lines == 0 {
        return None;
    }
    let any_alpha = data.as_chunks::<4>().0.iter().any(|p| p[3] != 0);
    if !any_alpha {
        for p in data.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
    } else {
        let premul = data.as_chunks::<4>().0.iter().all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]);
        if !premul {
            for p in data.as_chunks_mut::<4>().0 {
                let a = p[3] as u32;
                p[0] = ((p[0] as u32 * a + 127) / 255) as u8;
                p[1] = ((p[1] as u32 * a + 127) / 255) as u8;
                p[2] = ((p[2] as u32 * a + 127) / 255) as u8;
            }
        }
    }
    Some(Pixels { w: w as u32, h: h as u32, data, bbox: (0, 0, w as u32, h as u32), full: false })
}

/// Load any image (PNG/JPG/BMP/...) via WIC, scaled down to fit max_w x max_h.
pub fn load_image(path: &str, max_w: u32, max_h: u32) -> Option<Pixels> {
    load_image_ex(path, max_w, max_h).map(|(px, _, _)| px)
}

/// Like `load_image`, plus the image's original size.
pub fn load_image_ex(path: &str, max_w: u32, max_h: u32) -> Option<(Pixels, u32, u32)> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let dec = wic
            .CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let k = (max_w as f32 / w as f32).min(max_h as f32 / h as f32).min(1.0);
        let (nw, nh) = (((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1));
        let scaler = wic.CreateBitmapScaler().ok()?;
        scaler.Initialize(&frame, nw, nh, WICBitmapInterpolationModeFant).ok()?;
        let conv = wic.CreateFormatConverter().ok()?;
        conv.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)
            .ok()?;
        let mut data = vec![0u8; (nw * nh * 4) as usize];
        conv.CopyPixels(std::ptr::null(), nw * 4, &mut data).ok()?;
        Some((Pixels { w: nw, h: nh, data, bbox: (0, 0, nw, nh), full: false }.analyze(), w, h))
    }
}

pub fn to_bitmap(rt: &ID2D1RenderTarget, px: &Pixels) -> Option<ID2D1Bitmap> {
    unsafe {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        rt.CreateBitmap(D2D_SIZE_U { width: px.w, height: px.h }, Some(px.data.as_ptr() as *const _), px.w * 4, &props)
            .ok()
    }
}

// ---------------------------------------------------------------- template images (menu bar)

/// Is the icon one colour (white, black or one hue, maybe with shades)? Weighted by alpha:
/// such icons read as menu bar extras in the bar's own text colour (macOS template images).
pub fn is_single_colour(px: &Pixels) -> bool {
    let (mut n, mut sat) = (0f32, 0f32);
    let (mut hx, mut hy, mut nh) = (0f32, 0f32, 0f32);
    for p in px.data.as_chunks::<4>().0 {
        let a = p[3] as f32 / 255.0;
        if a < 0.25 {
            continue;
        }
        let (b, g, r) = (p[0] as f32 / 255.0 / a, p[1] as f32 / 255.0 / a, p[2] as f32 / 255.0 / a);
        let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
        let s = if mx > 0.0 { (mx - mn) / mx } else { 0.0 } * mx.min(1.0);
        n += a;
        sat += s * a;
        if s > 0.2 {
            // Hue as a unit vector: their mean is short when the hues differ.
            let h = (3f32.sqrt() * (g - b)).atan2(2.0 * r - g - b);
            hx += h.cos() * a;
            hy += h.sin() * a;
            nh += a;
        }
    }
    if n < 1.0 {
        return true;
    }
    // Mostly grey, or all its colour in one hue.
    sat / n < 0.12 || (nh > 0.0 && hx.hypot(hy) / nh > 0.92)
}

/// The icon as a template mask (white, premultiplied; alpha = ink) for `FillOpacityMask`.
/// Shape on transparent = its alpha. A filled shape with a mark inside (a logo on a coloured
/// disc or tile) keeps the mark as a cut-out, like SF Symbols' `.fill` variants: ink where the
/// luminance is close to the icon's main tone, a hole where it differs strongly.
pub fn template(px: &Pixels) -> Pixels {
    let lum = |p: &[u8; 4]| {
        let a = (p[3] as f32 / 255.0).max(1e-3);
        (0.2126 * p[2] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[0] as f32) / 255.0 / a
    };
    // The main tone: alpha-weighted luminance histogram, its fullest bin.
    let mut bins = [0f32; 8];
    for p in px.data.as_chunks::<4>().0.iter().filter(|p| p[3] > 128) {
        bins[((lum(p) * 8.0) as usize).min(7)] += p[3] as f32;
    }
    let main = bins.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map(|(i, _)| (i as f32 + 0.5) / 8.0).unwrap_or(0.5);
    let data = px
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| {
            let d = (lum(p) - main).abs();
            let keep = (1.0 - (d - 0.28) / 0.2).clamp(0.0, 1.0);
            let a = (p[3] as f32 * keep).round() as u8;
            [a, a, a, a]
        })
        .collect();
    Pixels { w: px.w, h: px.h, data, bbox: px.bbox, full: px.full }
}

// ---------------------------------------------------------------- stock icons (trash)

/// Icon sources for the Recycle Bin states (handled by `load`).
pub const TRASH_EMPTY: &str = "::trash-empty";
pub const TRASH_FULL: &str = "::trash-full";
/// Ask the loader for the current Recycle Bin state (answered with TRASH_EMPTY / TRASH_FULL).
pub const TRASH_QUERY: &str = "::trash?";

fn load_stock(siid: SHSTOCKICONID, size: i32) -> Option<Pixels> {
    unsafe {
        let mut info = SHSTOCKICONINFO { cbSize: std::mem::size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
        SHGetStockIconInfo(siid, SHGSI_ICONLOCATION, &mut info).ok()?;
        let mut hicon = HICON::default();
        let sz = size.clamp(16, 256) as u32;
        SHDefExtractIconW(PCWSTR(info.szPath.as_ptr()), info.iIcon, 0, Some(&mut hicon), None, sz | (16 << 16)).ok().ok()?;
        icon_pixels(hicon).map(Pixels::analyze)
    }
}

/// Does the Recycle Bin hold anything? (all drives)
pub fn recycle_bin_full() -> bool {
    unsafe {
        let mut q = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
        SHQueryRecycleBinW(PCWSTR::null(), &mut q).is_ok() && q.i64NumItems > 0
    }
}

// ---------------------------------------------------------------- background icon loader

/// One icon request: `src` (see `load`) at each of `sizes`.
pub struct IconJob {
    pub src: String,
    pub sizes: Vec<i32>,
    light: bool,
}

/// The loaded icons; `src` is the resolved source (TRASH_QUERY answers with the state's source).
pub struct IconResult {
    pub req: String,
    pub src: String,
    pub px: Vec<(i32, Option<Pixels>)>,
    /// Asked for while tiles were light.
    pub light: bool,
}

/// Two worker threads (one stuck on a dead network path doesn't hold up the rest), each with
/// its own COM apartment. Idle workers block on a channel: no CPU while nothing loads.
pub struct IconLoader {
    tx: Sender<IconJob>,
    rx: Receiver<IconResult>,
}

impl IconLoader {
    /// Results are announced by posting `msg` to `notify`.
    pub fn new(notify: HWND, msg: u32) -> IconLoader {
        let (jtx, jrx) = channel::<IconJob>();
        let (rtx, rrx) = channel::<IconResult>();
        let jrx = Arc::new(Mutex::new(jrx));
        let target = notify.0 as isize;
        for n in 0..2 {
            let jrx = Arc::clone(&jrx);
            let rtx = rtx.clone();
            let _ = std::thread::Builder::new().name(format!("aroot-icons-{n}")).spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
                }
                loop {
                    let job = match jrx.lock() {
                        Ok(g) => g.recv(),
                        Err(p) => p.into_inner().recv(),
                    };
                    let Ok(job) = job else { break };
                    let src = if job.src == TRASH_QUERY {
                        (if recycle_bin_full() { TRASH_FULL } else { TRASH_EMPTY }).to_string()
                    } else {
                        job.src.clone()
                    };
                    let px = load_for(&src, &job.sizes, job.light);
                    if rtx.send(IconResult { req: job.src, src, px, light: job.light }).is_err() {
                        break;
                    }
                    unsafe {
                        let _ = PostMessageW(Some(HWND(target as *mut _)), msg, WPARAM(0), LPARAM(0));
                    }
                }
            });
        }
        IconLoader { tx: jtx, rx: rrx }
    }

    pub fn request(&self, src: &str, sizes: Vec<i32>) {
        let _ = self.tx.send(IconJob { src: src.to_string(), sizes, light: LIGHT_TILES.load(Ordering::Relaxed) });
    }

    /// Everything that finished since the last call.
    pub fn drain(&self) -> Vec<IconResult> {
        let mut v = Vec::new();
        while let Ok(r) = self.rx.try_recv() {
            v.push(r);
        }
        v
    }
}

// ---------------------------------------------------------------- wallpaper tone (menu bar text)

/// Posted by `spawn_tone` when the wallpaper tone is known.
pub const WM_APP_TONE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 31;

/// What the menu bar sits on: wallpaper file + fit mode, or a solid colour.
pub struct ToneRequest {
    /// Changes whenever the result could change (file, its mtime/size, fit mode, colour, size).
    pub key: String,
    path: Option<String>,
    style: u32,
    tile: bool,
    solid: (f32, f32, f32),
    mon: (i32, i32),
    bar_h: i32,
}

fn reg_string(sub: PCWSTR, name: PCWSTR) -> Option<String> {
    unsafe {
        let mut buf = [0u16; 256];
        let mut size = (buf.len() * 2) as u32;
        let r = RegGetValueW(HKEY_CURRENT_USER, sub, name, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size));
        if r != ERROR_SUCCESS {
            return None;
        }
        Some(crate::util::from_wide(&buf))
    }
}

/// UNC path (`\\server\share`, `\\?\UNC\...`) or a mapped network drive.
fn is_network_path(p: &str) -> bool {
    let mut p = p.trim();
    if let Some(rest) = p.strip_prefix(r"\\?\").or_else(|| p.strip_prefix(r"\\.\")) {
        if rest.get(..4).is_some_and(|u| u.eq_ignore_ascii_case("UNC\\")) {
            return true;
        }
        p = rest;
    }
    if p.starts_with(r"\\") || p.starts_with("//") {
        return true;
    }
    let b = p.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let root = HSTRING::from(format!("{}:\\", b[0] as char));
        // 4 = DRIVE_REMOTE (a local query: no network round trip).
        return unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(&root) } == 4;
    }
    false
}

impl ToneRequest {
    /// Cheap (registry + file metadata only): the decode happens in `luminance`.
    pub fn current(path: Option<String>, mon_w: i32, mon_h: i32, bar_h: i32) -> ToneRequest {
        let path = path.filter(|p| !p.trim().is_empty());
        let style = reg_string(w!("Control Panel\\Desktop"), w!("WallpaperStyle")).and_then(|v| v.trim().parse().ok()).unwrap_or(10);
        let tile = reg_string(w!("Control Panel\\Desktop"), w!("TileWallpaper")).map(|v| v.trim() == "1").unwrap_or(false);
        let c = unsafe { GetSysColor(COLOR_DESKTOP) };
        let solid = ((c & 0xFF) as f32 / 255.0, ((c >> 8) & 0xFF) as f32 / 255.0, ((c >> 16) & 0xFF) as f32 / 255.0);
        // A network wallpaper isn't stat'ed here (a dead share blocks the UI thread for
        // seconds): its key is the path alone; the worker still decodes it.
        let meta = path.as_deref().filter(|p| !is_network_path(p)).and_then(|p| std::fs::metadata(p).ok());
        let stamp = meta
            .map(|m| {
                let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis()).unwrap_or(0);
                format!("{t}:{}", m.len())
            })
            .unwrap_or_default();
        let key = format!("{}|{stamp}|{style}|{tile}|{c:06x}|{mon_w}x{mon_h}|{bar_h}", path.as_deref().unwrap_or(""));
        ToneRequest { key, path, style, tile, solid, mon: (mon_w.max(1), mon_h.max(1)), bar_h: bar_h.max(1) }
    }

    /// Relative luminance (WCAG, linear light, 0..1) of what is under the menu bar: the 80th
    /// percentile, so bright patches under the titles count (HIG: decide the text colour by
    /// contrast). Decodes the wallpaper: call it off the UI thread (needs COM on the thread).
    pub fn luminance(&self) -> f32 {
        let lum = |r: f32, g: f32, b: f32| crate::ui::appearance::luminance(r, g, b);
        let solid = lum(self.solid.0, self.solid.1, self.solid.2);
        let Some(path) = &self.path else { return solid };
        let Some((px, iw, ih)) = load_image_ex(path, 480, 480) else { return solid };
        if px.w == 0 || px.h == 0 || iw == 0 || ih == 0 {
            return solid;
        }
        let (sw, sh) = (self.mon.0 as f32, self.mon.1 as f32);
        let (iwf, ihf) = (iw as f32, ih as f32);
        // Screen -> image mapping per fit mode: image x = (screen x - ox) / kx.
        let (kx, ky, ox, oy, wrap) = match (self.style, self.tile) {
            (0, true) => (1.0, 1.0, 0.0, 0.0, true),
            (0, false) => (1.0, 1.0, (sw - iwf) / 2.0, (sh - ihf) / 2.0, false),
            (2, _) => (sw / iwf, sh / ihf, 0.0, 0.0, false),
            (6, _) => {
                let k = (sw / iwf).min(sh / ihf);
                (k, k, (sw - iwf * k) / 2.0, (sh - ihf * k) / 2.0, false)
            }
            // 10 = fill, 22 = span (approximated as fill on this monitor), anything else.
            _ => {
                let k = (sw / iwf).max(sh / ihf);
                (k, k, (sw - iwf * k) / 2.0, (sh - ihf * k) / 2.0, false)
            }
        };
        let (pk_x, pk_y) = (px.w as f32 / iwf, px.h as f32 / ihf);
        let (cols, rows) = (96, 6);
        let mut vals: Vec<f32> = Vec::with_capacity(cols * rows);
        for ry in 0..rows {
            let y = (ry as f32 + 0.5) / rows as f32 * self.bar_h as f32;
            for cx in 0..cols {
                let x = (cx as f32 + 0.5) / cols as f32 * sw;
                let (mut ix, mut iy) = ((x - ox) / kx, (y - oy) / ky);
                if wrap {
                    ix = ix.rem_euclid(iwf);
                    iy = iy.rem_euclid(ihf);
                }
                let v = if ix >= 0.0 && iy >= 0.0 && ix < iwf && iy < ihf {
                    let (px_x, px_y) = (((ix * pk_x) as u32).min(px.w - 1), ((iy * pk_y) as u32).min(px.h - 1));
                    let i = ((px_y * px.w + px_x) * 4) as usize;
                    let (b, g, r) = (px.data[i] as f32 / 255.0, px.data[i + 1] as f32 / 255.0, px.data[i + 2] as f32 / 255.0);
                    lum(r, g, b)
                } else {
                    // Letterbox / outside a centered image: the background colour shows.
                    solid
                };
                vals.push(v);
            }
        }
        if vals.is_empty() {
            return solid;
        }
        vals.sort_by(|a, b| a.total_cmp(b));
        vals[(vals.len() * 4 / 5).min(vals.len() - 1)]
    }
}

/// Compute the tone on a short-lived thread and post `msg` to `notify` with
/// wParam = luminance * 1000 and lParam = `gen` (so stale answers can be ignored).
pub fn spawn_tone(req: ToneRequest, notify: HWND, msg: u32, gen: isize) {
    let target = notify.0 as isize;
    let _ = std::thread::Builder::new().name("aroot-tone".into()).spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let l = req.luminance().clamp(0.0, 1.0);
        unsafe {
            let _ = PostMessageW(Some(HWND(target as *mut _)), msg, WPARAM((l * 1000.0) as usize), LPARAM(gen));
            CoUninitialize();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 4×4 icon: `fill` everywhere, `mark` in the middle 2×2 (BGRA straight → premultiplied).
    fn icon(fill: [u8; 4], mark: [u8; 4]) -> Pixels {
        let pm = |c: [u8; 4]| [(c[0] as u32 * c[3] as u32 / 255) as u8, (c[1] as u32 * c[3] as u32 / 255) as u8, (c[2] as u32 * c[3] as u32 / 255) as u8, c[3]];
        let data = (0..16).flat_map(|i| if [5, 6, 9, 10].contains(&i) { pm(mark) } else { pm(fill) }).collect();
        Pixels { w: 4, h: 4, data, bbox: (0, 0, 4, 4), full: true }
    }

    #[test]
    fn padded_small_icon_is_cut_back() {
        // A 48 px icon (content 44 px) centred on a 256 canvas: back to the 48 px square.
        let mut data = vec![0u8; 256 * 256 * 4];
        for y in 106..150 {
            for x in 106..150 {
                data[(y * 256 + x) * 4..][..4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let px = native(Pixels { w: 256, h: 256, data, bbox: (0, 0, 256, 256), full: false }.analyze());
        assert_eq!((px.w, px.h), (48, 48));
        assert_eq!(px.bbox, (2, 2, 46, 46));
        // A real 256 px icon stays as is.
        let big = native(Pixels { w: 256, h: 256, data: vec![255; 256 * 256 * 4], bbox: (0, 0, 256, 256), full: false }.analyze());
        assert_eq!((big.w, big.h), (256, 256));
    }

    #[test]
    fn single_colour_detection() {
        assert!(is_single_colour(&icon([255, 255, 255, 255], [255, 255, 255, 0])));
        assert!(is_single_colour(&icon([200, 80, 20, 255], [255, 120, 40, 255])), "one hue in two shades");
        assert!(!is_single_colour(&icon([255, 0, 0, 255], [0, 0, 255, 255])), "blue and red");
    }

    #[test]
    fn light_logos_stay_inside_the_package() {
        assert_eq!(
            light_logo_file(r"C:\Apps\X\", r"Assets\App.png").as_deref(),
            Some(r"C:\Apps\X\Assets\App.targetsize-256_altform-lightunplated.png")
        );
        assert_eq!(light_logo_file(r"C:\Apps\X", r"..\App.png"), None);
        assert_eq!(light_logo_file(r"C:\Apps\X", r"C:\App.png"), None);
        assert!(by_tile("shell:AppsFolder\\A_b!App") && !by_tile("shell:AppsFolder\\Chrome._crx_x") && !by_tile("C:\\a.exe"));
    }

    #[test]
    fn template_cuts_out_the_inner_mark() {
        // A blue disc with a white logo: the disc stays ink, the logo becomes a hole.
        let t = template(&icon([230, 100, 40, 255], [255, 255, 255, 255]));
        assert_eq!(t.data[3], 255);
        assert_eq!(t.data[5 * 4 + 3], 0);
        // A white glyph on transparent keeps its alpha.
        let t = template(&icon([0, 0, 0, 0], [255, 255, 255, 200]));
        assert_eq!(t.data[3], 0);
        assert!(t.data[5 * 4 + 3] >= 199);
    }
}

