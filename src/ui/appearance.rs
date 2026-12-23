//! System appearance settings the HIG asks us to honour (see vault `Design/HIG Visual System`
//! and `Design/HIG Motion, Input and Accessibility`):
//! - Contrast themes (macOS "Increase Contrast"): `SPI_GETHIGHCONTRAST`.
//! - The user's accent colour (macOS `controlAccentColor`): Explorer's `AccentPalette`.
//! - Reduce Motion: Windows "Animation effects" (`SPI_GETCLIENTAREAANIMATION`).
//!
//! Everything is read once and cached; `refresh()` re-reads it on `WM_SETTINGCHANGE`, so
//! nothing here polls (Event Model).

use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{Accent, Tri};

/// 0 = unread, 1 = off, 2 = on.
static HIGH_CONTRAST: AtomicU8 = AtomicU8::new(0);
static ANIMATIONS: AtomicU8 = AtomicU8::new(0);
/// Accent base colour as 0x00RRGGBB, plus a flag in the top byte: 1 = read, 2 = Windows default blue.
static ACCENT: AtomicU32 = AtomicU32::new(0);
/// Reduce Motion override from config (0 = auto, 1 = on, 2 = off).
static MOTION_OVERRIDE: AtomicU8 = AtomicU8::new(0);

/// Windows' factory accent (#0078D4). While it is still set, the user never picked an
/// accent, so `accent=auto` uses macOS blue instead.
const WINDOWS_DEFAULT_ACCENT: u32 = 0x0078D4;

fn read_high_contrast() -> bool {
    let mut hc = HIGHCONTRASTW { cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    unsafe {
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, Some(&mut hc as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_ok()
            && hc.dwFlags.contains(HCF_HIGHCONTRASTON)
    }
}

fn read_animations() -> bool {
    // Over Remote Desktop every frame crosses the network (`app/session.rs` reads this again).
    if unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0 {
        return false;
    }
    let mut on = BOOL(1);
    unsafe {
        if SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_err() {
            return true;
        }
    }
    on.as_bool()
}

/// Explorer's 8-swatch accent palette (RGBA): Light3, Light2, Light1, Base, Dark1, Dark2, Dark3, -.
fn read_accent_palette() -> Option<[[u8; 4]; 8]> {
    let mut buf = [0u8; 32];
    let mut size = buf.len() as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent"),
            w!("AccentPalette"),
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        )
    };
    if r != ERROR_SUCCESS || size < 32 {
        return None;
    }
    let mut out = [[0u8; 4]; 8];
    for (i, c) in out.iter_mut().enumerate() {
        c.copy_from_slice(&buf[i * 4..i * 4 + 4]);
    }
    Some(out)
}

