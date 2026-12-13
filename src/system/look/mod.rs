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

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{Accent, Config, LookTheme};
use crate::util::{log, wide};

const PERSONALIZE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
const DWM: &str = "Software\\Microsoft\\Windows\\DWM";
const ACCENT: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent";
const DESKTOP: &str = "Control Panel\\Desktop";
const CURSORS: &str = "Control Panel\\Cursors";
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

// ---------------------------------------------------------------- registry values

/// A registry value's data. `None` = the value did not exist (Restore deletes it).
#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    None,
    Dword(u32),
    Sz(String),
    ExpandSz(String),
    Binary(Vec<u8>),
}

/// One value under `HKEY_CURRENT_USER` (`name` "" = the key's default value).
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub key: String,
    pub name: String,
    pub data: Data,
}

/// One of Explorer's per-user policy values (`shell::takeover`'s parts): 1, or deleted.
pub(crate) fn entry_for_policy(name: &str, on: bool) -> Entry {
    entry("Software\\Policies\\Microsoft\\Windows\\Explorer", name, if on { Data::Dword(1) } else { Data::None })
}

fn entry(key: &str, name: &str, data: Data) -> Entry {
    Entry { key: key.into(), name: name.into(), data }
}

/// One value under `HKEY_CURRENT_USER` (also used by "Take over Windows", `shell::takeover`).
pub(crate) fn read(key: &str, name: &str) -> Data {
    let (k, n) = (wide(key), wide(name));
    let mut ty = REG_VALUE_TYPE(0);
    let mut size = 0u32;
    unsafe {
        let r = RegGetValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_ANY | RRF_NOEXPAND, Some(&mut ty), None, Some(&mut size));
        if r != ERROR_SUCCESS {
            return Data::None;
        }
        let mut buf = vec![0u8; size as usize + 2];
        let mut size = buf.len() as u32;
        let r = RegGetValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_ANY | RRF_NOEXPAND, Some(&mut ty), Some(buf.as_mut_ptr() as *mut _), Some(&mut size));
        if r != ERROR_SUCCESS {
            return Data::None;
        }
        buf.truncate(size as usize);
        let text = || {
            let w: Vec<u16> = buf.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
            crate::util::from_wide(&w)
        };
        match ty {
            REG_DWORD if buf.len() >= 4 => Data::Dword(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]])),
            REG_SZ => Data::Sz(text()),
            REG_EXPAND_SZ => Data::ExpandSz(text()),
            _ => Data::Binary(buf),
        }
    }
}

/// Write (or, for `Data::None`, delete) one value under `HKEY_CURRENT_USER`. Never HKLM.
pub(crate) fn write(e: &Entry) -> bool {
    let (k, n) = (wide(&e.key), wide(&e.name));
    unsafe {
        let set = |ty: REG_VALUE_TYPE, bytes: &[u8]| RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), ty.0, Some(bytes.as_ptr() as *const _), bytes.len() as u32) == ERROR_SUCCESS;
        let text = |s: &str| -> Vec<u8> { wide(s).iter().flat_map(|c| c.to_le_bytes()).collect() };
        match &e.data {
            Data::None => {
                let r = RegDeleteKeyValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()));
                r == ERROR_SUCCESS || r == ERROR_FILE_NOT_FOUND
            }
            Data::Dword(v) => set(REG_DWORD, &v.to_le_bytes()),
            Data::Sz(s) => set(REG_SZ, &text(s)),
            Data::ExpandSz(s) => set(REG_EXPAND_SZ, &text(s)),
            Data::Binary(b) => set(REG_BINARY, b),
        }
    }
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

pub(crate) fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o
}

/// The backup as JSON: `{"version":1,"values":[{"key","name","type","data"}, ...]}` with type
/// `dword` (number), `sz` / `expand_sz` (string), `binary` (hex string) or `none` (no data).
pub fn render_backup(entries: &[Entry]) -> String {
    let mut s = String::from("{\n  \"version\": 1,\n  \"values\": [\n");
    s.push_str(&render_entries(entries));
    s.push_str("  ]\n}\n");
    s
}

/// The `values` array's lines (one entry per line, 4 spaces in).
pub(crate) fn render_entries(entries: &[Entry]) -> String {
    let mut s = String::new();
    for (i, e) in entries.iter().enumerate() {
        let (ty, data) = match &e.data {
            Data::None => ("none", "null".to_string()),
            Data::Dword(v) => ("dword", v.to_string()),
            Data::Sz(t) => ("sz", format!("\"{}\"", esc(t))),
            Data::ExpandSz(t) => ("expand_sz", format!("\"{}\"", esc(t))),
            Data::Binary(b) => ("binary", format!("\"{}\"", b.iter().map(|x| format!("{x:02x}")).collect::<String>())),
        };
        s.push_str(&format!("    {{\"key\": \"{}\", \"name\": \"{}\", \"type\": \"{ty}\", \"data\": {data}}}", esc(&e.key), esc(&e.name)));
        s.push_str(if i + 1 < entries.len() { ",\n" } else { "\n" });
    }
    s
}

