//! Quick Capture: a hotkey (default Ctrl+Alt+Space, `RegisterHotKey`, not a hook) opens a
//! one-line input. Enter appends `- [ ] text` to the target note, Esc or clicking away closes.
//! A prefix picks the target ("k idea" -> the target with prefix k); otherwise the first one.
//! Unregistered during game mode, so it can never take keys from a game.
//!
//! The window is a normal (non-layered) popup so a native EDIT control works: Windows 11
//! rounded corners + dark frame via DWM attributes.

use std::cell::RefCell;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::DefSubclassProc;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::settings::{CaptureTarget, Settings};
use crate::ui::widgets::text_field;

const CLASS: PCWSTR = w!("arootCapture");
const HOTKEY_ID: i32 = 0xA0C1;

/// Colours (COLORREF 0x00BBGGRR) for the dark / light appearance: background, text, hint,
/// divider, window border.
struct Look {
    bg: u32,
    text: u32,
    hint: u32,
    line: u32,
    border: u32,
}
const DARK: Look = Look { bg: 0x0024_2020, text: 0x00F2_F2F2, hint: 0x009C_9C9C, line: 0x0040_3A3A, border: 0x0050_4848 };
const LIGHT: Look = Look { bg: 0x00F7_F6F6, text: 0x001E_1C1C, hint: 0x0073_6E6E, line: 0x00E0_DCDC, border: 0x00CD_C8C8 };

/// aroot's appearance (light / dark), set by the app whenever its palette changes.
static DARK_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_dark(dark: bool) {
    DARK_MODE.store(dark, std::sync::atomic::Ordering::Relaxed);
}

fn look() -> &'static Look {
    if DARK_MODE.load(std::sync::atomic::Ordering::Relaxed) {
        &DARK
    } else {
        &LIGHT
    }
}

#[derive(Default)]
struct State {
    win: HWND,
    edit: HWND,
    targets: Vec<CaptureTarget>,
    hotkey: Option<(HOT_KEY_MODIFIERS, u32)>,
    registered: Option<HWND>,
    /// Another app has the shortcut (logged once).
    taken: bool,
    hint: String,
    /// The hint as configured (the line goes back to it whenever the window opens).
    base_hint: String,
    /// Background brush and the colour it was made for.
    bg: Option<(HBRUSH, u32)>,
}

/// Hide shortly after a successful save (the confirmation stays readable).
const TIMER_SAVED: usize = 1;

thread_local! {
    static ST: RefCell<State> = RefCell::new(State::default());
}

pub(crate) fn parse_hotkey(s: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = HOT_KEY_MODIFIERS(0);
    let mut vk = None;
    for part in s.split('+').map(|p| p.trim().to_lowercase()) {
        match part.as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "win" => mods |= MOD_WIN,
            "space" => vk = Some(VK_SPACE.0 as u32),
            "enter" => vk = Some(VK_RETURN.0 as u32),
            "tab" => vk = Some(VK_TAB.0 as u32),
            "up" => vk = Some(VK_UP.0 as u32),
            "down" => vk = Some(VK_DOWN.0 as u32),
            "left" => vk = Some(VK_LEFT.0 as u32),
            "right" => vk = Some(VK_RIGHT.0 as u32),
            k if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => vk = Some(k.to_ascii_uppercase().as_bytes()[0] as u32),
            k if k.starts_with('f') && k[1..].parse::<u32>().is_ok_and(|n| (1..=24).contains(&n)) => {
                vk = Some(VK_F1.0 as u32 + k[1..].parse::<u32>().unwrap() - 1)
            }
            _ => return None,
        }
    }
    // A bare key would steal normal typing: require a modifier.
    (mods.0 != 0).then_some(())?;
    vk.map(|v| (mods, v))
}

