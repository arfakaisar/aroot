//! The switcher's shortcut (`switcher_hotkey`): parsing, `RegisterHotKey` (no hook), the
//! "auto" choice (Alt+Tab where Windows lets us have it, else Alt+`), the chords held only
//! while the switcher is open, and the `--switcher-probe` check.

use std::cell::RefCell;

use windows::Win32::Foundation::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

use crate::util::log;

/// `RegisterHotKey` ids on the app's control window (it routes WM_HOTKEY to `on_hotkey`).
pub const HOTKEY_ID: i32 = 0xA250;
/// The trigger with Shift: opens backwards / moves back.
pub const HOTKEY_REV: i32 = 0xA251;
/// Only while open: the trigger's modifiers with Esc (Alt+Esc is Windows' "send to back"; it
/// would take the focus away instead of cancelling), and with Tab/Shift+Tab when the trigger
/// is not Tab (Alt+` as trigger: Alt+Tab must still move, not open Windows' switcher).
pub const HOTKEY_ESC: i32 = 0xA252;
pub const HOTKEY_TAB: i32 = 0xA253;
pub const HOTKEY_TAB_REV: i32 = 0xA254;

/// Default: Alt+Tab when it can be registered, else Alt+` (see `register`).
pub const DEFAULT: &str = "auto";
const AUTO_FIRST: &str = "alt+tab";
const AUTO_SECOND: &str = "alt+`";

/// The key above Tab (scan code 0x29) in the current layout (VK_OEM_3 on US keyboards).
pub fn key_above_tab() -> u32 {
    let vk = unsafe { MapVirtualKeyW(0x29, MAPVK_VSC_TO_VK) };
    if vk == 0 {
        VK_OEM_3.0 as u32
    } else {
        vk
    }
}

/// "off" / "none" / "" / …: no shortcut.
pub fn is_off(spec: &str) -> bool {
    let s = spec.trim().to_lowercase();
    s.is_empty() || matches!(s.as_str(), "off" | "none" | "false" | "0")
}

fn is_backtick(k: &str) -> bool {
    matches!(k, "`" | "backtick" | "grave" | "tilde" | "~")
}

/// A chord like "alt+tab", "alt+`", "ctrl+alt+s" (mods, vk). None: not a shortcut, or a bare
/// key (that would steal typing).
pub fn parse(spec: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let s = spec.trim().to_lowercase();
    // "alt+`" would also work with capture's parser for every other key; ` needs the layout.
    let parts: Vec<&str> = s.split('+').map(|p| p.trim()).collect();
    if let Some(last) = parts.last() {
        if is_backtick(last) {
            let mut mods = HOT_KEY_MODIFIERS(0);
            for p in &parts[..parts.len() - 1] {
                mods |= match *p {
                    "ctrl" | "control" => MOD_CONTROL,
                    "alt" => MOD_ALT,
                    "shift" => MOD_SHIFT,
                    "win" => MOD_WIN,
                    _ => return None,
                };
            }
            return (mods.0 != 0).then(|| (mods, key_above_tab()));
        }
        if *last == "esc" || *last == "escape" {
            return None;
        }
    }
    crate::features::capture::parse_hotkey(&s)
}

/// The chord as menus and Settings show it ("Alt+Tab", "Alt+`").
pub fn label(spec: &str) -> Option<String> {
    let s = spec.trim().to_lowercase();
    if is_off(&s) {
        return None;
    }
    if s == DEFAULT {
        return Some("Alt+Tab".into());
    }
    parse(&s)?;
    let parts: Vec<&str> = s.split('+').map(|p| p.trim()).collect();
    let mut out: Vec<String> = Vec::new();
    for m in ["win", "ctrl", "alt", "shift"] {
        if parts.iter().any(|p| *p == m || (m == "ctrl" && *p == "control")) {
            let mut c = m.chars();
            out.push(c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default());
        }
    }
    let key = parts.iter().find(|p| !matches!(**p, "win" | "ctrl" | "control" | "alt" | "shift"))?;
    out.push(match *key {
        k if is_backtick(k) => "`".into(),
        "tab" => "Tab".into(),
        "space" => "Space".into(),
        k => k.to_uppercase(),
    });
    Some(out.join("+"))
}

