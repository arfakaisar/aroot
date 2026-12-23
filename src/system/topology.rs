//! The displays as they are now, each with an identity that outlives a restart, another port and
//! a new driver (ADR-038).
//!
//! Windows' own name for a display (`DISPLAY1`) belongs to an output of the graphics driver: after
//! a driver update or with another dock the same panel can get another number. The settings that
//! name a display (`dock_display`, `dock_last`, `widgets_display`) keep the display's own id
//! instead, with its name for people behind it: `ACR0A3F#5&1A2B3C&0&UID4353 (XB271HU)`. The part
//! before the `#` is the maker and product from its EDID, the rest says where it is plugged in.
//!
//! A saved display is found by the whole id; else (another port) by maker and product, when just
//! one connected display has them; else by an old `DISPLAY1` name. One that is not connected
//! keeps its place in the file and is found again when it is back.
//!
//! The rectangles are read fresh on every call (cheap). The names behind them, which ask the
//! driver, are read once per change of the displays (`changed`, or another set of monitors).

use std::sync::Mutex;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

use crate::util::{from_wide, wide};

/// One display of the desktop.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub rect: RECT,
    pub scale: f32,
    pub primary: bool,
    /// Windows' name without the `\\.\` prefix (`DISPLAY2`).
    gdi: String,
    monitor: isize,
    /// The panels showing it (id, name for people): one, or several while mirrored.
    panels: Vec<(String, String)>,
}

impl Display {
    /// What a setting keeps to find this display again: its id and, for people, its name.
    pub fn key(&self) -> String {
        match self.panels.first() {
            Some((id, name)) if name.is_empty() => id.clone(),
            Some((id, name)) => format!("{id} ({name})"),
            None => self.gdi.clone(),
        }
    }

    /// Its name for people: "Built-in Display", "XB271HU", or "Display 2" when it has none.
    pub fn name(&self) -> String {
        match self.panels.first() {
            Some((_, name)) if !name.is_empty() => name.clone(),
            _ => gdi_label(&self.gdi),
        }
    }

    /// Refresh rate (Hz).
    pub fn rate(&self) -> Option<u32> {
        let name = wide(&format!(r"\\.\{}", self.gdi));
        let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
        (unsafe { EnumDisplaySettingsW(PCWSTR(name.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool() && dm.dmDisplayFrequency > 1).then_some(dm.dmDisplayFrequency)
    }
}

/// The panels behind each display, and the set of monitors they were read for.
type Names = (Vec<(isize, String)>, Vec<Vec<(String, String)>>);
static NAMES: Mutex<Option<Names>> = Mutex::new(None);

/// A display change was reported: the names are read again at the next call.
pub fn changed() {
    *NAMES.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Every display, in Windows' order.
pub fn displays() -> Vec<Display> {
    unsafe extern "system" fn add(h: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<Display>);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(h, &mut mi as *mut _ as *mut MONITORINFO).as_bool() {
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            v.push(Display {
                rect: mi.monitorInfo.rcMonitor,
                scale: dx as f32 / 96.0,
                primary: mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                gdi: gdi_name(&from_wide(&mi.szDevice)),
                monitor: h.0 as isize,
                panels: Vec::new(),
            });
        }
        TRUE
    }
    let mut v: Vec<Display> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut v as *mut _ as isize));
    }
    let set: Vec<(isize, String)> = v.iter().map(|d| (d.monitor, d.gdi.clone())).collect();
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if names.as_ref().is_none_or(|n| n.0 != set) {
        let found = super::display::active_panels();
        let panels = v.iter().map(|d| found.iter().filter(|p| gdi_name(&p.gdi) == d.gdi).filter_map(|p| Some((panel_id(&p.path)?, clean_name(&p.name)))).collect()).collect();
        *names = Some((set, panels));
    }
    if let Some((_, panels)) = names.as_ref() {
        for (d, p) in v.iter_mut().zip(panels) {
            d.panels = p.clone();
        }
        // Not one display with a name: in the middle of a change the question can fail as a whole.
        // Asked again next time, else a saved display would count as unplugged until the next change.
        if panels.iter().all(Vec::is_empty) {
            *names = None;
        }
    }
    v
}

/// Every display but the main one, in Windows' order: what the display pop-ups in System Settings
/// list after their fixed choices.
pub fn others() -> Vec<Display> {
    displays().into_iter().filter(|d| !d.primary).collect()
}

/// The display with exactly this rectangle.
pub fn at(r: RECT) -> Option<Display> {
    displays().into_iter().find(|d| d.rect == r)
}

/// The connected display a setting means (None = not connected).
pub fn find(saved: &str) -> Option<Display> {
    let mut all = displays();
    position(saved, &all).map(|i| all.swap_remove(i))
}

