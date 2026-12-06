//! Icons & images.
//!  - App icons via IShellItemImageFactory (official Shell API).
//!  - Icon analysis: content area (transparent padding removed) + whether the icon is
//!    "full-bleed" (a filled square) so it can be clipped into a macOS-style squircle.
//!  - General images (custom logo, wallpaper) via WIC.
//!  - `IconLoader`: shell icons are loaded on background threads (a pin on an unreachable
//!    network path can block for the SMB timeout); results are posted back to the UI thread.
//!  - Wallpaper tone (menu bar text colour), computed off the UI thread.

use std::sync::mpsc::{channel, Receiver, Sender};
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
    if parsing.is_empty() {
        return None;
    }
    match parsing {
        TRASH_EMPTY => return load_stock(SIID_RECYCLER, size),
        TRASH_FULL => return load_stock(SIID_RECYCLERFULL, size),
        _ => {}
    }
    unsafe {
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(parsing), None).ok()?;
        let hbmp = factory.GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY).ok()?;
        let px = hbitmap_to_pixels(hbmp);
        let _ = DeleteObject(hbmp.into());
        px.map(Pixels::analyze)
    }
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
        px.map(Pixels::analyze)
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
}

/// The loaded icons; `src` is the resolved source (TRASH_QUERY answers with the state's source).
pub struct IconResult {
    pub req: String,
    pub src: String,
    pub px: Vec<(i32, Option<Pixels>)>,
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
                    let px = job.sizes.iter().map(|&sz| (sz, load(&src, sz))).collect();
                    if rtx.send(IconResult { req: job.src, src, px }).is_err() {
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
        let _ = self.tx.send(IconJob { src: src.to_string(), sizes });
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
