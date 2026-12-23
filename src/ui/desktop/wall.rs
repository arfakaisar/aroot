//! The desktop's wallpaper: what Windows has set for each monitor (file, fit mode, background
//! colour), decoded once per change at each monitor's own size on a short-lived thread, and laid
//! out exactly as Windows does (fill / fit / stretch / centre / tile / span). Nothing is decoded
//! on a timer or per frame; the result waits in a slot until the UI thread takes it.

use std::sync::Mutex;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{GetSysColor, COLOR_DESKTOP};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::util::take_pwstr;

/// How Windows fits the picture on a monitor (Windows' own names: "Fit" is one of them).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(clippy::enum_variant_names)]
pub enum Fit {
    Fill,
    Fit,
    Stretch,
    Center,
    Tile,
    /// One picture over all monitors (filled over their bounding box).
    Span,
}

impl Fit {
    /// `Control Panel\Desktop` `WallpaperStyle` + `TileWallpaper`.
    pub fn from_registry(style: i32, tile: bool) -> Fit {
        match (style, tile) {
            (0, true) => Fit::Tile,
            (0, false) => Fit::Center,
            (2, _) => Fit::Stretch,
            (6, _) => Fit::Fit,
            (22, _) => Fit::Span,
            _ => Fit::Fill,
        }
    }

    /// `DESKTOP_WALLPAPER_POSITION` (IDesktopWallpaper).
    pub fn from_position(p: i32) -> Fit {
        match p {
            0 => Fit::Center,
            1 => Fit::Tile,
            2 => Fit::Stretch,
            3 => Fit::Fit,
            5 => Fit::Span,
            _ => Fit::Fill,
        }
    }
}

/// Where an `iw` x `ih` picture goes on an `aw` x `ah` area: [left, top, right, bottom] in area
/// coordinates (may reach past the area: fill and centre crop). Tile: the first tile.
pub fn dest(fit: Fit, iw: f32, ih: f32, aw: f32, ah: f32) -> [f32; 4] {
    let (iw, ih) = (iw.max(1.0), ih.max(1.0));
    match fit {
        Fit::Tile => [0.0, 0.0, iw, ih],
        Fit::Center => {
            let (l, t) = (((aw - iw) / 2.0).floor(), ((ah - ih) / 2.0).floor());
            [l, t, l + iw, t + ih]
        }
        Fit::Stretch => [0.0, 0.0, aw, ah],
        Fit::Fit | Fit::Fill | Fit::Span => {
            let k = if fit == Fit::Fit { (aw / iw).min(ah / ih) } else { (aw / iw).max(ah / ih) };
            let (w, h) = (iw * k, ih * k);
            let (l, t) = ((aw - w) / 2.0, (ah - h) / 2.0);
            [l, t, l + w, t + h]
        }
    }
}

/// What one monitor shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    /// Files to try in order (the set file, then Windows' own copy of it).
    pub paths: Vec<String>,
    pub fit: Fit,
    /// Background colour (letterbox, no picture) as 0xRRGGBB.
    pub bg: u32,
    /// The monitor, and the area the picture is laid out on (the monitor; all monitors for span).
    pub mon: RECT,
    pub area: RECT,
}

/// A monitor's finished wallpaper: opaque BGRA pixels, top row first.
pub struct Picture {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u32>,
    /// A picture file was drawn (else only the background colour).
    pub file: bool,
}

fn colorref_rgb(c: u32) -> u32 {
    (c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF)
}

fn reg_string(name: &str) -> Option<String> {
    crate::system::reg::text(HKEY_CURRENT_USER, "Control Panel\\Desktop", name)
}

/// The box around both.
pub(in crate::ui) fn union(a: RECT, b: RECT) -> RECT {
    RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) }
}

/// The area both cover.
pub(in crate::ui) fn overlap(a: RECT, b: RECT) -> i64 {
    let w = (a.right.min(b.right) - a.left.max(b.left)).max(0) as i64;
    let h = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0) as i64;
    w * h
}

