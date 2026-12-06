//! Mirror of a classic Win32 menu bar (`GetMenu`) of the front window, so the menu bar shows
//! that app's real menus (HIG: the menus belong to the app in front).
//!
//! Safety (vault: Game and Anti-cheat Safety): menus live in the window manager, so reading them
//! needs no process handle and nothing runs inside the other app. Work happens only when the
//! front app changes (titles) or a menu opens (items). The only messages sent to the app:
//!  - `WM_INITMENU` / `WM_INITMENUPOPUP` when the user opens one of its menus, so the app can
//!    update its checks and enabled states first, exactly as before its own menus open. Always
//!    `SendMessageTimeoutW` with `SMTO_ABORTIFHUNG` and a short timeout.
//!  - `WM_COMMAND` (posted) when the user picks an item.

use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// One menu entry as read from the other app.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    /// Label with mnemonics removed, "..." turned into "…".
    pub label: String,
    /// Text after the tab, in aroot's order (Win, Ctrl, Alt, Shift, key) when it parses.
    pub shortcut: String,
    pub id: u32,
    pub sep: bool,
    pub enabled: bool,
    pub checked: bool,
    /// The entry opens a submenu (its items, possibly empty).
    pub popup: bool,
    pub sub: Vec<Entry>,
}

/// Upper bounds, so a huge or self-referencing menu can't make us work for long.
const MAX_DEPTH: usize = 4;
const MAX_ITEMS: usize = 600;
const INIT_TIMEOUT_MS: u32 = 150;
/// All the init messages of one menu together.
const INIT_BUDGET_MS: u64 = 200;

/// The window's menu bar, if it has a real one.
pub fn menu_of(hwnd: HWND) -> Option<HMENU> {
    unsafe {
        if hwnd.is_invalid() || !IsWindow(Some(hwnd)).as_bool() {
            return None;
        }
        // For child windows GetMenu returns the control id, not a menu.
        if GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_CHILD.0 != 0 {
            return None;
        }
        let m = GetMenu(hwnd);
        (!m.is_invalid() && IsMenu(m).as_bool()).then_some(m)
    }
}

/// Raw item at `pos` (no recursion).
fn raw(menu: HMENU, pos: u32) -> Option<(MENUITEMINFOW, String)> {
    unsafe {
        let mut mii = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_STRING | MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_SUBMENU | MIIM_BITMAP,
            ..Default::default()
        };
        // First call: the length of the text (works across processes: the text is kept by
        // the window manager for MFT_STRING items).
        GetMenuItemInfoW(menu, pos, true, &mut mii).ok()?;
        let n = mii.cch as usize;
        let mut text = String::new();
        if n > 0 {
            let mut buf = vec![0u16; n + 1];
            mii.dwTypeData = windows::core::PWSTR(buf.as_mut_ptr());
            mii.cch = (n + 1) as u32;
            GetMenuItemInfoW(menu, pos, true, &mut mii).ok()?;
            let len = (mii.cch as usize).min(n);
            text = String::from_utf16_lossy(&buf[..len]);
        }
        mii.dwTypeData = windows::core::PWSTR::null();
        Some((mii, text))
    }
}