/// Is every modifier of `mods` still held (physically, `GetAsyncKeyState`: no hook)? Win
/// counts as held when either Windows key is.
pub fn mods_held(mods: HOT_KEY_MODIFIERS) -> bool {
    let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(vk.0 as i32) } < 0;
    let mut ok = true;
    if mods.0 & MOD_ALT.0 != 0 {
        ok &= down(VK_MENU);
    }
    if mods.0 & MOD_CONTROL.0 != 0 {
        ok &= down(VK_CONTROL);
    }
    if mods.0 & MOD_SHIFT.0 != 0 {
        ok &= down(VK_SHIFT);
    }
    if mods.0 & MOD_WIN.0 != 0 {
        ok &= down(VK_LWIN) || down(VK_RWIN);
    }
    ok
}

/// What is registered.
#[derive(Clone, Default)]
pub struct Reg {
    /// The window the chords are registered on.
    pub hwnd: Option<HWND>,
    /// The trigger in use (mods, vk) and its spec.
    pub chord: Option<(HOT_KEY_MODIFIERS, u32)>,
    pub spec: String,
    /// The reverse chord (trigger + Shift) is registered too.
    pub rev: bool,
    /// The chords held while open are registered.
    pub open: bool,
    /// For Settings: what the shortcut does now ("" = off).
    pub note: String,
    last_log: String,
}

thread_local! {
    static REG: RefCell<Reg> = RefCell::new(Reg::default());
}

/// The trigger in use (None: off or not registered).
pub fn chord() -> Option<(HOT_KEY_MODIFIERS, u32)> {
    REG.with(|r| r.borrow().chord)
}

/// What Settings shows under the choice.
pub fn note() -> String {
    REG.with(|r| r.borrow().note.clone())
}

/// (Un)register the trigger on `hwnd` (the app's control window). `spec` = "auto" (Alt+Tab,
/// else Alt+`), a chord, or "off". `shell` = Aroot is the Windows shell (Explorer gone, so
/// Alt+Tab is normally free; see ADR-022). Logs every change of outcome once: a shortcut is
/// never taken silently.
pub fn register(hwnd: HWND, on: bool, spec: &str, shell: bool) {
    REG.with(|r| {
        let mut r = r.borrow_mut();
        release_all(&mut r);
        let spec = spec.trim().to_lowercase();
        if !on || hwnd.is_invalid() || is_off(&spec) {
            r.note = String::new();
            return;
        }
        let tries: Vec<&str> = if spec == DEFAULT { vec![AUTO_FIRST, AUTO_SECOND] } else { vec![spec.as_str()] };
        let mut status = String::new();
        let mut taken: Vec<String> = Vec::new();
        for t in &tries {
            let Some((mods, vk)) = parse(t) else {
                status = format!("app switcher: switcher_hotkey '{t}' is not a shortcut (e.g. alt+tab, alt+`, off)");
                break;
            };
            // Auto-repeat on: holding Tab keeps moving, like macOS.
            if unsafe { RegisterHotKey(Some(hwnd), HOTKEY_ID, mods, vk) }.is_ok() {
                r.hwnd = Some(hwnd);
                r.chord = Some((mods, vk));
                r.spec = t.to_string();
                if mods.0 & MOD_SHIFT.0 == 0 {
                    r.rev = unsafe { RegisterHotKey(Some(hwnd), HOTKEY_REV, mods | MOD_SHIFT, vk) }.is_ok();
                }
                let lbl = label(t).unwrap_or_else(|| t.to_string());
                let over = if *t == AUTO_FIRST { if shell { " (Aroot is the shell)" } else { " instead of Windows' switcher" } } else { "" };
                status = if taken.is_empty() {
                    format!("app switcher: {lbl} opens the app switcher{over}")
                } else {
                    format!("app switcher: {} is taken (by Windows or another app); {lbl} opens the app switcher", taken.join(", "))
                };
                r.note = if taken.is_empty() { format!("{lbl} switches apps") } else { format!("{} is in use by Windows: {lbl} instead", taken.join(", ")) };
                break;
            }
            taken.push(label(t).unwrap_or_else(|| t.to_string()));
        }
        if r.chord.is_none() {
            if status.is_empty() {
                status = format!("app switcher: {} is taken by another app; change switcher_hotkey in config.ini", taken.join(", "));
            }
            r.note = format!("{} is in use by another app", taken.join(", "));
        }
        if status != r.last_log {
            log(&status);
            r.last_log = status;
        }
    });
}

