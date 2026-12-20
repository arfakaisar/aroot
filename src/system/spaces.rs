//! Windows' virtual desktops for Mission Control's strip (ADR-035): reading them and pressing the
//! user's own shortcuts for them.
//!
//! - **List, names, order, current desktop**: Explorer keeps them in the registry
//!   (`...\Explorer\VirtualDesktops`); they are only read. Where the current one is depends on the
//!   build: newer ones write it beside the list, older ones per session (`SessionInfo\<n>`).
//! - **Changes**: `Watch` asks the registry for one notification at a time. It exists only while
//!   Mission Control is open; nothing polls.
//! - **Switching, adding, closing**: Windows has no API for it, so `press` sends the documented
//!   shortcut (Win+Ctrl+←/→/D/F4). Who may press, and when, is decided in `ui/mission/switch.rs`.
//! - **Where the windows of other desktops are**: the documented `IVirtualDesktopManager`
//!   (`GetWindowDesktopId`), on a worker: it asks Explorer, which may be busy. Never for a game's
//!   window (the app filters the list by exe name first).

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::system::{reg, shell, sysinfo};

const DESKTOPS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\VirtualDesktops";

/// A desktop's GUID as the registry stores it.
pub type Id = [u8; 16];

#[derive(Clone, Debug, PartialEq)]
pub struct Desktop {
    pub id: Id,
    /// The name the user gave it ("" = none).
    pub name: String,
    /// Its own wallpaper file, when Windows noted one.
    pub wallpaper: Option<String>,
}

/// The desktops in order. Empty: Windows never wrote a list (there is only one).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub list: Vec<Desktop>,
    /// None = Windows doesn't say which one is in use.
    pub current: Option<usize>,
}

impl Snapshot {
    pub fn index(&self, id: &Id) -> Option<usize> {
        self.list.iter().position(|d| d.id == *id)
    }

    pub fn current_id(&self) -> Option<Id> {
        self.current.and_then(|i| self.list.get(i)).map(|d| d.id)
    }

    /// Its name, or "Desktop 2" as Windows and macOS call the ones without.
    pub fn label(&self, i: usize) -> String {
        match self.list.get(i) {
            Some(d) if !d.name.trim().is_empty() => d.name.trim().to_string(),
            _ => format!("Desktop {}", i + 1),
        }
    }
}

// ---------------------------------------------------------------- reading

fn id_of(b: &[u8]) -> Option<Id> {
    b.try_into().ok()
}

/// `{05FCBF82-35E7-45D9-AE1B-64EC7360687E}`, the subkey of a desktop's own values.
fn key_name(id: &Id) -> String {
    let d1 = u32::from_le_bytes([id[0], id[1], id[2], id[3]]);
    let (d2, d3) = (u16::from_le_bytes([id[4], id[5]]), u16::from_le_bytes([id[6], id[7]]));
    let tail: String = id[10..].iter().map(|b| format!("{b:02X}")).collect();
    format!("{{{d1:08X}-{d2:04X}-{d3:04X}-{:02X}{:02X}-{tail}}}", id[8], id[9])
}

/// The list from its raw values. `main` (newer builds) wins over `session` (older builds, and
/// possibly left over from before an update). A value that names no listed desktop counts for
/// nothing; with one desktop there is no doubt.
fn parse(ids: &[u8], main: Option<&[u8]>, session: Option<&[u8]>, mut own: impl FnMut(&Id) -> (String, Option<String>)) -> Snapshot {
    let list: Vec<Desktop> = ids
        .as_chunks::<16>()
        .0
        .iter()
        .map(|id| {
            let (name, wallpaper) = own(id);
            Desktop { id: *id, name, wallpaper }
        })
        .collect();
    let mut s = Snapshot { list, current: None };
    s.current = match s.list.len() {
        1 => Some(0),
        _ => [main, session].into_iter().flatten().filter_map(id_of).find_map(|id| s.index(&id)),
    };
    s
}

/// This process' session.
fn session() -> u32 {
    windows_core::link!("kernel32.dll" "system" fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> BOOL);
    let mut n = 0u32;
    unsafe {
        let _ = ProcessIdToSessionId(GetCurrentProcessId(), &mut n);
    }
    n
}

fn session_key() -> String {
    format!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\SessionInfo\\{}\\VirtualDesktops", session())
}