/// Files to try for a wallpaper, in order: the one set, the one Windows says it shows (`spi`),
/// Windows' own copy.
pub(in crate::ui) fn files(set: String, spi: String) -> Vec<String> {
    let copy = std::env::var_os("APPDATA").map(|a| std::path::PathBuf::from(a).join("Microsoft\\Windows\\Themes\\TranscodedWallpaper").to_string_lossy().into_owned());
    let mut v = Vec::new();
    for p in [Some(set), Some(spi), copy].into_iter().flatten() {
        if !p.trim().is_empty() && !v.contains(&p) {
            v.push(p);
        }
    }
    v
}

/// What each monitor shows (needs COM on the calling thread). `IDesktopWallpaper` gives each
/// monitor its own picture; without it (it may not answer without Explorer) the per-user
/// registry values (one picture for all) are used.
pub fn resolve(mons: &[RECT]) -> Vec<Source> {
    let spi = crate::system::shell::wallpaper_path().unwrap_or_default();
    let sys_bg = colorref_rgb(unsafe { GetSysColor(COLOR_DESKTOP) });
    let all = mons.iter().copied().reduce(union).unwrap_or_default();
    let api = unsafe {
        (|| -> Result<Vec<Source>> {
            let dw: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)?;
            let n = dw.GetMonitorDevicePathCount()?;
            let mut ids: Vec<(String, RECT)> = Vec::new();
            for i in 0..n {
                let Ok(id) = dw.GetMonitorDevicePathAt(i) else { continue };
                let id = take_pwstr(id);
                if let Ok(r) = dw.GetMonitorRECT(&HSTRING::from(id.as_str())) {
                    ids.push((id, r));
                }
            }
            let fit = dw.GetPosition().map(|p| Fit::from_position(p.0)).unwrap_or(Fit::Fill);
            let bg = dw.GetBackgroundColor().map(|c| colorref_rgb(c.0)).unwrap_or(sys_bg);
            let mut out = Vec::new();
            for &m in mons {
                let best = ids.iter().max_by_key(|(_, r)| overlap(*r, m)).filter(|(_, r)| overlap(*r, m) > 0);
                let path = match best {
                    Some((id, _)) => take_pwstr(dw.GetWallpaper(&HSTRING::from(id.as_str()))?),
                    None => take_pwstr(dw.GetWallpaper(PCWSTR::null())?),
                };
                // A plain colour desktop has no picture at all (not even the fallbacks).
                let paths = if path.trim().is_empty() && spi.trim().is_empty() { Vec::new() } else { files(path, spi.clone()) };
                out.push(Source { paths, fit, bg, mon: m, area: if fit == Fit::Span { all } else { m } });
            }
            Ok(out)
        })()
    };
    match api {
        Ok(v) => v,
        Err(_) => {
            let style = reg_string("WallpaperStyle").and_then(|v| v.trim().parse::<i32>().ok()).unwrap_or(10);
            let tile = reg_string("TileWallpaper").is_some_and(|v| v.trim() == "1");
            let fit = Fit::from_registry(style, tile);
            let paths = if spi.trim().is_empty() { Vec::new() } else { files(spi.clone(), spi.clone()) };
            mons.iter().map(|&m| Source { paths: paths.clone(), fit, bg: sys_bg, mon: m, area: if fit == Fit::Span { all } else { m } }).collect()
        }
    }
}

/// What a set of sources depends on (files, their dates, fit, colours, monitors): the wallpaper
/// is decoded again only when this changes. A network path is not stat'ed (a dead share would
/// block).
pub fn key(srcs: &[Source]) -> String {
    let mut k = String::new();
    for s in srcs {
        let p = s.paths.first().cloned().unwrap_or_default();
        let stamp = if p.starts_with("\\\\") || p.starts_with("//") {
            String::new()
        } else {
            std::fs::metadata(&p)
                .ok()
                .map(|m| format!("{}:{}", m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis()).unwrap_or(0), m.len()))
                .unwrap_or_default()
        };
        k.push_str(&format!("{p}|{stamp}|{:?}|{:06x}|{:?}|{:?};", s.fit, s.bg, (s.mon.left, s.mon.top, s.mon.right, s.mon.bottom), (s.area.left, s.area.top, s.area.right, s.area.bottom)));
    }
    k
}