/// Which of `all` a saved display is (see the module note for the order).
pub fn position(saved: &str, all: &[Display]) -> Option<usize> {
    let (id, _) = split(saved);
    if !id.contains('#') {
        return all.iter().position(|d| d.gdi.eq_ignore_ascii_case(id));
    }
    let has = |d: &Display, f: &dyn Fn(&str) -> bool| d.panels.iter().any(|p| f(&p.0));
    if let Some(i) = all.iter().position(|d| has(d, &|p| p.eq_ignore_ascii_case(id))) {
        return Some(i);
    }
    // Plugged in somewhere else. Two alike: no telling which one it was.
    let kind = model(id)?;
    let mut alike = all.iter().enumerate().filter(|(_, d)| has(d, &|p| model(p).is_some_and(|m| m.eq_ignore_ascii_case(kind))));
    let first = alike.next()?.0;
    alike.next().is_none().then_some(first)
}

/// What a saved display is called, connected or not.
pub fn label(saved: &str) -> String {
    match (split(saved), find(saved)) {
        (_, Some(d)) => d.name(),
        ((_, Some(name)), None) => name.to_string(),
        ((id, None), None) => gdi_label(id),
    }
}

/// Names for a list of displays: two of the same name get a number.
pub fn labels(list: &[Display]) -> Vec<String> {
    let names: Vec<String> = list.iter().map(Display::name).collect();
    numbered(&names)
}

fn numbered(names: &[String]) -> Vec<String> {
    let nth = |i: usize| names[..=i].iter().filter(|n| **n == names[i]).count();
    (0..names.len()).map(|i| if names.iter().filter(|n| **n == names[i]).count() > 1 { format!("{} ({})", names[i], nth(i)) } else { names[i].clone() }).collect()
}

/// A setting still says `DISPLAY1` (before ADR-038): the display's own id for it, while that name
/// belongs to a connected display. None = nothing to change.
pub fn migrated(saved: &str) -> Option<String> {
    if split(saved).0.contains('#') {
        return None;
    }
    find(saved).map(|d| d.key()).filter(|k| k.contains('#'))
}