pub fn configure(s: &Settings, _msg_win: HWND) {
    ST.with(|st| {
        let mut st = st.borrow_mut();
        st.targets = s.capture.clone();
        let hk = parse_hotkey(&s.capture_hotkey);
        if hk.is_none() && !s.capture_hotkey.is_empty() {
            crate::util::log(&format!("workflow: bad capture_hotkey '{}'", s.capture_hotkey));
        }
        if hk != st.hotkey {
            if let Some(w) = st.registered.take() {
                unsafe {
                    let _ = UnregisterHotKey(Some(w), HOTKEY_ID);
                }
            }
            st.hotkey = hk;
            st.taken = false;
        }
        let names: Vec<String> = st.targets.iter().take(4).map(|t| format!("{} → {}", t.prefix, t.name)).collect();
        st.hint = if names.is_empty() {
            "No targets yet: add capture=prefix|name|file to workflow.ini".into()
        } else {
            format!("{}     Enter save · Esc close", names.join("   ·   "))
        };
        st.base_hint = st.hint.clone();
    });
}

pub fn register_hotkey(msg_win: HWND) {
    ST.with(|st| {
        let mut st = st.borrow_mut();
        if st.registered.is_some() || msg_win.is_invalid() {
            return;
        }
        if let Some((mods, vk)) = st.hotkey {
            unsafe {
                if RegisterHotKey(Some(msg_win), HOTKEY_ID, mods | MOD_NOREPEAT, vk).is_ok() {
                    st.registered = Some(msg_win);
                    st.taken = false;
                } else if !std::mem::replace(&mut st.taken, true) {
                    crate::util::log("workflow: capture hotkey is taken by another app");
                }
            }
        }
    });
}

/// The shortcut opens Quick Capture right now.
pub fn hotkey_works() -> bool {
    ST.with(|st| st.borrow().registered.is_some())
}

pub fn unregister_hotkey(_msg_win: HWND) {
    ST.with(|st| {
        if let Some(w) = st.borrow_mut().registered.take() {
            unsafe {
                let _ = UnregisterHotKey(Some(w), HOTKEY_ID);
            }
        }
    });
}

// ---------------------------------------------------------------- writing

/// Pick the target ("k text" -> prefix k) and append. Returns the target's name.
pub fn append(s: &Settings, text: &str) -> Option<String> {
    append_to(&s.capture, text)
}