/// The source's picture laid out on its monitor (needs COM). A missing or broken file gives
/// the background colour.
pub fn compose(src: &Source) -> Picture {
    let (w, h) = ((src.mon.right - src.mon.left).max(1), (src.mon.bottom - src.mon.top).max(1));
    let mut px = vec![0xFF00_0000 | src.bg; (w * h) as usize];
    let file = src.paths.iter().any(|p| unsafe { draw_file(p, src, &mut px, w, h) }.is_ok());
    Picture { w, h, px, file }
}

/// Decode `path` and lay it on `px` (the monitor, `w` x `h`).
unsafe fn draw_file(path: &str, src: &Source, px: &mut [u32], w: i32, h: i32) -> Result<()> {
    let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let dec = wic.CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
    let frame = dec.GetFrame(0)?;
    let (mut iw, mut ih) = (0u32, 0u32);
    frame.GetSize(&mut iw, &mut ih)?;
    if iw == 0 || ih == 0 {
        return Err(Error::from(E_FAIL));
    }
    let (aw, ah) = ((src.area.right - src.area.left) as f32, (src.area.bottom - src.area.top) as f32);
    let d = dest(src.fit, iw as f32, ih as f32, aw, ah);
    // The picture's rect on the monitor (pixels).
    let (ox, oy) = (src.area.left - src.mon.left, src.area.top - src.mon.top);
    let (dl, dt) = (d[0].round() as i32 + ox, d[1].round() as i32 + oy);
    let (dw, dh) = (((d[2] - d[0]).round() as i32).clamp(1, 16384), ((d[3] - d[1]).round() as i32).clamp(1, 16384));
    let scaler = wic.CreateBitmapScaler()?;
    scaler.Initialize(&frame, dw as u32, dh as u32, WICBitmapInterpolationModeHighQualityCubic)?;
    let conv = wic.CreateFormatConverter()?;
    conv.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
    if src.fit == Fit::Tile {
        // One tile, repeated from the monitor's top-left corner. Only the part of it the
        // monitor shows is copied (a huge picture would need gigabytes whole).
        let (tw, th) = (dw.min(w), dh.min(h));
        let mut tile = vec![0u32; (tw * th) as usize];
        let rect = WICRect { X: 0, Y: 0, Width: tw, Height: th };
        conv.CopyPixels(&rect, (tw * 4) as u32, std::slice::from_raw_parts_mut(tile.as_mut_ptr() as *mut u8, tile.len() * 4))?;
        for y in 0..h {
            let row = &tile[((y % th) * tw) as usize..][..tw as usize];
            for x in 0..w {
                px[(y * w + x) as usize] = opaque(row[(x % tw) as usize], src.bg);
            }
        }
        return Ok(());
    }
    // Only the part on this monitor is decoded.
    let (l, t) = (dl.max(0), dt.max(0));
    let (r, b) = ((dl + dw).min(w), (dt + dh).min(h));
    if r <= l || b <= t {
        return Ok(());
    }
    let (cw, ch) = (r - l, b - t);
    let rect = WICRect { X: l - dl, Y: t - dt, Width: cw, Height: ch };
    let mut part = vec![0u32; (cw * ch) as usize];
    conv.CopyPixels(&rect, (cw * 4) as u32, std::slice::from_raw_parts_mut(part.as_mut_ptr() as *mut u8, part.len() * 4))?;
    for y in 0..ch {
        let dst = &mut px[((t + y) * w + l) as usize..][..cw as usize];
        let srow = &part[(y * cw) as usize..][..cw as usize];
        for (o, i) in dst.iter_mut().zip(srow) {
            *o = opaque(*i, src.bg);
        }
    }
    Ok(())
}

/// A premultiplied pixel over the background colour (pictures with transparency).
fn opaque(p: u32, bg: u32) -> u32 {
    let a = p >> 24;
    if a == 255 {
        return p;
    }
    let ch = |sh: u32| {
        let s = p >> sh & 0xFF;
        let b = bg >> sh & 0xFF;
        (s + b * (255 - a) / 255).min(255)
    };
    0xFF00_0000 | ch(16) << 16 | ch(8) << 8 | ch(0)
}

