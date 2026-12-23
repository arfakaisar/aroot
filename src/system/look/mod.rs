//! The Windows-wide macOS look (ADR-020): Settings > Appearance > macOS look > Apply sets
//! Windows' own light/dark, the accent colour, Aroot's pointers and Aroot's wallpaper, and
//! Restore puts every value back.
//!
//! Only per-user values Windows reads itself are touched (`HKCU`), plus files in Aroot's own
//! folder; nothing is injected into or patched in another process (safety rule 1). Before the
//! first change every value about to be written is saved to `look-backup.json`; a later Apply
//! only adds values not saved yet, so the backup always holds what Windows had before Aroot.
//! Apply and Restore run once on a short worker thread (the broadcasts must not block the UI);
//! nothing runs afterwards. `follow_theme` only reacts to the light/dark broadcast that already
//! arrives.

pub mod cursors;
pub mod raster;
pub mod wallpaper;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{Accent, Config, LookTheme};
use crate::system::backup;
use crate::system::reg::{read, read_exact, write, Data, Entry};
use crate::util::{log, wide};

const PERSONALIZE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
const DWM: &str = "Software\\Microsoft\\Windows\\DWM";
const ACCENT: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent";
const DESKTOP: &str = "Control Panel\\Desktop";
const CURSORS: &str = "Control Panel\\Cursors";
/// Stands for a key in the backup: which picture a display had (name = its device path).
const DISPLAY: &str = "IDesktopWallpaper";
const SCHEMES: &str = "Control Panel\\Cursors\\Schemes";
/// The cursor scheme's name in Mouse Properties.
const SCHEME: &str = "Aroot";
/// The order of a scheme's comma-separated list (Mouse Properties).
const SCHEME_ORDER: [&str; 17] =
    ["Arrow", "Help", "AppStarting", "Wait", "Crosshair", "IBeam", "NWPen", "No", "SizeNS", "SizeWE", "SizeNWSE", "SizeNESW", "SizeAll", "UpArrow", "Hand", "Pin", "Person"];
/// macOS blue, the accent for "Multicolour" (follow Windows).
const MAC_BLUE: u32 = 0x007AFF;

/// Apply or Restore is running on its worker.
static BUSY: AtomicBool = AtomicBool::new(false);
/// Restore is running (its backup is about to go: Settings greys Restore out at once).
static RESTORING: AtomicBool = AtomicBool::new(false);

/// One of Explorer's per-user policy values (`shell::takeover`'s parts).
pub(crate) fn entry_for_policy(name: &str, data: Data) -> Entry {
    entry("Software\\Policies\\Microsoft\\Windows\\Explorer", name, data)
}

fn entry(key: &str, name: &str, data: Data) -> Entry {
    Entry { key: key.into(), name: name.into(), data }
}

// ---------------------------------------------------------------- backup file

fn backup_path() -> PathBuf {
    crate::config::dir().join("look-backup.json")
}

fn cursor_dir() -> PathBuf {
    crate::config::dir().join("cursors")
}

fn wallpaper_path(dark: bool) -> PathBuf {
    crate::config::dir().join("wallpapers").join(if dark { "aroot-dark.png" } else { "aroot-light.png" })
}

/// Ok(None) = nothing saved; Err = a backup that can't be read (never overwritten).
fn load_backup() -> std::result::Result<Option<Vec<Entry>>, String> {
    backup::load(&backup_path(), backup::parse_values)
}

/// Saved values exist (Restore can run).
pub fn has_backup() -> bool {
    !RESTORING.load(Ordering::Relaxed) && backup_path().exists()
}

// ---------------------------------------------------------------- what Apply writes

/// What the user chose in Settings > Appearance > macOS look.
#[derive(Clone, Copy, Debug)]
pub struct Choices {
    pub theme: LookTheme,
    pub accent: bool,
    /// 0xRRGGBB for Windows' accent.
    pub accent_rgb: u32,
    pub cursors: bool,
    pub wallpaper: bool,
}