fn rgb_u32(c: [u8; 4]) -> u32 {
    (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32
}

/// sRGB relative luminance (WCAG) of 0..1 channels.
pub fn luminance(r: f32, g: f32, b: f32) -> f32 {
    let lin = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

fn read_accent() -> u32 {
    let Some(p) = read_accent_palette() else { return 1 << 24 | 2 << 24 | WINDOWS_DEFAULT_ACCENT };
    let base = p[3];
    // Selected rows draw white text on the accent: keep at least ~4.5:1 by stepping to the
    // darker swatch when the base is light (yellow, light green, ...).
    let f = |c: [u8; 4]| luminance(c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0);
    let pick = if f(base) > 0.18 { if f(p[4]) > 0.18 { p[5] } else { p[4] } } else { base };
    let default = if rgb_u32(base) == WINDOWS_DEFAULT_ACCENT { 2 << 24 } else { 0 };
    1 << 24 | default | rgb_u32(pick)
}

fn cached(cell: &AtomicU8, read: fn() -> bool) -> bool {
    match cell.load(Ordering::Relaxed) {
        0 => {
            let v = read();
            cell.store(if v { 2 } else { 1 }, Ordering::Relaxed);
            v
        }
        v => v == 2,
    }
}

/// A Windows contrast theme is active (HIG "Increase Contrast"): opaque surfaces in the
/// user's system colours, borders instead of shadows, no sheen.
pub fn high_contrast() -> bool {
    cached(&HIGH_CONTRAST, read_high_contrast)
}

/// Reduce Motion is on: Windows "Animation effects" is off, or `reduce_motion=on`.
pub fn reduce_motion() -> bool {
    match MOTION_OVERRIDE.load(Ordering::Relaxed) {
        1 => true,
        2 => false,
        _ => !cached(&ANIMATIONS, read_animations),
    }
}

pub fn set_motion_override(t: Tri) {
    MOTION_OVERRIDE.store(
        match t {
            Tri::Auto => 0,
            Tri::On => 1,
            Tri::Off => 2,
        },
        Ordering::Relaxed,
    );
}

/// Settings > Appearance > Highlight colour (`Accent::SWATCHES` index; 0 = from the accent).
static HIGHLIGHT: AtomicU8 = AtomicU8::new(0);

/// The highlight colour chosen in Settings (`highlight` in config.ini).
pub fn set_highlight(mode: Accent) {
    let k = Accent::SWATCHES.iter().position(|a| *a == mode).unwrap_or(0);
    HIGHLIGHT.store(k as u8, Ordering::Relaxed);
}

/// The colour behind selected text (macOS "Highlight colour"): the accent, or the swatch
/// picked for it.
pub fn highlight(accent: D2D1_COLOR_F, dark: bool) -> D2D1_COLOR_F {
    let mode = Accent::SWATCHES[(HIGHLIGHT.load(Ordering::Relaxed) as usize).min(Accent::SWATCHES.len() - 1)];
    match swatch(mode, dark) {
        Some((r, g, b)) => rgb(r, g, b),
        None => accent,
    }
}

/// The accent colour for menus, switches, selection and "today" (white text on top).
pub fn accent(mode: Accent, dark: bool) -> D2D1_COLOR_F {
    let blue = if dark { rgb(0, 145, 255) } else { rgb(0, 136, 255) };
    if mode == Accent::Blue {
        return blue;
    }
    if let Some((r, g, b)) = swatch(mode, dark) {
        // Selected rows draw white text on the accent: light swatches (yellow, orange, green,
        // graphite) step darker along their own hue, as Windows' palette does for its accents.
        return for_white_text(rgb(r, g, b));
    }
    let mut v = ACCENT.load(Ordering::Relaxed);
    if v == 0 {
        v = read_accent();
        ACCENT.store(v, Ordering::Relaxed);
    }
    let windows_default = v & (2 << 24) != 0;
    if mode == Accent::Auto && windows_default {
        return blue;
    }
    rgb((v >> 16 & 0xFF) as u8, (v >> 8 & 0xFF) as u8, (v & 0xFF) as u8)
}

/// The colour of an Appearance swatch as it shows in Settings (Apple's system colours, light
/// and dark variants). None = Multicolour / Windows (follow the Windows accent).
pub fn swatch(mode: Accent, dark: bool) -> Option<(u8, u8, u8)> {
    let (l, d) = match mode {
        Accent::Auto | Accent::System => return None,
        Accent::Blue => ((0, 122, 255), (10, 132, 255)),
        Accent::Purple => ((175, 82, 222), (191, 90, 242)),
        Accent::Pink => ((255, 45, 85), (255, 55, 95)),
        Accent::Red => ((255, 59, 48), (255, 69, 58)),
        Accent::Orange => ((255, 149, 0), (255, 159, 10)),
        Accent::Yellow => ((255, 204, 0), (255, 214, 10)),
        Accent::Green => ((40, 205, 65), (50, 215, 75)),
        Accent::Graphite => ((142, 142, 147), (152, 152, 157)),
    };
    Some(if dark { d } else { l })
}

/// `c` made darker (same hue) until white text on it reaches 4.5:1 (luminance <= 0.183).
fn for_white_text(c: D2D1_COLOR_F) -> D2D1_COLOR_F {
    let mut k = 1.0f32;
    while k > 0.3 && luminance(c.r * k, c.g * k, c.b * k) > 0.183 {
        k -= 0.02;
    }
    D2D1_COLOR_F { r: c.r * k, g: c.g * k, b: c.b * k, a: 1.0 }
}

/// A system colour (`COLOR_WINDOW`, `COLOR_HIGHLIGHT`, ...) for contrast themes.
pub fn sys_color(index: SYS_COLOR_INDEX) -> D2D1_COLOR_F {
    let c = unsafe { GetSysColor(index) };
    rgb((c & 0xFF) as u8, (c >> 8 & 0xFF) as u8, (c >> 16 & 0xFF) as u8)
}

fn rgb(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }
}

/// Re-read everything after `WM_SETTINGCHANGE`. Returns true when something that changes
/// how aroot looks or moves has changed (then rebuild the palette and redraw).
pub fn refresh() -> bool {
    let hc = read_high_contrast();
    let anim = read_animations();
    let acc = read_accent();
    let old_hc = HIGH_CONTRAST.swap(if hc { 2 } else { 1 }, Ordering::Relaxed);
    let old_anim = ANIMATIONS.swap(if anim { 2 } else { 1 }, Ordering::Relaxed);
    let old_acc = ACCENT.swap(acc, Ordering::Relaxed);
    (old_hc != 0 && (old_hc == 2) != hc) || (old_anim != 0 && (old_anim == 2) != anim) || (old_acc != 0 && old_acc != acc)
}