/// The desktops as they are now (a few registry reads).
pub fn read() -> Snapshot {
    let ids = reg::binary(HKEY_CURRENT_USER, DESKTOPS, "VirtualDesktopIDs").unwrap_or_default();
    let main = reg::binary(HKEY_CURRENT_USER, DESKTOPS, "CurrentVirtualDesktop");
    let session = reg::binary(HKEY_CURRENT_USER, &session_key(), "CurrentVirtualDesktop");
    parse(&ids, main.as_deref(), session.as_deref(), |id| {
        let key = format!("{DESKTOPS}\\Desktops\\{}", key_name(id));
        let text = |name| reg::text(HKEY_CURRENT_USER, &key, name);
        (text("Name").unwrap_or_default(), text("Wallpaper").filter(|p| !p.trim().is_empty()))
    })
}

// ---------------------------------------------------------------- changes

/// Posts `msg` to a window when the desktops change, until dropped. One notification per `arm`.
pub struct Watch {
    keys: Vec<HKEY>,
    event: HANDLE,
    wait: HANDLE,
    /// What the wait's callback posts (boxed: its address is the callback's context).
    to: Box<(isize, u32)>,
}

unsafe extern "system" fn changed(ctx: *mut core::ffi::c_void, _timeout: bool) {
    let (hwnd, msg) = *(ctx as *const (isize, u32));
    let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0));
}

impl Watch {
    /// None = Windows keeps no such list here: nothing could confirm a switch.
    pub fn new(hwnd: HWND, msg: u32) -> Option<Watch> {
        let open = |path: &str| {
            let mut k = HKEY::default();
            (unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(path), None, KEY_READ, &mut k) } == ERROR_SUCCESS).then_some(k)
        };
        let main = open(DESKTOPS)?;
        let event = unsafe { CreateEventW(None, false, false, None) }.unwrap_or_default();
        // (Dropped on every way out from here: the keys and the event are closed.)
        let mut w = Watch { keys: std::iter::once(main).chain(open(&session_key())).collect(), event, wait: HANDLE::default(), to: Box::new((hwnd.0 as isize, msg)) };
        if event.is_invalid() {
            return None;
        }
        let ctx = &*w.to as *const (isize, u32) as *const core::ffi::c_void;
        unsafe { RegisterWaitForSingleObject(&mut w.wait, event, Some(changed), Some(ctx), INFINITE, WT_EXECUTEINWAITTHREAD) }.ok()?;
        w.arm().then_some(w)
    }

    /// Ask for the next change (before reading the values, so none is missed).
    pub fn arm(&self) -> bool {
        let what = REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_THREAD_AGNOSTIC;
        let mut ok = true;
        for (i, k) in self.keys.iter().enumerate() {
            let r = unsafe { RegNotifyChangeKeyValue(*k, true, what, Some(self.event), true) };
            // (The second key is the older builds': it may be gone.)
            ok &= r == ERROR_SUCCESS || i > 0;
        }
        ok
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        unsafe {
            if !self.wait.is_invalid() {
                // Waits for a callback under way (it only posts a message).
                let _ = UnregisterWaitEx(self.wait, Some(INVALID_HANDLE_VALUE));
            }
            for k in self.keys.drain(..) {
                let _ = RegCloseKey(k);
            }
            if !self.event.is_invalid() {
                let _ = CloseHandle(self.event);
            }
        }
    }
}

// ---------------------------------------------------------------- the shortcuts

/// One of Windows' own shortcuts for its desktops.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    /// Win+Ctrl+←
    Prev,
    /// Win+Ctrl+→
    Next,
    /// Win+Ctrl+D: a new desktop at the end, and goes there.
    New,
    /// Win+Ctrl+F4: closes the desktop in use; its windows move to the one beside it.
    Close,
}

/// Press it once. false = Windows took none of it (nothing stays held down).
pub fn press(k: Key) -> bool {
    let vk = match k {
        Key::Prev => VK_LEFT,
        Key::Next => VK_RIGHT,
        Key::New => VK_D,
        Key::Close => VK_F4,
    };
    shell::send_combo(&[VK_LWIN.0, VK_LCONTROL.0, vk.0])
}

/// The user holds a modifier key: another shortcut would come out.
pub fn modifiers_held() -> bool {
    [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN].iter().any(|k| unsafe { GetAsyncKeyState(k.0 as i32) } < 0)
}

