//! Win+ keys in shell mode (`RegisterHotKey`, no hook). In companion mode Explorer owns them,
//! except the letters "Take over Windows" freed (ADR-023, `takeover`) and, behind
//! `win_key_spotlight`, the lone Win key: `register_companion` tries those and leaves every chord
//! Explorer still holds to it. Unregistered in game mode with Aroot's other hotkeys.
//!
//! The lone Win key is `MOD_WIN` + `VK_LWIN` / `VK_RWIN` (what Cairo registers). Windows reports
//! it when Win goes down, so the app waits for Win to come up again (a 50 ms check, only while
//! Win is held) and opens Spotlight only when no other key was pressed with it.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

use crate::util::log;

/// What a Win+ key does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WinKey {
    /// Win alone: Spotlight (on release, see the module note).
    Lone,
    /// Win+Space, Win+S: Spotlight.
    Spotlight,
    /// Win+Tab: Mission Control.
    Mission,
    /// Win+D: Show Desktop (minimize all, again = restore).
    Desktop,
    /// Win+E: File Explorer at the user folder.
    Files,
    /// Win+R: Spotlight in `>` command mode (the Run box).
    Run,
    /// Win+A: Control Center.
    Control,
    /// Win+N: the notification centre (Control Center while there is none).
    Notifications,
    /// Win+I: Aroot Settings (the Settings app can't start without Explorer).
    Settings,
    /// Win+T: keyboard focus in the Dock (the taskbar's focus key).
    Dock,
    /// Win+Shift+S: Windows' screen snip (`ms-screenclip:`, the Snipping Tool). A letter in
    /// `DisabledHotkeys` takes every Win+ chord with it from Explorer, so freeing S for Spotlight
    /// also took the snip key; Aroot answers it with Windows' own snip. Shell mode too (no
    /// Explorer to answer it).
    Snip,
}

const BASE: i32 = 0xA310;

/// (id, virtual key, action).
const KEYS: [(i32, VIRTUAL_KEY, WinKey); 13] = [
    (BASE, VK_LWIN, WinKey::Lone),
    (BASE + 1, VK_RWIN, WinKey::Lone),
    (BASE + 2, VK_SPACE, WinKey::Spotlight),
    (BASE + 3, VK_S, WinKey::Spotlight),
    (BASE + 4, VK_TAB, WinKey::Mission),
    (BASE + 5, VK_D, WinKey::Desktop),
    (BASE + 6, VK_E, WinKey::Files),
    (BASE + 7, VK_R, WinKey::Run),
    (BASE + 8, VK_A, WinKey::Control),
    (BASE + 9, VK_N, WinKey::Notifications),
    (BASE + 10, VK_I, WinKey::Settings),
    (BASE + 11, VK_Q, WinKey::Spotlight),
    (BASE + 12, VK_T, WinKey::Dock),
];

/// Win+Shift+S (registered with `MOD_WIN | MOD_SHIFT`), wanted with S's letter.
const SNIP: (i32, VIRTUAL_KEY, WinKey) = (BASE + 13, VK_S, WinKey::Snip);

/// The action of a hotkey id (None: not one of ours).
pub fn action(id: i32) -> Option<WinKey> {
    KEYS.iter().chain(std::iter::once(&SNIP)).find(|(k, _, _)| *k == id).map(|(_, _, a)| *a)
}

/// The keys and what they do (for `--shell-dry`).
#[cfg_attr(not(aroot_dev), allow(dead_code))]
pub fn list() -> Vec<(String, WinKey)> {
    KEYS.iter()
        .map(|(_, vk, a)| (chord_name(*vk), *a))
        .chain(std::iter::once(("Win+Shift+S".to_string(), SNIP.2)))
        .collect()
}

/// Release, then (`on`) register Win+Shift+S on `hwnd`. true = registered.
fn register_snip(hwnd: HWND, on: bool) -> bool {
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), SNIP.0);
        on && RegisterHotKey(Some(hwnd), SNIP.0, MOD_WIN | MOD_SHIFT | MOD_NOREPEAT, SNIP.1.0 as u32).is_ok()
    }
}

fn chord_name(vk: VIRTUAL_KEY) -> String {
    match vk {
        VK_LWIN => "Win (left, alone)".to_string(),
        VK_RWIN => "Win (right, alone)".to_string(),
        VK_SPACE => "Win+Space".to_string(),
        VK_TAB => "Win+Tab".to_string(),
        v => format!("Win+{}", char::from(v.0 as u8)),
    }
}

/// Register (`on`) or release every Win+ key on `hwnd`. Shell mode only; a key another program
/// holds is logged and left to it.
pub fn register(hwnd: HWND, on: bool) {
    if !super::is_shell() {
        return;
    }
    for (id, vk, _) in KEYS {
        unsafe {
            // Registered again (a setting re-registers every hotkey): release first.
            let _ = UnregisterHotKey(Some(hwnd), id);
            if on && RegisterHotKey(Some(hwnd), id, MOD_WIN | MOD_NOREPEAT, vk.0 as u32).is_err() {
                log(&format!("shell mode: Win+ key {:#x} is taken by another program", vk.0));
            }
        }
    }
    if !register_snip(hwnd, on) && on {
        log("shell mode: Win+Shift+S is taken by another program");
    }
}

