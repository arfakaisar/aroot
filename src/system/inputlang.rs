//! Keyboard layouts for the menu bar's input menu (macOS): the installed ones, the front app's
//! and switching it. Nothing here runs by itself: the app asks on a focus change, when the shell
//! reports a language change (`HSHELL_LANGUAGE`) and after its own switch.
//!
//! A layout belongs to a thread, so "the current one" is that of the window with the focus. Only
//! window and thread ids are used, no process handle.

use std::sync::Mutex;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayout, GetKeyboardLayoutList, HKL};
use windows::Win32::UI::Shell::SHLoadIndirectString;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::{from_wide, wide};

/// The shell hook's code for a changed keyboard language.
pub const HSHELL_LANGUAGE: u32 = 8;

/// One installed layout.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Layout {
    /// Its `HKL`: language in the low word, keyboard in the high word.
    pub hkl: isize,
    /// What the menu bar shows ("EN", "ID"; "US" / "GB" when a language is there twice).
    pub code: String,
    /// The language ("English (United States)").
    pub language: String,
    /// The keyboard, when the language alone doesn't tell ("United Kingdom").
    pub keyboard: String,
}

/// The last answer of `layouts`: the names take registry reads, the list itself is one call.
static CACHE: Mutex<Vec<Layout>> = Mutex::new(Vec::new());

/// The layouts installed for this user, in Windows' order.
pub fn layouts() -> Vec<Layout> {
    let mut buf = [HKL::default(); 64];
    let n = unsafe { GetKeyboardLayoutList(Some(&mut buf)) }.clamp(0, buf.len() as i32) as usize;
    let mut ids: Vec<isize> = Vec::new();
    for h in &buf[..n] {
        if !ids.contains(&(h.0 as isize)) {
            ids.push(h.0 as isize);
        }
    }
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if !c.iter().map(|l| l.hkl).eq(ids.iter().copied()) {
        *c = label(ids.iter().map(|&h| read(h)).collect());
    }
    c.clone()
}

/// What Windows knows about one layout.
struct Raw {
    hkl: isize,
    /// ISO 639 language and ISO 3166 country of the input language.
    lang: String,
    country: String,
    language: String,
    keyboard: String,
}

fn locale(langid: u32, what: u32) -> String {
    let mut name = [0u16; 85];
    let mut buf = [0u16; 128];
    unsafe {
        if LCIDToLocaleName(langid, Some(&mut name), 0) < 2 || GetLocaleInfoEx(PCWSTR(name.as_ptr()), what, Some(&mut buf)) < 2 {
            return String::new();
        }
    }
    from_wide(&buf)
}

fn read(hkl: isize) -> Raw {
    let lang = (hkl as u32) & 0xFFFF;
    Raw {
        hkl,
        lang: locale(lang, LOCALE_SISO639LANGNAME),
        country: locale(lang, LOCALE_SISO3166CTRYNAME),
        language: locale(lang, LOCALE_SLOCALIZEDDISPLAYNAME),
        keyboard: keyboard_name(hkl),
    }
}

/// Codes and names that tell the layouts apart: the language's code, its country when the
/// language is there for more than one, a number when even that is the same.
fn label(raw: Vec<Raw>) -> Vec<Layout> {
    let upper = |s: &str| if s.is_empty() { "?".to_string() } else { s.to_uppercase() };
    let base: Vec<String> = raw
        .iter()
        .map(|r| {
            let twice = raw.iter().any(|o| o.lang == r.lang && o.country != r.country);
            upper(if twice && !r.country.is_empty() { &r.country } else { &r.lang })
        })
        .collect();
    raw.iter()
        .enumerate()
        .map(|(i, r)| {
            let same = base.iter().filter(|b| **b == base[i]).count() > 1;
            let nth = base[..=i].iter().filter(|b| **b == base[i]).count();
            let named = raw.iter().any(|o| o.hkl != r.hkl && o.language == r.language);
            Layout {
                hkl: r.hkl,
                code: if same { format!("{}{nth}", base[i]) } else { base[i].clone() },
                language: if r.language.is_empty() { r.keyboard.clone() } else { r.language.clone() },
                keyboard: if named { r.keyboard.clone() } else { String::new() },
            }
        })
        .collect()
}

const LAYOUTS: &str = "SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts";

fn reg_sz(sub: &str, name: PCWSTR) -> Option<String> {
    let mut buf = [0u16; 260];
    let mut n = std::mem::size_of_val(&buf) as u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, &HSTRING::from(sub), name, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut n)) };
    (r == ERROR_SUCCESS).then(|| from_wide(&buf)).filter(|s| !s.is_empty())
}