/// "&File" → "File", "Save &As..." → "Save As…", "&&" → "&", "Open (&O)" → "Open".
pub fn clean_label(s: &str) -> String {
    // East-Asian style mnemonic "(&O)": dropped entirely, with the space before it.
    let mut src: Vec<char> = s.chars().collect();
    if let Some(i) = (0..src.len().saturating_sub(3)).find(|&i| src[i] == '(' && src[i + 1] == '&' && src[i + 2].is_alphanumeric() && src[i + 3] == ')') {
        src.drain(i..i + 4);
        if i > 0 && src.get(i - 1) == Some(&' ') {
            src.remove(i - 1);
        }
    }
    let mut out = String::new();
    let mut it = src.into_iter();
    while let Some(c) = it.next() {
        if c == '&' {
            // "&&" is a literal "&"; "&x" marks the mnemonic x.
            if let Some(n) = it.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out.trim().replace("...", "…").trim().to_string()
}

/// Read one popup menu (and its submenus, up to MAX_DEPTH) into entries.
fn read_popup(menu: HMENU, depth: usize, budget: &mut usize) -> Vec<Entry> {
    let n = unsafe { GetMenuItemCount(Some(menu)) };
    let mut v: Vec<Entry> = Vec::new();
    for pos in 0..n.max(0) as u32 {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        let Some((mii, text)) = raw(menu, pos) else { continue };
        if mii.fType.0 & MFT_SEPARATOR.0 != 0 {
            if v.last().is_some_and(|e| !e.sep) {
                v.push(Entry { sep: true, ..Default::default() });
            }
            continue;
        }
        // Owner-drawn or bitmap items without text can't be shown (their look lives in the app).
        let (label, shortcut) = match text.split_once(['\t', '\u{8}']) {
            Some((l, k)) => (clean_label(l), crate::ui::appmenus::normalize_shortcut(k.trim())),
            None => (clean_label(&text), String::new()),
        };
        if label.is_empty() {
            continue;
        }
        let popup = !mii.hSubMenu.is_invalid();
        let sub = if popup && depth < MAX_DEPTH { read_popup(mii.hSubMenu, depth + 1, budget) } else { Vec::new() };
        let st = mii.fState.0;
        v.push(Entry {
            label,
            shortcut,
            id: mii.wID,
            sep: false,
            enabled: st & (MFS_DISABLED.0 | MFS_GRAYED.0) == 0,
            checked: st & MFS_CHECKED.0 != 0,
            popup,
            sub,
        });
    }
    while v.last().is_some_and(|e| e.sep) {
        v.pop();
    }
    v
}

/// Top-level titles of the menu bar (cheap: no submenus are read). Bitmap entries (an MDI
/// child's system menu and its min/restore/close buttons) are left out.
pub fn titles(hwnd: HWND) -> Vec<String> {
    let Some(bar) = menu_of(hwnd) else { return Vec::new() };
    let n = unsafe { GetMenuItemCount(Some(bar)) };
    (0..n.max(0) as u32)
        .filter_map(|pos| raw(bar, pos))
        .filter(|(mii, _)| mii.fType.0 & MFT_SEPARATOR.0 == 0)
        .map(|(_, t)| clean_label(t.split('\t').next().unwrap_or("")))
        .filter(|t| !t.is_empty())
        .collect()
}

/// The whole menu bar: (title, entries) per top-level menu. A top-level entry that is itself a
/// command (no popup) comes back as a menu with that one command.
///
/// `init`: the title the user is opening (its position among the titles `titles` returns): the
/// app gets `WM_INITMENU` + `WM_INITMENUPOPUP` for it and its direct submenus first, as it would
/// before showing them itself, so checks and enabled states are current.
pub fn read(hwnd: HWND, init: Option<usize>) -> Vec<(String, Vec<Entry>)> {
    let Some(bar) = menu_of(hwnd) else { return Vec::new() };
    let n = unsafe { GetMenuItemCount(Some(bar)) };
    let mut out = Vec::new();
    let mut budget = MAX_ITEMS;
    let mut shown = 0usize;
    for pos in 0..n.max(0) as u32 {
        let Some((mii, text)) = raw(bar, pos) else { continue };
        if mii.fType.0 & MFT_SEPARATOR.0 != 0 {
            continue;
        }
        let title = clean_label(text.split('\t').next().unwrap_or(""));
        if title.is_empty() {
            continue;
        }
        let k = shown;
        shown += 1;
        if mii.hSubMenu.is_invalid() {
            let st = mii.fState.0;
            let e = Entry { label: title.clone(), id: mii.wID, enabled: st & (MFS_DISABLED.0 | MFS_GRAYED.0) == 0, ..Default::default() };
            out.push((title, vec![e]));
            continue;
        }
        if init == Some(k) {
            init_popup(hwnd, bar, mii.hSubMenu, pos);
        }
        out.push((title, read_popup(mii.hSubMenu, 1, &mut budget)));
    }
    out
}

/// Let the app prepare a menu before we read it (what Windows sends before it shows a menu).
/// All of it shares one time budget (this runs on the UI thread), and a message that fails or
/// times out ends it: a slow app gets its menus read as they are.
fn init_popup(hwnd: HWND, bar: HMENU, popup: HMENU, pos: u32) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(INIT_BUDGET_MS);
    let send = |msg: u32, wp: usize, lp: isize| -> bool {
        let left = deadline.saturating_duration_since(std::time::Instant::now()).as_millis() as u32;
        if left == 0 {
            return false;
        }
        let mut r = 0usize;
        let ok = unsafe { SendMessageTimeoutW(hwnd, msg, WPARAM(wp), LPARAM(lp), SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT, left.min(INIT_TIMEOUT_MS), Some(&mut r)) };
        ok.0 != 0
    };
    if !send(WM_INITMENU, bar.0 as usize, 0) || !send(WM_INITMENUPOPUP, popup.0 as usize, pos as isize) {
        return;
    }
    // Direct submenus are shown at the same time as their parent in our menus.
    let n = unsafe { GetMenuItemCount(Some(popup)) };
    let mut sent = 0;
    for p in 0..n.max(0) {
        let sub = unsafe { GetSubMenu(popup, p) };
        if !sub.is_invalid() && sent < 16 {
            if !send(WM_INITMENUPOPUP, sub.0 as usize, p as isize) {
                return;
            }
            sent += 1;
        }
    }
}

/// Run a menu command of `hwnd` (posted, so a busy app can't block us). false = refused
/// (window gone, or an elevated window that our messages can't reach).
pub fn post_command(hwnd: HWND, id: u32) -> bool {
    unsafe {
        IsWindow(Some(hwnd)).as_bool() && PostMessageW(Some(hwnd), WM_COMMAND, WPARAM(id as usize & 0xFFFF), LPARAM(0)).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::w;

    #[test]
    fn labels_are_cleaned() {
        assert_eq!(clean_label("&File"), "File");
        assert_eq!(clean_label("Save &As..."), "Save As…");
        assert_eq!(clean_label("Tom && Jerry"), "Tom & Jerry");
        assert_eq!(clean_label("開く(&O)"), "開く");
        assert_eq!(clean_label("Open (&O)..."), "Open…");
    }

    /// Across processes: a hidden window with a menu bar in another process of our own
    /// (`scratchpad/xproc_menu.ps1`, a WinForms MainMenu), read without sending it anything.
    /// Run with `cargo test -- --ignored xproc` while that script runs.
    #[test]
    #[ignore]
    fn xproc_mirror_reads_another_process() {
        let h = unsafe { FindWindowW(None, w!("aroot-xproc-menu-test")) }.expect("start xproc_menu.ps1 first");
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        assert_ne!(pid, std::process::id());
        assert_eq!(titles(h), vec!["File", "View"]);
        let m = read(h, None);
        let file = &m[0].1;
        let labels: Vec<&str> = file.iter().map(|e| if e.sep { "-" } else { e.label.as_str() }).collect();
        assert_eq!(labels, vec!["New", "Open…", "-", "Save As…"]);
        assert_eq!(file[0].shortcut, "Ctrl+N");
        assert_eq!(file[3].shortcut, "Ctrl+Shift+S");
        assert!(!file[3].enabled);
        assert!(m[1].1[0].checked);
        eprintln!("{m:#?}");
    }

    /// Build a real menu bar on a hidden window of our own, then read it back the way the
    /// mirror reads another app's menu.
    #[test]
    fn mirror_reads_a_real_menu_bar() {
        unsafe {
            let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("aroot menu test"), WS_OVERLAPPEDWINDOW, 0, 0, 200, 200, None, None, None, None).unwrap();
            let bar = CreateMenu().unwrap();
            let file = CreatePopupMenu().unwrap();
            AppendMenuW(file, MF_STRING, 101, w!("&New\tCtrl+N")).unwrap();
            AppendMenuW(file, MF_STRING, 102, w!("&Open...\tCtrl+O")).unwrap();
            AppendMenuW(file, MF_SEPARATOR, 0, None).unwrap();
            AppendMenuW(file, MF_STRING | MF_GRAYED, 103, w!("&Save\tShift+Ctrl+S")).unwrap();
            let recent = CreatePopupMenu().unwrap();
            AppendMenuW(recent, MF_STRING, 110, w!("&1 a.txt")).unwrap();
            let deeper = CreatePopupMenu().unwrap();
            AppendMenuW(deeper, MF_STRING, 120, w!("Deep")).unwrap();
            AppendMenuW(recent, MF_POPUP, deeper.0 as usize, w!("More")).unwrap();
            AppendMenuW(file, MF_POPUP, recent.0 as usize, w!("Open &Recent")).unwrap();
            AppendMenuW(file, MF_SEPARATOR, 0, None).unwrap();
            AppendMenuW(file, MF_OWNERDRAW, 104, None).unwrap();
            AppendMenuW(bar, MF_POPUP, file.0 as usize, w!("&File")).unwrap();
            let view = CreatePopupMenu().unwrap();
            AppendMenuW(view, MF_STRING | MF_CHECKED, 201, w!("&Word Wrap")).unwrap();
            AppendMenuW(bar, MF_POPUP, view.0 as usize, w!("&View")).unwrap();
            AppendMenuW(bar, MF_STRING, 301, w!("&Run!")).unwrap();
            let help = CreatePopupMenu().unwrap();
            AppendMenuW(help, MF_STRING, 401, w!("&About")).unwrap();
            AppendMenuW(bar, MF_POPUP, help.0 as usize, w!("&?")).unwrap();
            SetMenu(hwnd, Some(bar)).unwrap();

            assert_eq!(titles(hwnd), vec!["File", "View", "Run!", "?"]);
            let m = read(hwnd, None);
            assert_eq!(m.len(), 4);
            let (t, file) = &m[0];
            assert_eq!(t, "File");
            let labels: Vec<&str> = file.iter().map(|e| if e.sep { "-" } else { e.label.as_str() }).collect();
            // The owner-drawn item has no text: left out, and so is the separator before it.
            assert_eq!(labels, vec!["New", "Open…", "-", "Save", "Open Recent"]);
            assert_eq!(file[0].shortcut, "Ctrl+N");
            assert_eq!(file[0].id, 101);
            assert!(file[0].enabled);
            assert_eq!(file[3].shortcut, "Ctrl+Shift+S", "modifiers in aroot's order");
            assert!(!file[3].enabled, "grayed stays dimmed");
            assert!(file[4].popup);
            assert_eq!(file[4].sub[0].label, "1 a.txt");
            assert_eq!(file[4].sub[1].sub[0].label, "Deep");
            assert!(m[1].1[0].checked);
            assert_eq!(m[2].1[0].id, 301, "a top-level command becomes a one-item menu");
            assert_eq!(m[3].0, "?");
            let _ = DestroyWindow(hwnd);
        }
    }
}