impl Choices {
    pub fn from_config(cfg: &Config) -> Choices {
        // The swatch picked in Aroot; Multicolour / Windows = macOS blue.
        let accent_rgb = match crate::ui::appearance::swatch(cfg.accent, false) {
            Some((r, g, b)) if cfg.accent != Accent::Auto => (r as u32) << 16 | (g as u32) << 8 | b as u32,
            _ => MAC_BLUE,
        };
        Choices { theme: cfg.look_theme, accent: cfg.look_accent, accent_rgb, cursors: cfg.look_cursors, wallpaper: cfg.look_wallpaper }
    }

    pub fn any(&self) -> bool {
        self.theme != LookTheme::Keep || self.accent || self.cursors || self.wallpaper
    }
}

fn rgb_of(c: u32) -> [u8; 3] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

/// `c` mixed towards `to` (0 = c, 1 = to).
fn toward(c: [u8; 3], to: u8, t: f32) -> [u8; 3] {
    c.map(|v| (v as f32 + (to as f32 - v as f32) * t).round() as u8)
}

fn abgr(c: [u8; 3]) -> u32 {
    0xFF00_0000 | (c[2] as u32) << 16 | (c[1] as u32) << 8 | c[0] as u32
}

/// Explorer's `AccentPalette`: 8 x RGBA (alpha byte 0): light 3, 2, 1, the base, dark 1, 2, 3,
/// and an 8th colour Windows keeps (taken over from `old`).
pub fn accent_palette(rgb: u32, old: Option<&[u8]>) -> Vec<u8> {
    let base = rgb_of(rgb);
    let swatches = [toward(base, 255, 0.65), toward(base, 255, 0.45), toward(base, 255, 0.25), base, toward(base, 0, 0.25), toward(base, 0, 0.45), toward(base, 0, 0.70)];
    let mut out = Vec::with_capacity(32);
    for c in swatches {
        out.extend_from_slice(&[c[0], c[1], c[2], 0]);
    }
    match old {
        Some(o) if o.len() >= 32 => out.extend_from_slice(&o[28..32]),
        _ => out.extend_from_slice(&[0xF7, 0x63, 0x0C, 0x00]),
    }
    out
}

fn light_now() -> bool {
    !matches!(read(PERSONALIZE, "AppsUseLightTheme"), Data::Dword(0))
}