fn append_to(targets: &[CaptureTarget], text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || targets.is_empty() {
        return None;
    }
    let (target, body) = match text.split_once(' ') {
        Some((p, rest)) if targets.iter().any(|t| t.prefix == p.to_lowercase()) => {
            (targets.iter().find(|t| t.prefix == p.to_lowercase()).unwrap(), rest.trim())
        }
        _ => (&targets[0], text),
    };
    if body.is_empty() {
        return None;
    }
    let line = format!("- [ ] {}", body.replace(['\r', '\n'], " "));
    // Never overwrite a note we couldn't read (locked, permissions): that would wipe it.
    // ANSI / UTF-16 / BOM files are decoded like config.ini; line endings are kept.
    let old = match std::fs::read(&target.file) {
        Ok(b) => crate::config::decode(&b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "# Inbox\n\n".into(),
        Err(e) => {
            crate::util::log(&format!("workflow: capture: cannot read {}: {e}; nothing written", target.file));
            return None;
        }
    };
    let old = old.trim_start_matches('\u{feff}');
    let eol = if old.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<&str> = old.lines().collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    // Keep an empty "- [ ]" placeholder as the last line (Obsidian habit): insert before it.
    let placeholder = lines.last().is_some_and(|l| l.trim() == "- [ ]");
    let at = if placeholder { lines.len() - 1 } else { lines.len() };
    lines.insert(at, &line);
    let mut out = lines.join(eol);
    out.push_str(eol);
    if let Some(dir) = std::path::Path::new(&target.file).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Temp file + rename: a crash or full disk never leaves a truncated note.
    match crate::config::write_atomic(std::path::Path::new(&target.file), out.as_bytes()) {
        Ok(()) => Some(target.name.clone()),
        Err(e) => {
            crate::util::log(&format!("workflow: capture write failed: {e}"));
            None
        }
    }
}

// ---------------------------------------------------------------- window

pub fn hide() {
    ST.with(|st| {
        let st = st.borrow();
        if !st.win.is_invalid() {
            unsafe {
                let _ = ShowWindow(st.win, SW_HIDE);
            }
        }
    });
}

pub fn show() {
    let (win, edit) = ST.with(|st| {
        let mut st = st.borrow_mut();
        if st.win.is_invalid() {
            unsafe { create(&mut st) };
        }
        (st.win, st.edit)
    });
    if win.is_invalid() {
        return;
    }
    unsafe {
        apply_look(win);
        // Centered, a fifth down the monitor of the window in front (where the user works).
        let mon = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = windows::Win32::UI::HiDpi::GetDpiForMonitor(mon, windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let dpi = dx.max(96) as i32;
        let (w, h) = (640 * dpi / 96, 96 * dpi / 96);
        let r = mi.rcWork;
        let x = r.left + (r.right - r.left - w) / 2;
        let y = r.top + (r.bottom - r.top) / 5;
        let _ = SetWindowPos(win, Some(HWND_TOPMOST), x, y, w, h, SWP_SHOWWINDOW);
        let pad = 18 * dpi / 96;
        let _ = SetWindowPos(edit, None, pad, 14 * dpi / 96, w - pad * 2, 34 * dpi / 96, SWP_NOZORDER);
        let font = CreateFontW(-(19 * dpi / 96), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
        let old = SendMessageW(edit, WM_GETFONT, None, None);
        SendMessageW(edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        if old.0 != 0 {
            let _ = DeleteObject(HGDIOBJ(old.0 as *mut _));
        }
        // The draft survives a click elsewhere (HIG: never lose typed text); it is selected so
        // typing replaces it, and cleared only after a save or by Esc.
        ST.with(|st| {
            let mut st = st.borrow_mut();
            st.hint = st.base_hint.clone();
        });
        let _ = KillTimer(Some(win), TIMER_SAVED);
        text_field::set_sel(edit, 0, -1);
        let _ = SetForegroundWindow(win);
        let _ = SetFocus(Some(edit));
        let _ = InvalidateRect(Some(win), None, true);
    }
}

/// Follow aroot's light / dark appearance: background brush, DWM frame and border.
unsafe fn apply_look(win: HWND) {
    let lk = look();
    ST.with(|st| {
        let mut st = st.borrow_mut();
        if st.bg.map(|(_, c)| c) != Some(lk.bg) {
            if let Some((old, _)) = st.bg.take() {
                let _ = DeleteObject(old.into());
            }
            st.bg = Some((CreateSolidBrush(COLORREF(lk.bg)), lk.bg));
        }
    });
    let dark: u32 = (lk.bg == DARK.bg) as u32;
    let _ = DwmSetWindowAttribute(win, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
    let _ = DwmSetWindowAttribute(win, DWMWA_BORDER_COLOR, &lk.border as *const _ as *const _, 4);
}

unsafe fn create(st: &mut State) {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst.into(),
        // Painted in WM_ERASEBKGND with the current appearance's brush.
        hbrBackground: HBRUSH::default(),
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        lpszClassName: CLASS,
        ..Default::default()
    };
    RegisterClassExW(&wc);
    let Ok(win) = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, CLASS, w!("Aroot Quick Capture"), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None) else {
        return;
    };
    // Windows 11 look: rounded corners (frame colours: `apply_look`).
    let round: u32 = 2; // DWMWCP_ROUND
    let _ = DwmSetWindowAttribute(win, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
    let edit = text_field::create_edit(win, true, Some(edit_proc)).unwrap_or_default();
    st.win = win;
    st.edit = edit;
}

fn submit() {
    let (edit, targets) = ST.with(|st| {
        let st = st.borrow();
        (st.edit, st.targets.clone())
    });
    // Sized from the text itself: a long draft is never cut.
    let (text, _, _) = text_field::edit_text(edit);
    if text.trim().is_empty() {
        hide();
        return;
    }
    match append_to(&targets, &text) {
        Some(name) => {
            crate::util::log(&format!("workflow: captured to {name}"));
            // Confirm, then go: "Saved to Konten" for a moment.
            let win = ST.with(|st| {
                let mut st = st.borrow_mut();
                st.hint = format!("✓ Saved to {name}");
                st.win
            });
            unsafe {
                let _ = SetWindowTextW(edit, w!(""));
                let _ = InvalidateRect(Some(win), None, true);
                SetTimer(Some(win), TIMER_SAVED, 650, None);
            }
        }
        None => {
            ST.with(|st| st.borrow_mut().hint = "Couldn't save: check capture= in workflow.ini".into());
            let win = ST.with(|st| st.borrow().win);
            unsafe {
                let _ = InvalidateRect(Some(win), None, true);
            }
        }
    }
}

unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    match msg {
        WM_KEYDOWN if wp.0 == VK_RETURN.0 as usize => {
            submit();
            return LRESULT(0);
        }
        WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => {
            // First Esc clears the draft, the second closes (like Spotlight).
            if GetWindowTextLengthW(hwnd) > 0 {
                let _ = SetWindowTextW(hwnd, w!(""));
            } else {
                hide();
            }
            return LRESULT(0);
        }
        // Enter / Esc / Ctrl+Backspace would beep or insert a box character.
        WM_CHAR if wp.0 == 0x0D || wp.0 == 0x1B || wp.0 == 0x7F => return LRESULT(0),
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_SAVED => {
            let _ = KillTimer(Some(hwnd), TIMER_SAVED);
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_ERASEBKGND => {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            if let Some((bg, _)) = ST.with(|st| st.try_borrow().ok().and_then(|s| s.bg)) {
                FillRect(HDC(wp.0 as *mut _), &rc, bg);
            }
            LRESULT(1)
        }
        WM_CTLCOLOREDIT => {
            let dc = HDC(wp.0 as *mut _);
            let lk = look();
            SetTextColor(dc, COLORREF(lk.text));
            SetBkColor(dc, COLORREF(lk.bg));
            let bg = ST.with(|st| st.try_borrow().ok().and_then(|s| s.bg)).map(|(b, _)| b).unwrap_or_default();
            LRESULT(bg.0 as isize)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let font = CreateFontW(-(13 * dpi / 96), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
            let old = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            let lk = look();
            SetTextColor(dc, COLORREF(lk.hint));
            // Divider under the input.
            let line = CreateSolidBrush(COLORREF(lk.line));
            let lr = RECT { left: 18 * dpi / 96, top: 54 * dpi / 96, right: rc.right - 18 * dpi / 96, bottom: 55 * dpi / 96 };
            FillRect(dc, &lr, line);
            let _ = DeleteObject(line.into());
            let hint = ST.with(|st| st.try_borrow().map(|s| s.hint.clone()).unwrap_or_default());
            let mut t: Vec<u16> = hint.encode_utf16().collect();
            let mut r = RECT { left: 20 * dpi / 96, top: 62 * dpi / 96, right: rc.right - 18 * dpi / 96, bottom: rc.bottom - 8 * dpi / 96 };
            DrawTextW(dc, &mut t, &mut r, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
            SelectObject(dc, old);
            let _ = DeleteObject(font.into());
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkeys() {
        assert_eq!(parse_hotkey("ctrl+alt+space"), Some((MOD_CONTROL | MOD_ALT, VK_SPACE.0 as u32)));
        assert_eq!(parse_hotkey("Ctrl+Shift+N"), Some((MOD_CONTROL | MOD_SHIFT, b'N' as u32)));
        assert_eq!(parse_hotkey("alt+f9"), Some((MOD_ALT, VK_F9.0 as u32)));
        assert_eq!(parse_hotkey("n"), None);
    }

    #[test]
    fn append_routes_and_keeps_placeholder() {
        let dir = std::env::temp_dir().join(format!("aroot-cap-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let a = dir.join("a.md");
        let b = dir.join("b.md");
        std::fs::write(&a, "# Ide\n\n- [ ] one\n- [ ] \n").unwrap();
        let t = vec![
            CaptureTarget { prefix: "k".into(), name: "Konten".into(), file: a.to_string_lossy().into() },
            CaptureTarget { prefix: "a".into(), name: "aroot".into(), file: b.to_string_lossy().into() },
        ];
        assert_eq!(append_to(&t, "k two").as_deref(), Some("Konten"));
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "# Ide\n\n- [ ] one\n- [ ] two\n- [ ] \n");
        assert_eq!(append_to(&t, "a fix pill").as_deref(), Some("aroot"));
        assert!(std::fs::read_to_string(&b).unwrap().ends_with("- [ ] fix pill\n"));
        assert_eq!(append_to(&t, "plain idea").as_deref(), Some("Konten"));
        assert_eq!(append_to(&t, "k").as_deref(), Some("Konten")); // "k" alone is text, not a prefix
        let _ = std::fs::remove_dir_all(&dir);
    }
}