// ---------------------------------------------------------------- windows of other desktops

/// App windows the shell hides because they are on another desktop (or suspended), front first.
/// Handles only: the caller leaves out the games before anything is asked about them.
pub fn hidden_windows() -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<HWND>);
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || GetWindowTextLengthW(h) == 0 {
            return TRUE;
        }
        let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
        let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid());
        if !ex.contains(WS_EX_APPWINDOW) && (owned || ex.contains(WS_EX_TOOLWINDOW) || ex.contains(WS_EX_NOACTIVATE)) {
            return TRUE;
        }
        let mut c = 0u32;
        let hidden = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut c as *mut _ as *mut _, 4).is_ok() && c == DWM_CLOAKED_SHELL;
        if hidden && sysinfo::class_name(h) != "Windows.UI.Core.CoreWindow" {
            v.push(h);
        }
        TRUE
    }
    let mut v: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

/// Which desktop each window is on, and its frame on screen. Asks Explorer: on a worker with COM.
pub fn locate(wins: &[isize]) -> Vec<(Id, RECT)> {
    if wins.is_empty() {
        return Vec::new();
    }
    let Ok(m) = (unsafe { CoCreateInstance::<_, IVirtualDesktopManager>(&VirtualDesktopManager, None, CLSCTX_INPROC_SERVER) }) else { return Vec::new() };
    wins.iter()
        .filter_map(|&h| {
            let h = HWND(h as *mut _);
            let g = unsafe { m.GetWindowDesktopId(h) }.ok().filter(|g| *g != GUID::zeroed())?;
            let mut r = RECT::default();
            unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32) }.ok()?;
            Some((id_from(&g), r))
        })
        .collect()
}

fn id_from(g: &GUID) -> Id {
    let mut id = [0u8; 16];
    id[..4].copy_from_slice(&g.data1.to_le_bytes());
    id[4..6].copy_from_slice(&g.data2.to_le_bytes());
    id[6..8].copy_from_slice(&g.data3.to_le_bytes());
    id[8..].copy_from_slice(&g.data4);
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(n: u8) -> Vec<u8> {
        (1..=n).flat_map(|k| [k; 16]).collect()
    }
    fn plain(_: &Id) -> (String, Option<String>) {
        (String::new(), None)
    }

    #[test]
    fn the_registry_names_a_desktop_by_its_guid() {
        let g = GUID::from_u128(0x05FCBF82_35E7_45D9_AE1B_64EC7360687E);
        assert_eq!(key_name(&id_from(&g)), "{05FCBF82-35E7-45D9-AE1B-64EC7360687E}");
    }

    #[test]
    fn where_the_current_desktop_is_kept() {
        let (two, three, gone) = ([2u8; 16], [3u8; 16], [9u8; 16]);
        // Newer builds: beside the list. Older ones: per session. Both: the newer place.
        assert_eq!(parse(&ids(3), Some(&two), None, plain).current, Some(1));
        assert_eq!(parse(&ids(3), None, Some(&three), plain).current, Some(2));
        assert_eq!(parse(&ids(3), Some(&two), Some(&three), plain).current, Some(1));
        // One that is not in the list is ignored; nothing at all is "not known".
        assert_eq!(parse(&ids(3), Some(&gone), Some(&three), plain).current, Some(2));
        assert_eq!(parse(&ids(3), Some(&gone), None, plain).current, None);
        assert_eq!(parse(&ids(3), Some(&[1, 2, 3]), None, plain).current, None);
        assert_eq!(parse(&ids(2), None, None, plain).current, None);
    }

    #[test]
    fn one_desktop_is_the_current_one() {
        assert_eq!(parse(&ids(1), None, None, plain).current, Some(0));
        let none = parse(&[], None, None, plain);
        assert!(none.list.is_empty() && none.current.is_none());
        // A damaged list: whole GUIDs only.
        assert_eq!(parse(&ids(2)[..20], None, None, plain).list.len(), 1);
    }

    #[test]
    fn names() {
        let s = parse(&ids(2), None, None, |id| (if id[0] == 2 { " Work ".into() } else { String::new() }, None));
        assert_eq!((s.label(0), s.label(1)), ("Desktop 1".to_string(), "Work".to_string()));
    }
}