/// The registry name of the layout behind an `HKL`: its high word, all of it for an old-style
/// IME (0xEnnn), or (0xFnnn) the one whose `Layout Id` is nnn.
fn klid(hkl: isize) -> Option<String> {
    let hi = (hkl as u32) >> 16;
    match hi & 0xF000 {
        0xE000 => return Some(format!("{:08X}", hkl as u32)),
        0xF000 => {}
        _ => return Some(format!("{hi:08X}")),
    }
    let id = hi & 0xFFF;
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, &HSTRING::from(LAYOUTS), None, KEY_READ, &mut key) != ERROR_SUCCESS {
            return None;
        }
        let mut found = None;
        let mut name = [0u16; 32];
        for i in 0..2000u32 {
            let mut n = name.len() as u32;
            if RegEnumKeyExW(key, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None) != ERROR_SUCCESS {
                break;
            }
            let sub = String::from_utf16_lossy(&name[..n as usize]);
            if reg_sz(&format!("{LAYOUTS}\\{sub}"), w!("Layout Id")).and_then(|v| u32::from_str_radix(&v, 16).ok()) == Some(id) {
                found = Some(sub);
                break;
            }
        }
        let _ = RegCloseKey(key);
        found
    }
}

/// The keyboard's name in Windows' language ("US", "United Kingdom Extended").
fn keyboard_name(hkl: isize) -> String {
    let Some(sub) = klid(hkl).map(|k| format!("{LAYOUTS}\\{k}")) else { return String::new() };
    let shown = reg_sz(&sub, w!("Layout Display Name")).and_then(|res| {
        let mut buf = [0u16; 260];
        let w = wide(&res);
        unsafe { SHLoadIndirectString(PCWSTR(w.as_ptr()), &mut buf, None) }.ok().map(|_| from_wide(&buf)).filter(|s| !s.is_empty())
    });
    shown.or_else(|| reg_sz(&sub, w!("Layout Text"))).unwrap_or_default()
}

/// The window that gets the typing in front window `h`, and its thread (a Store app's content
/// belongs to another process than its frame).
fn target(h: HWND) -> (HWND, u32) {
    unsafe {
        let tid = GetWindowThreadProcessId(h, None);
        let mut gi = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        if tid != 0 && GetGUIThreadInfo(tid, &mut gi).is_ok() && !gi.hwndFocus.is_invalid() {
            let f = GetWindowThreadProcessId(gi.hwndFocus, None);
            if f != 0 {
                return (gi.hwndFocus, f);
            }
        }
        (h, tid)
    }
}

/// The layout typing in front window `h` uses (None: not known, e.g. a console).
pub fn current(h: HWND) -> Option<isize> {
    if h.is_invalid() {
        return None;
    }
    let (_, tid) = target(h);
    let k = if tid == 0 { HKL::default() } else { unsafe { GetKeyboardLayout(tid) } };
    (!k.is_invalid()).then_some(k.0 as isize)
}

/// Ask the app of window `h` to type with layout `hkl`, the way Windows' own switcher does
/// (the app may refuse). false = the request could not be delivered.
pub fn switch(h: HWND, hkl: isize) -> bool {
    let (to, _) = target(h);
    unsafe { PostMessageW(Some(to), WM_INPUTLANGCHANGEREQUEST, WPARAM(0), LPARAM(hkl)) }.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(hkl: isize, lang: &str, country: &str, language: &str, keyboard: &str) -> Raw {
        Raw { hkl, lang: lang.into(), country: country.into(), language: language.into(), keyboard: keyboard.into() }
    }

    #[test]
    fn codes_tell_layouts_apart() {
        let codes = |v: Vec<Raw>| label(v).into_iter().map(|l| (l.code, l.keyboard)).collect::<Vec<_>>();
        let both = |a: (&str, &str), b: (&str, &str)| vec![(a.0.to_string(), a.1.to_string()), (b.0.to_string(), b.1.to_string())];
        let us = || raw(0x0409_0409, "en", "US", "English (United States)", "US");
        // Different languages: the language, no keyboard name needed.
        assert_eq!(codes(vec![us(), raw(0x0411_0411, "ja", "JP", "Japanese (Japan)", "Japanese")]), both(("EN", ""), ("JA", "")));
        // One language of two countries: the country.
        assert_eq!(codes(vec![us(), raw(0x0809_0809, "en", "GB", "English (United Kingdom)", "United Kingdom")]), both(("US", ""), ("GB", "")));
        // Two keyboards of one language: numbered, and named in the menu.
        let intl = raw(0x0002_0409, "en", "US", "English (United States)", "United States-International");
        assert_eq!(codes(vec![us(), intl]), both(("EN1", "US"), ("EN2", "United States-International")));
        // A language without a code still shows something.
        assert_eq!(codes(vec![us(), raw(0x1000, "", "", "", "Custom")])[1].0, "?");
    }

    #[test]
    fn keyboard_ids() {
        assert_eq!(klid(0x0409_0409).as_deref(), Some("00000409"));
        assert_eq!(klid(0x0809_0421).as_deref(), Some("00000809"));
        assert_eq!(klid(0xE001_0411u32 as i32 as isize).as_deref(), Some("E0010411"));
    }

    #[test]
    fn installed_layouts_have_names() {
        // Read only: whatever this PC has.
        assert!(layouts().iter().all(|l| !l.code.is_empty() && !l.language.is_empty()));
    }
}