pub fn parse_backup(text: &str) -> Option<Vec<Entry>> {
    let doc = crate::system::json::parse(text).ok()?;
    parse_entries(&doc)
}

/// The `values` array of a parsed backup (None: missing or one entry unreadable).
pub(crate) fn parse_entries(doc: &crate::system::json::Value) -> Option<Vec<Entry>> {
    parse_entries_in(doc, "values")
}

/// An array of entries under `field` (same format as `values`).
pub(crate) fn parse_entries_in(doc: &crate::system::json::Value, field: &str) -> Option<Vec<Entry>> {
    let mut out = Vec::new();
    for v in doc.get(field)?.arr()? {
        let key = v.get("key")?.str()?.to_string();
        let name = v.get("name")?.str()?.to_string();
        let d = v.get("data");
        let data = match v.get("type")?.str()? {
            "none" => Data::None,
            "dword" => Data::Dword(d?.num()? as u32),
            "sz" => Data::Sz(d?.str()?.to_string()),
            "expand_sz" => Data::ExpandSz(d?.str()?.to_string()),
            "binary" => {
                let h = d?.str()?;
                if h.len() % 2 != 0 {
                    return None;
                }
                Data::Binary((0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16)).collect::<std::result::Result<Vec<u8>, _>>().ok()?)
            }
            _ => return None,
        };
        out.push(Entry { key, name, data });
    }
    Some(out)
}

fn load_backup() -> Option<Vec<Entry>> {
    parse_backup(&std::fs::read_to_string(backup_path()).ok()?)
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

/// Add to `saved` the current data of every value `plan` (and the wallpaper call) will touch
/// that is not saved yet. true = something was added.
fn extend_backup(saved: &mut Vec<Entry>, plan: &[Entry], wallpaper: bool) -> bool {
    let mut targets: Vec<(String, String)> = plan.iter().map(|e| (e.key.clone(), e.name.clone())).collect();
    if wallpaper {
        targets.push((DESKTOP.into(), "Wallpaper".into()));
    }
    let mut added = false;
    for (k, n) in targets {
        if !saved.iter().any(|e| e.key.eq_ignore_ascii_case(&k) && e.name.eq_ignore_ascii_case(&n)) {
            let data = read(&k, &n);
            saved.push(Entry { key: k, name: n, data });
            added = true;
        }
    }
    added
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

fn set_wallpaper(path: &str) {
    let w = wide(path);
    unsafe {
        if let Err(e) = SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, Some(w.as_ptr() as *mut _), spi_flags()) {
            log(&format!("look: SPI_SETDESKWALLPAPER failed: {e}"));
        }
    }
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
    let mut saved = load_backup().unwrap_or_default();
    if extend_backup(&mut saved, &plan, c.wallpaper) || !backup_path().exists() {
        let _ = std::fs::create_dir_all(crate::config::dir());
        if let Err(e) = std::fs::write(backup_path(), render_backup(&saved)) {
            log(&format!("look: cannot save the backup, nothing changed: {e}"));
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
    let Some(saved) = load_backup() else {
        log("look: no readable backup, nothing restored");
        return false;
    };
    let mut failed = 0;
    let mut wallpaper = None;
    for e in &saved {
        if e.key.eq_ignore_ascii_case(DESKTOP) && e.name.eq_ignore_ascii_case("Wallpaper") {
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
        set_wallpaper(&w);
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
    !backup_path().exists() || run_restore()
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
        let _ = std::thread::Builder::new().name("look-wallpaper".into()).spawn(move || set_wallpaper(&p));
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
    fn backup_round_trips_every_type() {
        let e = vec![
            entry(CURSORS, "Arrow", Data::Sz("C:\\Windows\\cursors\\aero_arrow.cur".into())),
            entry(CURSORS, "", Data::Sz("Windows \"Default\"".into())),
            entry(CURSORS, "Pin", Data::None),
            entry(DWM, "AccentColor", Data::Dword(0xFFD4_7800)),
            entry(SCHEMES, "Aroot", Data::ExpandSz("%SystemRoot%\\cursors\\a.cur,".into())),
            entry(ACCENT, "AccentPalette", Data::Binary(vec![0x99, 0xEB, 0xFF, 0x00, 0x0C])),
        ];
        assert_eq!(parse_backup(&render_backup(&e)), Some(e));
        assert_eq!(parse_backup("{\"version\":1,\"values\":[{\"key\":\"a\",\"name\":\"b\",\"type\":\"what\",\"data\":1}]}"), None);
    }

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
    fn existing_backup_values_are_never_replaced() {
        let mut saved = vec![entry(DWM, "AccentColor", Data::Dword(1))];
        let plan = vec![entry(DWM, "AccentColor", Data::Dword(2))];
        assert!(!extend_backup(&mut saved, &plan, false));
        assert_eq!(saved, vec![entry(DWM, "AccentColor", Data::Dword(1))]);
    }
}
