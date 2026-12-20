//! Day and month names in Windows' display language, as macOS does: the language the system
//! is shown in names the days and months (an English Windows keeps English names, whatever the
//! region), while the region keeps deciding the time format (12 or 24 hours). Read once and
//! kept; `refresh` (WM_SETTINGCHANGE "intl") reads them again.

use std::sync::{Arc, Mutex};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Globalization::*;

use crate::util::from_wide;

/// What the clock and the calendar show.
struct Names {
    /// The display language's locale name, NUL-terminated ("en-US", "id-ID").
    locale: Vec<u16>,
    /// January ... December.
    months: [String; 12],
    /// Monday ... Sunday: full, abbreviated ("Mon") and shortest ("Mo").
    days: [String; 7],
    abbr: [String; 7],
    shortest: [String; 7],
}

static NAMES: Mutex<Option<Arc<Names>>> = Mutex::new(None);

/// LOCALE_NAME_MAX_LENGTH (winnls.h).
const NAME_MAX: usize = 85;

/// Used when the display language can't be read or has no names of its own.
const FALLBACK: &str = "en-US";

/// Read the names again at the next use (the display language or regional format changed).
pub fn refresh() {
    *NAMES.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn names() -> Arc<Names> {
    let mut g = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(|| Arc::new(load())).clone()
}

/// The display language: the user's first preferred UI language, else the default UI language,
/// made specific ("fr" -> "fr-FR") so every name and format exists for it.
fn display_locale() -> Option<String> {
    let mut name = None;
    unsafe {
        let (mut count, mut len) = (0u32, 0u32);
        if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut len).is_ok() && len > 1 && len < 4096 {
            let mut buf = vec![0u16; len as usize];
            if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, Some(PWSTR(buf.as_mut_ptr())), &mut len).is_ok() {
                // A list of NUL-terminated names: the first one.
                let first = buf.split(|&c| c == 0).next().unwrap_or(&[]);
                if !first.is_empty() {
                    name = Some(String::from_utf16_lossy(first));
                }
            }
        }
        if name.is_none() {
            let mut buf = [0u16; NAME_MAX];
            let n = LCIDToLocaleName(GetUserDefaultUILanguage() as u32, Some(&mut buf), 0);
            if n > 1 {
                name = Some(from_wide(&buf));
            }
        }
    }
    let name = name?;
    let mut out = [0u16; NAME_MAX];
    let w = crate::util::wide(&name);
    let n = unsafe { ResolveLocaleName(PCWSTR(w.as_ptr()), Some(&mut out)) };
    Some(if n > 1 { from_wide(&out) } else { name }).filter(|s| !s.is_empty())
}

fn info(locale: &[u16], what: u32) -> Option<String> {
    let mut buf = [0u16; 80];
    let n = unsafe { GetLocaleInfoEx(PCWSTR(locale.as_ptr()), what, Some(&mut buf)) };
    Some(from_wide(&buf)).filter(|s| n > 1 && !s.trim().is_empty())
}

fn load_for(name: &str) -> Option<Names> {
    let locale = crate::util::wide(name);
    let months: [String; 12] = std::array::from_fn(|i| info(&locale, LOCALE_SMONTHNAME1 + i as u32).unwrap_or_default());
    let days: [String; 7] = std::array::from_fn(|i| info(&locale, LOCALE_SDAYNAME1 + i as u32).unwrap_or_default());
    let abbr: [String; 7] = std::array::from_fn(|i| info(&locale, LOCALE_SABBREVDAYNAME1 + i as u32).unwrap_or_default());
    let shortest: [String; 7] = std::array::from_fn(|i| info(&locale, LOCALE_SSHORTESTDAYNAME1 + i as u32).unwrap_or_default());
    let complete = months.iter().chain(&days).chain(&abbr).chain(&shortest).all(|s| !s.is_empty());
    complete.then_some(Names { locale, months, days, abbr, shortest })
}

fn load() -> Names {
    display_locale().and_then(|n| load_for(&n)).or_else(|| load_for(FALLBACK)).unwrap_or_else(|| {
        // No locale data at all: English, as the UI is.
        const M: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
        const D: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
        Names {
            locale: crate::util::wide(FALLBACK),
            months: M.map(String::from),
            days: D.map(String::from),
            abbr: D.map(|d| d[..3].to_string()),
            shortest: D.map(|d| d[..2].to_string()),
        }
    })
}

/// The month's name, 1 = January.
pub fn month(m: u32) -> String {
    names().months[(m.clamp(1, 12) - 1) as usize].clone()
}

/// A weekday's name, 0 = Monday ... 6 = Sunday.
pub fn day(wd: usize) -> String {
    names().days[wd % 7].clone()
}

/// A weekday's abbreviated name ("Mon").
pub fn day_abbr(wd: usize) -> String {
    names().abbr[wd % 7].clone()
}

/// A weekday's shortest name ("Mo"), for a month grid's header.
pub fn day_shortest(wd: usize) -> String {
    names().shortest[wd % 7].clone()
}

/// Today's date for the menu bar clock, macOS's layout ("Wed 17 Dec"), in the display language.
pub fn clock_date() -> String {
    let n = names();
    let mut d = [0u16; 64];
    let r = unsafe { GetDateFormatEx(PCWSTR(n.locale.as_ptr()), ENUM_DATE_FORMATS_FLAGS(0), None, windows::core::w!("ddd d MMM"), Some(&mut d), PCWSTR::null()) };
    if r > 1 {
        from_wide(&d)
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_names_stay_english() {
        let n = load_for("en-US").expect("en-US names");
        assert_eq!(n.months[11], "December");
        assert_eq!(n.days[0], "Monday");
        assert_eq!(n.abbr[2], "Wed");
        assert_eq!(n.shortest[6], "Su");
    }

    #[test]
    fn another_language_names_its_own() {
        let n = load_for("id-ID").expect("id-ID names");
        assert_eq!(n.months[11], "Desember");
        assert_eq!(n.days[0], "Senin");
        assert!(load_for("xx-not-a-locale").is_none());
    }

    #[test]
    fn the_clock_has_a_date() {
        assert!(!clock_date().is_empty());
        assert!(!month(12).is_empty() && !day(0).is_empty());
    }
}