/// The values Apply writes for `c`, in order (cursor and wallpaper files go to Aroot's folder;
/// the wallpaper itself is set through `SPI_SETDESKWALLPAPER`, which writes
/// `Control Panel\Desktop\Wallpaper`).
pub fn plan(c: &Choices) -> Vec<Entry> {
    let mut v = Vec::new();
    if c.cursors {
        let dir = cursor_dir();
        let mine: Vec<(&str, String)> = cursors::ROLES.iter().map(|(role, file)| (*role, dir.join(file).to_string_lossy().into_owned())).collect();
        let list: Vec<String> = SCHEME_ORDER
            .iter()
            .map(|role| match mine.iter().find(|(r, _)| r == role) {
                Some((_, p)) => p.clone(),
                None => match read(CURSORS, role) {
                    Data::Sz(s) | Data::ExpandSz(s) => s,
                    _ => String::new(),
                },
            })
            .collect();
        for (role, path) in &mine {
            v.push(entry(CURSORS, role, Data::Sz(path.clone())));
        }
        v.push(entry(CURSORS, "", Data::Sz(SCHEME.into())));
        v.push(entry(CURSORS, "Scheme Source", Data::Dword(1)));
        v.push(entry(SCHEMES, SCHEME, Data::ExpandSz(list.join(","))));
    }
    if c.wallpaper {
        v.push(entry(DESKTOP, "WallpaperStyle", Data::Sz("10".into())));
        v.push(entry(DESKTOP, "TileWallpaper", Data::Sz("0".into())));
    }
    if c.accent {
        let old = match read(ACCENT, "AccentPalette") {
            Data::Binary(b) => Some(b),
            _ => None,
        };
        let pal = accent_palette(c.accent_rgb, old.as_deref());
        let base = [pal[12], pal[13], pal[14]];
        let dark1 = [pal[16], pal[17], pal[18]];
        let argb = 0xC400_0000 | c.accent_rgb & 0xFF_FFFF;
        v.push(entry(DWM, "AccentColor", Data::Dword(abgr(base))));
        v.push(entry(DWM, "ColorizationColor", Data::Dword(argb)));
        v.push(entry(DWM, "ColorizationAfterglow", Data::Dword(argb)));
        // macOS title bars are neutral: no accent on title bars and window borders.
        v.push(entry(DWM, "ColorPrevalence", Data::Dword(0)));
        v.push(entry(ACCENT, "AccentPalette", Data::Binary(pal)));
        v.push(entry(ACCENT, "AccentColorMenu", Data::Dword(abgr(base))));
        v.push(entry(ACCENT, "StartColorMenu", Data::Dword(abgr(dark1))));
        v.push(entry(PERSONALIZE, "ColorPrevalence", Data::Dword(0)));
        // "Pick an accent colour from my background" would replace ours with the wallpaper's.
        match read(DESKTOP, "AutoColorization") {
            Data::Dword(x) if x != 0 => v.push(entry(DESKTOP, "AutoColorization", Data::Dword(0))),
            Data::Sz(s) if s.trim() != "0" => v.push(entry(DESKTOP, "AutoColorization", Data::Sz("0".into()))),
            _ => {}
        }
    }
    if c.theme != LookTheme::Keep {
        let light = (c.theme == LookTheme::Light) as u32;
        v.push(entry(PERSONALIZE, "AppsUseLightTheme", Data::Dword(light)));
        v.push(entry(PERSONALIZE, "SystemUsesLightTheme", Data::Dword(light)));
        // macOS draws its translucency everywhere: Windows' transparency effects on.
        v.push(entry(PERSONALIZE, "EnableTransparency", Data::Dword(1)));
    }
    v
}

/// The picture Windows shows (on every display, or on the main one).
fn is_wallpaper(e: &Entry) -> bool {
    e.key.eq_ignore_ascii_case(DESKTOP) && e.name.eq_ignore_ascii_case("Wallpaper")
}

/// Add to `saved` the current data of every value `plan` (and the wallpaper call) will touch
/// that is not saved yet. Ok(true) = something was added; Err = a value could not be read
/// (nothing may change then: Restore would delete it).
fn extend_backup(saved: &mut Vec<Entry>, plan: &[Entry], wallpaper: bool) -> std::result::Result<bool, String> {
    let mut targets: Vec<(String, String)> = plan.iter().map(|e| (e.key.clone(), e.name.clone())).collect();
    if wallpaper {
        targets.push((DESKTOP.into(), "Wallpaper".into()));
    }
    let mut added = false;
    for (k, n) in targets {
        if !saved.iter().any(|e| e.key.eq_ignore_ascii_case(&k) && e.name.eq_ignore_ascii_case(&n)) {
            let data = read_exact(&k, &n).map_err(|e| format!("{k}\\{n} could not be read ({})", e.0))?;
            saved.push(Entry { key: k, name: n, data });
            added = true;
        }
    }
    Ok(added)
}

/// The displays' pictures for the backup, when they are not all the same (`Wallpaper` alone brings
/// one back everywhere).
fn pictures_to_save(on: Vec<(String, String)>) -> Vec<Entry> {
    if on.iter().all(|(_, p)| *p == on[0].1) {
        return Vec::new();
    }
    on.into_iter().filter(|(_, p)| !p.is_empty()).map(|(id, p)| entry(DISPLAY, &id, Data::Sz(p))).collect()
}