/// A display as config.ini may have it: the id in capitals, the name as it is.
pub fn clean(v: &str) -> String {
    let v = v.trim().trim_start_matches(r"\\.\");
    match split(v) {
        (id, Some(name)) => format!("{} ({name})", id.to_ascii_uppercase()),
        (id, None) => id.to_ascii_uppercase(),
    }
}

/// "ID (Name)" -> its two parts.
fn split(saved: &str) -> (&str, Option<&str>) {
    let s = saved.trim();
    match s.split_once(' ') {
        Some((id, name)) => (id, name.trim().strip_prefix('(').and_then(|n| n.strip_suffix(')')).filter(|n| !n.is_empty())),
        None => (s, None),
    }
}

/// Maker and product of an id. None for a display without an EDID: any of those would match.
fn model(id: &str) -> Option<&str> {
    let m = id.split('#').next()?;
    (!m.is_empty() && !m.eq_ignore_ascii_case("DEFAULT_MONITOR")).then_some(m)
}

/// `\\?\DISPLAY#ACR0A3F#5&1a2b3c&0&UID4353#{e6f07b5f-…}` -> `ACR0A3F#5&1A2B3C&0&UID4353`.
fn panel_id(path: &str) -> Option<String> {
    let mut parts = path.split('#');
    let (_, model, place) = (parts.next()?, parts.next()?, parts.next()?);
    (!model.is_empty() && !place.is_empty() && !model.contains(' ') && !place.contains(' ')).then(|| format!("{model}#{place}").to_ascii_uppercase())
}

/// A display's name goes into one line of config.ini.
fn clean_name(n: &str) -> String {
    n.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string()
}

fn gdi_name(n: &str) -> String {
    n.trim_start_matches(r"\\.\").to_ascii_uppercase()
}

/// "DISPLAY2" as "Display 2".
fn gdi_label(id: &str) -> String {
    match id.strip_prefix("DISPLAY") {
        Some(n) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => format!("Display {n}"),
        _ => model(id).unwrap_or(id).to_string(),
    }
}

/// Everything a layout depends on, to tell a real change of the displays from a message that
/// only says so: which monitors, where, scale, refresh rate. (Not HDR: only the glass depends on
/// it, and that starts over either way.)
#[derive(Clone, Debug, PartialEq)]
pub struct Fingerprint(Vec<(Display, Option<u32>)>);

pub fn fingerprint() -> Fingerprint {
    Fingerprint(displays().into_iter().map(|d| (d.clone(), d.rate())).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(gdi: &str, x: i32, panels: &[(&str, &str)]) -> Display {
        Display {
            rect: RECT { left: x, top: 0, right: x + 1920, bottom: 1080 },
            scale: 1.0,
            primary: x == 0,
            gdi: gdi.into(),
            monitor: x as isize + 1,
            panels: panels.iter().map(|p| (p.0.to_string(), p.1.to_string())).collect(),
        }
    }

    const LAPTOP: &str = "SDC4161#4&11111111&0&UID8388688";
    const DESK: &str = "ACR0A3F#5&22222222&0&UID4353";

    #[test]
    fn a_saved_display_is_found_whatever_windows_calls_it() {
        let before = [d("DISPLAY1", 0, &[(LAPTOP, "Built-in Display")]), d("DISPLAY2", 1920, &[(DESK, "XB271HU")])];
        let saved = before[1].key();
        assert_eq!(saved, "ACR0A3F#5&22222222&0&UID4353 (XB271HU)");
        assert_eq!(position(&saved, &before), Some(1));
        // A new driver numbered them the other way round.
        let after = [d("DISPLAY1", 0, &[(DESK, "XB271HU")]), d("DISPLAY2", 1920, &[(LAPTOP, "Built-in Display")])];
        assert_eq!(position(&saved, &after), Some(0));
        // The file was typed by hand, without the name and in small letters.
        assert_eq!(position("acr0a3f#5&22222222&0&uid4353", &after), Some(0));
    }

    #[test]
    fn another_port_is_the_same_display_only_when_there_is_one_like_it() {
        let saved = format!("{DESK} (XB271HU)");
        let moved = "ACR0A3F#5&33333333&0&UID4357";
        let twin = "ACR0A3F#5&33333333&0&UID4358";
        assert_eq!(position(&saved, &[d("DISPLAY1", 0, &[(LAPTOP, "")]), d("DISPLAY3", 1920, &[(moved, "XB271HU")])]), Some(1));
        assert_eq!(position(&saved, &[d("DISPLAY1", 0, &[(moved, "")]), d("DISPLAY3", 1920, &[(twin, "")])]), None, "two alike");
        // Its own place wins over the twin.
        assert_eq!(position(&saved, &[d("DISPLAY1", 0, &[(moved, "")]), d("DISPLAY3", 1920, &[(DESK, "")])]), Some(1));
        // Not connected; never one without an EDID.
        assert_eq!(position(&saved, &[d("DISPLAY1", 0, &[(LAPTOP, "")])]), None);
        assert_eq!(position("DEFAULT_MONITOR#1&A", &[d("DISPLAY1", 0, &[("DEFAULT_MONITOR#1&B", "")])]), None);
    }

    #[test]
    fn mirrored_displays_are_found_by_either_panel() {
        let both = [d("DISPLAY1", 0, &[(LAPTOP, "Built-in Display"), (DESK, "XB271HU")])];
        assert_eq!(position(LAPTOP, &both), Some(0));
        assert_eq!(position(DESK, &both), Some(0));
    }

    #[test]
    fn old_names_still_work() {
        let now = [d("DISPLAY1", 0, &[(LAPTOP, "")]), d("DISPLAY2", 1920, &[])];
        assert_eq!(position("DISPLAY2", &now), Some(1));
        assert_eq!(position("display1", &now), Some(0));
        assert_eq!(position("DISPLAY5", &now), None);
        // Nothing better is known about it: its old name stays.
        assert_eq!(now[1].key(), "DISPLAY2");
        assert_eq!(now[1].name(), "Display 2");
    }

    #[test]
    fn ids_and_names_as_text() {
        assert_eq!(panel_id(r"\\?\DISPLAY#ACR0A3F#5&22222222&0&uid4353#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}").as_deref(), Some(DESK));
        assert_eq!(panel_id(""), None);
        assert_eq!(panel_id(r"\\?\DISPLAY"), None);
        assert_eq!(clean(r" \\.\display2 "), "DISPLAY2");
        assert_eq!(clean("acr0a3f#5&22222222&0&uid4353 (Dell (left))"), format!("{DESK} (Dell (left))"));
        assert_eq!(split("DISPLAY1"), ("DISPLAY1", None));
        assert_eq!(clean_name(" LG\r\nUltra "), "LGUltra");
        assert_eq!(gdi_label("DISPLAY12"), "Display 12");
        assert_eq!(gdi_label(DESK), "ACR0A3F");
        let names = ["AOC".to_string(), "Built-in Display".into(), "AOC".into()];
        assert_eq!(numbered(&names), ["AOC (1)", "Built-in Display", "AOC (2)"]);
    }

    /// Whatever is connected here: every display is found by its own key, and by its old name.
    #[test]
    fn this_pcs_displays_find_themselves() {
        let all = displays();
        for (i, d) in all.iter().enumerate() {
            assert_eq!(position(&d.key(), &all), Some(i));
            assert_eq!(position(&d.gdi, &all), Some(i));
            assert_eq!(clean(&d.key()), d.key(), "config.ini gives it back unchanged");
        }
        assert_eq!(displays(), all);
        assert_eq!(fingerprint(), fingerprint());
    }
}