fn release_all(r: &mut Reg) {
    if let Some(h) = r.hwnd.take() {
        unsafe {
            for id in [HOTKEY_ID, HOTKEY_REV, HOTKEY_ESC, HOTKEY_TAB, HOTKEY_TAB_REV] {
                let _ = UnregisterHotKey(Some(h), id);
            }
        }
    }
    r.chord = None;
    r.rev = false;
    r.open = false;
}

/// While the switcher is open: also take the trigger's modifiers + Esc (cancel) and, when the
/// trigger is not Tab, + Tab / Shift+Tab (move). Released again by `while_open(false)`, so
/// these chords are ours only for the moments the switcher is up.
pub fn while_open(on: bool) {
    REG.with(|r| {
        let mut r = r.borrow_mut();
        let (Some(h), Some((mods, vk))) = (r.hwnd, r.chord) else { return };
        if on == r.open {
            return;
        }
        r.open = on;
        unsafe {
            if on {
                let _ = RegisterHotKey(Some(h), HOTKEY_ESC, mods | MOD_NOREPEAT, VK_ESCAPE.0 as u32);
                if vk != VK_TAB.0 as u32 {
                    let _ = RegisterHotKey(Some(h), HOTKEY_TAB, mods, VK_TAB.0 as u32);
                    let _ = RegisterHotKey(Some(h), HOTKEY_TAB_REV, mods | MOD_SHIFT, VK_TAB.0 as u32);
                }
            } else {
                for id in [HOTKEY_ESC, HOTKEY_TAB, HOTKEY_TAB_REV] {
                    let _ = UnregisterHotKey(Some(h), id);
                }
            }
        }
    });
}

/// `aroot --switcher-probe [dir]`: which chords Windows lets Aroot register right now. Each is
/// registered on this thread and unregistered at once (held for microseconds; nothing is
/// pressed, nothing hooked). Writes switcher-probe.txt and logs the result.
#[cfg(aroot_dev)]
pub fn probe(dir: &std::path::Path) -> String {
    use windows::Win32::UI::WindowsAndMessaging::GetShellWindow;
    let shell = unsafe { !GetShellWindow().is_invalid() };
    let mut out = vec![format!("shell window present (Explorer runs): {shell}")];
    let chords = ["alt+tab", "alt+shift+tab", "alt+`", "alt+shift+`", "win+tab", "ctrl+alt+tab"];
    for (i, c) in chords.iter().enumerate() {
        let Some((mods, vk)) = parse(c) else {
            out.push(format!("{c}: not parsed"));
            continue;
        };
        let id = 0xB000 + i as i32;
        let line = unsafe {
            match RegisterHotKey(None, id, mods | MOD_NOREPEAT, vk) {
                Ok(()) => {
                    let _ = UnregisterHotKey(None, id);
                    format!("{c}: registers (vk 0x{vk:02X})")
                }
                Err(e) => format!("{c}: refused ({})", e.message()),
            }
        };
        out.push(line);
    }
    // Esc with Alt is only held while the switcher is open; probe it too.
    unsafe {
        let id = 0xB0F0;
        let l = match RegisterHotKey(None, id, MOD_ALT | MOD_NOREPEAT, VK_ESCAPE.0 as u32) {
            Ok(()) => {
                let _ = UnregisterHotKey(None, id);
                "alt+esc: registers".to_string()
            }
            Err(e) => format!("alt+esc: refused ({})", e.message()),
        };
        out.push(l);
    }
    let text = out.join("\r\n");
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(dir.join("switcher-probe.txt"), &text);
    log(&format!("switcher probe: {}", out.join(" | ")));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_labels() {
        assert_eq!(parse("alt+tab"), Some((MOD_ALT, VK_TAB.0 as u32)));
        assert_eq!(parse(" Alt + Shift + Tab "), Some((MOD_ALT | MOD_SHIFT, VK_TAB.0 as u32)));
        assert!(parse("alt+`").is_some_and(|(m, _)| m == MOD_ALT));
        assert_eq!(parse("tab"), None);
        assert_eq!(parse("`"), None);
        assert_eq!(parse("alt+esc"), None);
        assert_eq!(label("alt+tab").as_deref(), Some("Alt+Tab"));
        assert_eq!(label("ctrl+alt+`").as_deref(), Some("Ctrl+Alt+`"));
        assert_eq!(label("auto").as_deref(), Some("Alt+Tab"));
        assert_eq!(label("off"), None);
        assert!(is_off(" None "));
        assert!(!is_off("auto"));
    }
}