/// Every display that is on (its device path) and its picture. Needs COM on this thread.
fn pictures() -> windows::core::Result<Vec<(String, String)>> {
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
    use windows::Win32::UI::Shell::{DesktopWallpaper, IDesktopWallpaper};
    unsafe fn take(p: PWSTR) -> String {
        let s = if p.is_null() { String::new() } else { p.to_string().unwrap_or_default() };
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
    unsafe {
        let dw: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)?;
        let mut out = Vec::new();
        for i in 0..dw.GetMonitorDevicePathCount()? {
            let Ok(id) = dw.GetMonitorDevicePathAt(i) else { continue };
            let id = take(id);
            let wide = HSTRING::from(id.as_str());
            // (Displays that are gone are listed too, without a place.)
            if dw.GetMonitorRECT(&wide).is_ok_and(|r| r.right > r.left) {
                out.push((id, take(dw.GetWallpaper(&wide)?)));
            }
        }
        Ok(out)
    }
}

/// Each display its own picture again. A display that isn't there is left out. false = one of the
/// others could not be set.
fn restore_pictures(saved: &[(String, String)]) -> bool {
    use windows::core::HSTRING;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    use windows::Win32::UI::Shell::{DesktopWallpaper, IDesktopWallpaper};
    let set = || -> windows::core::Result<bool> {
        let on = pictures()?;
        let dw: IDesktopWallpaper = unsafe { CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)? };
        let mut ok = true;
        for (id, path) in saved.iter().filter(|(id, path)| on.iter().any(|(o, now)| o.eq_ignore_ascii_case(id) && now != path)) {
            if let Err(e) = unsafe { dw.SetWallpaper(&HSTRING::from(id.as_str()), &HSTRING::from(path.as_str())) } {
                log(&format!("look: a display's picture could not be set: {e}"));
                ok &= is_gone(path);
            }
        }
        Ok(ok)
    };
    set().unwrap_or_else(|e| {
        log(&format!("look: the displays' pictures could not be set: {e}"));
        false
    })
}

/// The picture was deleted (its drive is there, the file isn't): trying again would never help.
fn is_gone(path: &str) -> bool {
    let p = std::path::Path::new(path);
    p.ancestors().last().is_some_and(|root| root.is_absolute() && root.exists()) && !p.exists()
}

// ---------------------------------------------------------------- applying

fn spi_flags() -> SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS {
    SPIF_UPDATEINIFILE | SPIF_SENDCHANGE
}

fn reload_cursors() {
    unsafe {
        if let Err(e) = SystemParametersInfoW(SPI_SETCURSORS, 0, None, spi_flags()) {
            log(&format!("look: SPI_SETCURSORS failed: {e}"));
        }
    }
}

/// The same picture on every display. false = Windows refused.
fn set_wallpaper(path: &str) -> bool {
    let mut w = wide(path);
    let r = unsafe { SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, Some(w.as_mut_ptr() as *mut _), spi_flags()) };
    if let Err(e) = &r {
        log(&format!("look: SPI_SETDESKWALLPAPER failed: {e}"));
    }
    r.is_ok()
}