thread_local! {
    /// The last companion-mode result logged (logged again only when it changes).
    static LAST: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Companion mode: register (`on`) or release the Win+ letters "Take over Windows" freed
/// (`letters`: the switch is on) and the lone Win key (`lone`: `win_key_spotlight`). Explorer
/// keeps every chord it still holds (the switch is pending, or the letter is not freed); the
/// fallback shortcuts (Spotlight, Mission Control, the switcher) stay registered either way.
/// The outcome is logged when it changes.
pub fn register_companion(hwnd: HWND, on: bool, letters: bool, lone: bool) {
    if super::is_shell() {
        return;
    }
    let mut got = Vec::new();
    let mut refused = Vec::new();
    let mut held = String::new();
    for (id, vk, _) in KEYS {
        unsafe {
            let _ = UnregisterHotKey(Some(hwnd), id);
        }
        let freed = letters && super::takeover::frees(vk);
        let want = on && (freed || (lone && matches!(vk, VK_LWIN | VK_RWIN)));
        if !want {
            continue;
        }
        if unsafe { RegisterHotKey(Some(hwnd), id, MOD_WIN | MOD_NOREPEAT, vk.0 as u32) }.is_ok() {
            if freed {
                held.push(char::from(vk.0 as u8));
            }
            got.push(chord_name(vk));
        } else {
            refused.push(chord_name(vk));
        }
    }
    // Explorer gave up Win+Shift+S with S: answer it, or the Snipping Tool's key does nothing.
    let snip = on && letters && super::takeover::frees(SNIP.1);
    if register_snip(hwnd, snip) {
        got.push("Win+Shift+S (screen snip)".into());
    } else if snip {
        refused.push("Win+Shift+S".into());
    }
    super::takeover::set_held(&held);
    if !on {
        return;
    }
    let status = match (got.is_empty(), refused.is_empty()) {
        (true, true) => String::new(),
        (false, true) => format!("take over: Aroot answers {}", got.join(", ")),
        (true, false) => format!("take over: Explorer still holds {} (sign out to finish; the fallback shortcuts stay)", refused.join(", ")),
        (false, false) => format!("take over: Aroot answers {}; Explorer still holds {} (fallback shortcuts stay)", got.join(", "), refused.join(", ")),
    };
    LAST.with(|l| {
        let mut l = l.borrow_mut();
        if *l != status {
            if !status.is_empty() {
                log(&status);
            }
            *l = status;
        }
    });
}

/// Is either Win key down right now?
pub fn win_down() -> bool {
    unsafe { GetAsyncKeyState(VK_LWIN.0 as i32) < 0 || GetAsyncKeyState(VK_RWIN.0 as i32) < 0 }
}

/// Is a key other than Win, Shift, Ctrl and Alt down right now (a Win+ combination someone else
/// handles, like Win+Shift+S)? Only asked while Win is held after a lone-Win report.
pub fn other_key_down() -> bool {
    (0x08..=0xFEu16).any(|vk| {
        let mods = matches!(VIRTUAL_KEY(vk), VK_LWIN | VK_RWIN | VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_MENU | VK_LMENU | VK_RMENU);
        !mods && unsafe { GetAsyncKeyState(vk as i32) } < 0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_has_its_own_id() {
        let mut ids: Vec<i32> = KEYS.iter().map(|k| k.0).collect();
        ids.dedup();
        assert_eq!(ids.len(), KEYS.len());
        assert_eq!(action(BASE + 4), Some(WinKey::Mission));
        assert_eq!(action(0xA203), None, "Spotlight's own hotkey id is not ours");
        assert!(!KEYS.iter().any(|k| k.0 == SNIP.0), "Win+Shift+S has its own id");
        assert_eq!(action(SNIP.0), Some(WinKey::Snip));
    }

    #[test]
    fn freeing_s_keeps_the_snip_key_answered() {
        // A freed S takes Win+Shift+S from Explorer: Aroot must answer it.
        assert!(super::super::takeover::frees(SNIP.1));
        assert!(list().iter().any(|(n, a)| n == "Win+Shift+S" && *a == WinKey::Snip));
    }

    #[test]
    fn names_for_the_dry_run() {
        let l = list();
        assert!(l.iter().any(|(n, a)| n == "Win+E" && *a == WinKey::Files));
        assert!(l.iter().any(|(n, a)| n == "Win+Tab" && *a == WinKey::Mission));
    }

    #[test]
    fn every_freed_letter_has_an_action() {
        for c in super::super::takeover::LETTERS.chars() {
            let k = KEYS.iter().find(|(_, vk, _)| vk.0 == c as u16);
            assert!(k.is_some(), "Win+{c} is freed but Aroot has no action for it");
            assert!(!matches!(k.map(|k| k.2), Some(WinKey::Files | WinKey::Run | WinKey::Settings)), "Win+{c}: Explorer's own action");
        }
    }
}