/// A finished decode: (generation, key, pictures in monitor order).
type Done = (u64, String, Vec<Picture>);
static DONE: Mutex<Option<Done>> = Mutex::new(None);
/// The latest decode asked for: an older one still running (a wallpaper change sends several
/// messages) stops, and never overwrites the newer one's result.
static LATEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Resolve and decode on a short-lived thread; `notify` gets `msg` when there is something new.
/// Nothing is decoded (and nothing posted) when the key is still `last`.
pub fn spawn(gen: u64, mons: Vec<RECT>, last: String, notify: HWND, msg: u32) {
    use std::sync::atomic::Ordering::SeqCst;
    let target = notify.0 as isize;
    let me = LATEST.fetch_add(1, SeqCst) + 1;
    let _ = crate::system::spawn_com("aroot-desktop-wall", false, move || {
        let srcs = resolve(&mons);
        let k = key(&srcs);
        if k == last || LATEST.load(SeqCst) != me {
            return;
        }
        let pics = srcs.iter().map(compose).collect();
        let Ok(mut d) = DONE.lock() else { return };
        if LATEST.load(SeqCst) != me {
            return;
        }
        *d = Some((gen, k, pics));
        drop(d);
        unsafe {
            let _ = PostMessageW(Some(HWND(target as *mut _)), msg, WPARAM(0), LPARAM(0));
        }
    });
}

/// The finished decode, if any.
pub fn take() -> Option<Done> {
    DONE.lock().ok().and_then(|mut d| d.take())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_modes_lay_out_like_windows() {
        // A 4:3 picture on a 16:10 monitor.
        let (iw, ih, aw, ah) = (1600.0, 1200.0, 2560.0, 1600.0);
        // Fill: covers the monitor, cropped top and bottom, centred.
        let f = dest(Fit::Fill, iw, ih, aw, ah);
        assert_eq!(f[2] - f[0], 2560.0);
        assert_eq!(f[3] - f[1], 1920.0);
        assert_eq!(f[1], -160.0);
        // Fit: all of it, bars left and right.
        let f = dest(Fit::Fit, iw, ih, aw, ah);
        assert!((f[3] - f[1] - 1600.0).abs() < 0.01 && (f[2] - f[0] - 2133.33).abs() < 0.01);
        assert!((f[0] - 213.33).abs() < 0.01 && f[1] == 0.0);
        // Stretch: exactly the monitor.
        assert_eq!(dest(Fit::Stretch, iw, ih, aw, ah), [0.0, 0.0, 2560.0, 1600.0]);
        // Centre: native size in the middle (a larger picture is cropped).
        assert_eq!(dest(Fit::Center, 800.0, 600.0, aw, ah), [880.0, 500.0, 1680.0, 1100.0]);
        assert_eq!(dest(Fit::Center, 3000.0, 2000.0, aw, ah), [-220.0, -200.0, 2780.0, 1800.0]);
        // Tile: native size from the corner.
        assert_eq!(dest(Fit::Tile, 300.0, 200.0, aw, ah), [0.0, 0.0, 300.0, 200.0]);
        // Span over two 1920 x 1080 monitors side by side: filled over 3840 x 1080.
        let f = dest(Fit::Span, 1920.0, 1080.0, 3840.0, 1080.0);
        assert_eq!(f[2] - f[0], 3840.0);
        assert_eq!(f[0], 0.0);
    }

    #[test]
    fn registry_and_api_values_map_to_the_same_modes() {
        assert_eq!(Fit::from_registry(10, false), Fit::Fill);
        assert_eq!(Fit::from_registry(6, false), Fit::Fit);
        assert_eq!(Fit::from_registry(2, false), Fit::Stretch);
        assert_eq!(Fit::from_registry(0, false), Fit::Center);
        assert_eq!(Fit::from_registry(0, true), Fit::Tile);
        assert_eq!(Fit::from_registry(22, false), Fit::Span);
        for (p, f) in [(0, Fit::Center), (1, Fit::Tile), (2, Fit::Stretch), (3, Fit::Fit), (4, Fit::Fill), (5, Fit::Span)] {
            assert_eq!(Fit::from_position(p), f);
        }
    }

    #[test]
    fn transparent_pixels_take_the_background() {
        assert_eq!(opaque(0xFF11_2233, 0x00FF_FFFF), 0xFF11_2233);
        assert_eq!(opaque(0x0000_0000, 0x0012_3456), 0xFF12_3456);
    }
}