fn current_wallpaper() -> String {
    let mut buf = [0u16; 1024];
    unsafe {
        if SystemParametersInfoW(SPI_GETDESKWALLPAPER, buf.len() as u32, Some(buf.as_mut_ptr() as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_err() {
            return String::new();
        }
    }
    crate::util::from_wide(&buf)
}

fn broadcast_colors() {
    let s = wide("ImmersiveColorSet");
    unsafe {
        let _ = SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(s.as_ptr() as isize), SMTO_ABORTIFHUNG, 1000, None);
    }
}

/// The primary display's resolution in pixels (the wallpaper's size).
fn primary_resolution() -> (usize, usize) {
    let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    let ok = unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool();
    if ok && dm.dmPelsWidth >= 640 && dm.dmPelsHeight >= 480 {
        (dm.dmPelsWidth.min(7680) as usize, dm.dmPelsHeight.min(4320) as usize)
    } else {
        (2560, 1600)
    }
}

fn write_wallpapers(w: usize, h: usize) -> std::result::Result<(), String> {
    for dark in [false, true] {
        let p = wallpaper_path(dark);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let px = wallpaper::render(w, h, dark);
        crate::ui::gfx::write_png(&p, w as u32, h as u32, &px, false).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Apply: the backup is extended first (synchronously, so Restore is available at once), then
/// files are drawn and values written on a worker thread. false = nothing to do, already busy,
/// or the backup could not be written (then nothing is changed).
pub fn apply(c: Choices) -> bool {
    if !c.any() || BUSY.swap(true, Ordering::SeqCst) {
        return false;
    }
    let plan = plan(&c);
    let backup = load_backup().and_then(|b| {
        let mut saved = b.unwrap_or_default();
        // (Only before the first change: later they are ours.)
        if c.wallpaper && !saved.iter().any(is_wallpaper) {
            // (Without Explorer nobody may answer: one picture for all is saved below anyway.)
            let on = pictures().unwrap_or_else(|e| {
                log(&format!("look: the displays' own pictures could not be read: {e}"));
                Vec::new()
            });
            saved.extend(pictures_to_save(on));
        }
        extend_backup(&mut saved, &plan, c.wallpaper).map(|added| (saved, added))
    });
    let (saved, added) = match backup {
        Ok(b) => b,
        Err(e) => {
            log(&format!("look: {e}; nothing changed"));
            BUSY.store(false, Ordering::SeqCst);
            return false;
        }
    };
    if added || !backup_path().exists() {
        if let Err(e) = backup::save(&backup_path(), &backup::render_values(&saved)) {
            log(&format!("look: {e}; nothing changed"));
            BUSY.store(false, Ordering::SeqCst);
            return false;
        }
    }
    let spawned = crate::system::spawn_com("look-apply", false, move || {
        run_apply(&c, &plan);
        BUSY.store(false, Ordering::SeqCst);
    });
    if spawned.is_err() {
        BUSY.store(false, Ordering::SeqCst);
        return false;
    }
    true
}

fn run_apply(c: &Choices, plan: &[Entry]) {
    let t0 = std::time::Instant::now();
    // Files first: a value never points at a file that is not there yet.
    let cursors_ok = !c.cursors || cursors::write_all(&cursor_dir()).map_err(|e| log(&format!("look: cursor files: {e}"))).is_ok();
    let (w, h) = primary_resolution();
    let wall_ok = !c.wallpaper || write_wallpapers(w, h).map_err(|e| log(&format!("look: wallpaper files: {e}"))).is_ok();
    let mut failed = 0;
    for e in plan {
        let skip = (!cursors_ok && (e.key == CURSORS || e.key == SCHEMES)) || (!wall_ok && e.key == DESKTOP && e.name != "AutoColorization");
        if !skip && !write(e) {
            failed += 1;
        }
    }
    if c.cursors && cursors_ok {
        reload_cursors();
    }
    if c.wallpaper && wall_ok {
        // The variant for the appearance Windows ends up in (set before the theme broadcast,
        // so `follow_theme` finds it already right).
        let dark = match c.theme {
            LookTheme::Dark => true,
            LookTheme::Light => false,
            LookTheme::Keep => !light_now(),
        };
        set_wallpaper(&wallpaper_path(dark).to_string_lossy());
    }
    if c.accent || c.theme != LookTheme::Keep {
        broadcast_colors();
    }
    log(&format!("look: applied ({} values, {failed} failed, wallpaper {w}x{h}) in {} ms", plan.len(), t0.elapsed().as_millis()));
}

/// Restore every saved value, reload pointers and wallpaper, then delete the backup.
fn run_restore() -> bool {
    let saved = match load_backup() {
        Ok(b) => b.unwrap_or_default(),
        Err(e) => {
            log(&format!("look: {e}; nothing restored"));
            return false;
        }
    };
    let mut failed = 0;
    let mut wallpaper = None;
    let mut displays = Vec::new();
    for e in &saved {
        if e.key == DISPLAY {
            if let Data::Sz(p) = &e.data {
                displays.push((e.name.clone(), p.clone()));
            }
            continue;
        }
        if is_wallpaper(e) {
            wallpaper = Some(match &e.data {
                Data::Sz(s) | Data::ExpandSz(s) => s.clone(),
                _ => String::new(),
            });
            continue;
        }
        if !write(e) {
            failed += 1;
        }
    }
    if saved.iter().any(|e| e.key.eq_ignore_ascii_case(CURSORS)) {
        reload_cursors();
    }
    if let Some(w) = wallpaper {
        failed += (!set_wallpaper(&w) && !is_gone(&w)) as usize;
        failed += (!displays.is_empty() && !restore_pictures(&displays)) as usize;
    }
    if saved.iter().any(|e| e.key.eq_ignore_ascii_case(PERSONALIZE) || e.key.eq_ignore_ascii_case(DWM) || e.key.eq_ignore_ascii_case(ACCENT)) {
        broadcast_colors();
    }
    if failed == 0 {
        let _ = std::fs::remove_file(backup_path());
        log(&format!("look: restored {} values", saved.len()));
        true
    } else {
        // Kept: Restore can be tried again.
        log(&format!("look: restore wrote {} of {} values; the backup is kept", saved.len() - failed, saved.len()));
        false
    }
}

/// Restore on a worker thread (Settings). false = nothing saved or already busy.
pub fn restore() -> bool {
    if !backup_path().exists() || BUSY.swap(true, Ordering::SeqCst) {
        return false;
    }
    RESTORING.store(true, Ordering::SeqCst);
    let spawned = crate::system::spawn_com("look-restore", false, || {
        run_restore();
        RESTORING.store(false, Ordering::SeqCst);
        BUSY.store(false, Ordering::SeqCst);
    });
    if spawned.is_err() {
        RESTORING.store(false, Ordering::SeqCst);
        BUSY.store(false, Ordering::SeqCst);
        return false;
    }
    true
}

/// `aroot --restore-look` (uninstall): restore now, on this thread.
pub fn restore_now() -> bool {
    // (On a thread with COM: the pictures need it.)
    !backup_path().exists() || crate::system::spawn_com("look-restore", false, run_restore).is_ok_and(|t| t.join().unwrap_or(false))
}

/// Windows switched between light and dark ("ImmersiveColorSet"): while the wallpaper is still
/// one of Aroot's, the matching variant is set. Nothing else; no timers.
pub fn follow_theme() {
    if BUSY.load(Ordering::Relaxed) || !backup_path().exists() {
        return;
    }
    let (light, dark) = (wallpaper_path(false), wallpaper_path(true));
    let cur = current_wallpaper();
    let is = |p: &PathBuf| cur.eq_ignore_ascii_case(&p.to_string_lossy());
    let want = if light_now() { &light } else { &dark };
    if (is(&light) || is(&dark)) && !is(want) && want.exists() {
        let p = want.to_string_lossy().into_owned();
        let _ = std::thread::Builder::new().name("look-wallpaper".into()).spawn(move || {
            set_wallpaper(&p);
        });
    }
}

/// `aroot --look-render <dir>`: the pointer sheets, the pointer files and both wallpapers as
/// files in `dir`. Nothing is applied, no value is read or written.
#[cfg(aroot_dev)]
pub fn render(dir: &std::path::Path) -> Vec<String> {
    let mut report = Vec::new();
    let _ = std::fs::create_dir_all(dir);
    for size in [32usize, 64, 128] {
        let (px, w, h) = cursors::sheet(size);
        let p = dir.join(format!("cursors-{size}.png"));
        match crate::ui::gfx::write_png(&p, w as u32, h as u32, &px, false) {
            Ok(()) => report.push(format!("wrote {}", p.display())),
            Err(e) => report.push(format!("failed {}: {e}", p.display())),
        }
    }
    match cursors::write_all(&dir.join("cursors")) {
        Ok(files) => report.push(format!("wrote {} pointer files in {}", files.len(), dir.join("cursors").display())),
        Err(e) => report.push(format!("pointer files failed: {e}")),
    }
    let (w, h) = primary_resolution();
    for dark in [false, true] {
        let t0 = std::time::Instant::now();
        let px = wallpaper::render(w, h, dark);
        let p = dir.join(if dark { "wallpaper-dark.png" } else { "wallpaper-light.png" });
        match crate::ui::gfx::write_png(&p, w as u32, h as u32, &px, false) {
            Ok(()) => report.push(format!("wrote {} ({w}x{h}, {} ms)", p.display(), t0.elapsed().as_millis())),
            Err(e) => report.push(format!("failed {}: {e}", p.display())),
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_palette_matches_windows_layout() {
        // Windows' own default: base 0078D4 at index 3; the 8th colour is carried over.
        let old = [0x99, 0xEB, 0xFF, 0, 0x4C, 0xC2, 0xFF, 0, 0, 0x91, 0xF8, 0, 0, 0x78, 0xD4, 0, 0, 0x67, 0xC0, 0, 0, 0x3E, 0x92, 0, 0, 0x1A, 0x68, 0, 0xF7, 0x63, 0x0C, 0];
        let p = accent_palette(MAC_BLUE, Some(&old));
        assert_eq!(p.len(), 32);
        assert_eq!(&p[12..16], &[0x00, 0x7A, 0xFF, 0x00]);
        assert_eq!(&p[28..32], &[0xF7, 0x63, 0x0C, 0x00]);
        // Lighter before the base, darker after it.
        assert!(p[1] > p[5] && p[5] > p[9] && p[9] > p[13] && p[13] > p[17] && p[17] > p[21]);
        // DWM's AccentColor is ABGR: macOS blue = 0xFFFF7A00.
        assert_eq!(abgr([0x00, 0x7A, 0xFF]), 0xFFFF_7A00);
    }

    #[test]
    fn displays_with_pictures_of_their_own_are_saved() {
        let on = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        assert!(pictures_to_save(Vec::new()).is_empty());
        assert!(pictures_to_save(on(&[("a", "x.jpg")])).is_empty());
        assert!(pictures_to_save(on(&[("a", "x.jpg"), ("b", "x.jpg")])).is_empty(), "one picture: Wallpaper says it");
        let saved = pictures_to_save(on(&[("\\\\?\\DISPLAY#A", "C:\\x.jpg"), ("b", "C:\\y.jpg"), ("c", "")]));
        assert_eq!(saved.len(), 2);
        // It survives the file, beside the values.
        assert_eq!(backup::parse_values(&backup::render_values(&saved)), Some(saved.clone()));
        assert!(!saved.iter().any(is_wallpaper));
        assert!(is_wallpaper(&entry(DESKTOP, "WallPaper", Data::Sz(String::new()))));
    }

    #[test]
    fn a_deleted_picture_is_no_reason_to_try_again() {
        let dir = std::env::temp_dir();
        assert!(is_gone(&dir.join("aroot-no-such-picture.jpg").to_string_lossy()));
        assert!(!is_gone(&dir.to_string_lossy()));
        // No drive, no server, no picture at all: not known to be deleted.
        assert!(!is_gone("") && !is_gone("x.jpg"));
    }

    #[test]
    fn existing_backup_values_are_never_replaced() {
        let mut saved = vec![entry(DWM, "AccentColor", Data::Dword(1))];
        let plan = vec![entry(DWM, "AccentColor", Data::Dword(2))];
        assert_eq!(extend_backup(&mut saved, &plan, false), Ok(false));
        assert_eq!(saved, vec![entry(DWM, "AccentColor", Data::Dword(1))]);
    }
}
