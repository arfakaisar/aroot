//! Process & window info.
//!
//! Anti-cheat principle: process names come from a Toolhelp snapshot (WITHOUT opening
//! a handle). A handle (PROCESS_QUERY_LIMITED_INFORMATION only, the weakest right) is
//! opened only for non-game processes that have a window in the dock, once per process.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::PropertiesSystem::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::from_wide;

#[derive(Clone, Default)]
pub struct ProcInfo {
    pub name: String, // real exe name, e.g. "chrome.exe"
    pub path: Option<String>,
    pub aumid: Option<String>, // package identity (Store / MSIX apps)
    /// Runs elevated (as administrator): our keystrokes can't reach it (UIPI).
    pub elevated: bool,
    parent: u32,
    queried: bool,
}

/// The processes of the games seen filling a monitor right now (own fullscreen detection, by
/// window: an unlisted game too). Nothing of Aroot opens them, sends them keys or reads their
/// menus while they run (ADR-026). Set by game mode, read wherever a process or its windows
/// would be touched.
static GAME_PIDS: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

/// The pids of the games running now (see `GAME_PIDS`).
pub fn set_game_pids(pids: Vec<u32>) {
    if let Ok(mut g) = GAME_PIDS.lock() {
        *g = pids;
    }
}

/// `pid` is a game's that runs now (never opened, see `GAME_PIDS`).
pub fn is_game_pid(pid: u32) -> bool {
    pid != 0 && GAME_PIDS.lock().map(|g| g.contains(&pid)).unwrap_or(true)
}

/// A game runs beside the menu bar and Dock (in full game mode none of our windows is up).
pub fn game_running() -> bool {
    GAME_PIDS.lock().map(|g| !g.is_empty()).unwrap_or(true)
}

/// `h` belongs to a game that runs now.
pub fn is_game_window(h: HWND) -> bool {
    !h.is_invalid() && is_game_pid(window_pid(h))
}

/// A snapshot this young is trusted before opening a not-yet-queried pid (PID reuse check).
const SNAP_FRESH: Duration = Duration::from_millis(250);
/// Cached names are never served from a snapshot older than this.
const SNAP_MAX_AGE: Duration = Duration::from_millis(1500);

/// pid -> process, from Toolhelp snapshots. PIDs are reused, so an entry is only trusted while
/// its snapshot is recent; a handle is only ever opened right after a fresh snapshot confirmed
/// the pid's exe name (a game that took over a stale pid is never opened).
#[derive(Default)]
pub struct ProcCache {
    map: HashMap<u32, ProcInfo>,
    taken: Option<Instant>,
}

impl ProcCache {
    fn refresh_snapshot(&mut self) {
        let mut fresh: HashMap<u32, ProcInfo> = HashMap::new();
        let ok = each_process(|pid, parent, name| {
            // Same name and parent: most likely the same process (keep its queried info).
            let info = match self.map.remove(&pid) {
                Some(old) if old.name == name && old.parent == parent => old,
                _ => ProcInfo { name: name.to_string(), parent, ..Default::default() },
            };
            fresh.insert(pid, info);
        });
        if !ok {
            return;
        }
        self.map = fresh;
        self.taken = Some(Instant::now());
    }

    fn age_over(&self, max: Duration) -> bool {
        self.taken.is_none_or(|t| t.elapsed() > max)
    }

    /// Start of a pass over many windows (rescan, foreground change): one fresh snapshot
    /// serves the whole burst.
    pub fn begin_pass(&mut self) {
        if self.age_over(SNAP_FRESH) {
            self.refresh_snapshot();
        }
    }

    fn lookup(&mut self, pid: u32) {
        // Unknown pid: re-snapshot, but not again within the same burst (pids of dead windows).
        let unknown = !self.map.contains_key(&pid) && self.age_over(Duration::from_millis(50));
        if unknown || self.age_over(SNAP_MAX_AGE) {
            self.refresh_snapshot();
        }
    }

    /// Exe name only (without opening a process handle).
    pub fn name(&mut self, pid: u32) -> Option<String> {
        self.lookup(pid);
        self.map.get(&pid).map(|p| p.name.clone())
    }

    /// Full info. `is_game` gets the lowercase name; when it returns true, no handle is opened.
    pub fn info(&mut self, pid: u32, is_game: impl Fn(&str) -> bool) -> ProcInfo {
        self.lookup(pid);
        if self.map.get(&pid).is_some_and(|p| !p.queried) && self.age_over(SNAP_FRESH) {
            self.refresh_snapshot();
        }
        // Still stale (the snapshot failed): name only, never open an unconfirmed pid.
        let confirmed = !self.age_over(SNAP_FRESH);
        let Some(p) = self.map.get_mut(&pid) else { return ProcInfo::default() };
        if !p.queried && confirmed {
            p.queried = true;
            if !is_game(&p.name.to_lowercase()) && !is_game_pid(pid) {
                unsafe {
                    if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                        let mut buf = [0u16; 1024];
                        let mut len = buf.len() as u32;
                        if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok() {
                            p.path = Some(String::from_utf16_lossy(&buf[..len as usize]));
                        }
                        let mut alen = buf.len() as u32;
                        if GetApplicationUserModelId(h, &mut alen, Some(PWSTR(buf.as_mut_ptr()))) == ERROR_SUCCESS {
                            let a = from_wide(&buf);
                            if !a.is_empty() {
                                p.aumid = Some(a);
                            }
                        }
                        // Elevated apps drop our stand-in keystrokes (UIPI): the menus dim them.
                        // A token we may not even query belongs to an elevated process.
                        let mut tok = HANDLE::default();
                        if windows::Win32::System::Threading::OpenProcessToken(h, windows::Win32::Security::TOKEN_QUERY, &mut tok).is_ok() {
                            let mut e = windows::Win32::Security::TOKEN_ELEVATION::default();
                            let mut len = 0u32;
                            if windows::Win32::Security::GetTokenInformation(
                                tok,
                                windows::Win32::Security::TokenElevation,
                                Some(&mut e as *mut _ as *mut _),
                                std::mem::size_of::<windows::Win32::Security::TOKEN_ELEVATION>() as u32,
                                &mut len,
                            )
                            .is_ok()
                            {
                                p.elevated = e.TokenIsElevated != 0;
                            }
                            let _ = CloseHandle(tok);
                        } else {
                            p.elevated = true;
                        }
                        let _ = CloseHandle(h);
                    }
                }
            }
        }
        p.clone()
    }
}

pub fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

/// The shell's process (Explorer): owner of the desktop window. 0 while there is none.
pub fn shell_pid() -> u32 {
    let h = unsafe { GetShellWindow() };
    if h.is_invalid() {
        0
    } else {
        window_pid(h)
    }
}

/// Every process in a Toolhelp snapshot: `f(pid, parent pid, exe name)`. No process handle is
/// opened. false = no snapshot could be taken.
pub fn each_process(mut f: impl FnMut(u32, u32, &str)) -> bool {
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return false };
        let mut pe = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut pe).is_ok() {
            loop {
                f(pe.th32ProcessID, pe.th32ParentProcessID, &from_wide(&pe.szExeFile));
                if Process32NextW(snap, &mut pe).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    true
}

/// `pid` runs an `aroot.exe` (by the name in a Toolhelp snapshot: no handle is opened). For a
/// pid that came from a command line, before anything waits on it.
pub fn is_aroot_pid(pid: u32) -> bool {
    let mut found = false;
    each_process(|p, _, exe| found |= p == pid && exe.eq_ignore_ascii_case("aroot.exe"));
    pid != 0 && found
}

pub fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn is_cloaked(hwnd: HWND) -> bool {
    let mut v = 0u32;
    unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut v as *mut _ as *mut _, std::mem::size_of::<u32>() as u32).is_ok()
            && v != 0
    }
}

/// Aroot's own desktop window (shell mode, `ui/desktop`) and the one-row window under it.
pub const OWN_DESKTOP_CLASS: &str = "arootDesktop";
pub const OWN_DESKTOP_EDGE_CLASS: &str = "arootDesktopEdge";

/// A window class that is the desktop: Explorer's (`Progman`, `WorkerW`) or Aroot's own in
/// shell mode. Every "the desktop is in front" check goes through this.
pub fn is_desktop_class(class: &str) -> bool {
    matches!(class, "Progman" | "WorkerW") || class == OWN_DESKTOP_CLASS || class == OWN_DESKTOP_EDGE_CLASS
}

pub fn is_shell_window(hwnd: HWND) -> bool {
    is_shell_class(&class_name(hwnd))
}

/// The desktop, a taskbar or the desktop switcher, by class.
pub fn is_shell_class(c: &str) -> bool {
    is_desktop_class(c) || matches!(c, "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "VirtualDesktopGestureSwitcher" | "VirtualDesktopHotkeySwitcher")
}

/// Windows' virtual-desktop switcher (4-finger swipe, Win+Ctrl+arrow): a full-screen window
/// that covers everything while the desktops slide.
pub fn is_desktop_switcher(hwnd: HWND) -> bool {
    matches!(class_name(hwnd).as_str(), "VirtualDesktopGestureSwitcher" | "VirtualDesktopHotkeySwitcher")
}

/// Windows that belong in the dock (rules similar to the Windows taskbar).
pub fn is_app_window(h: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(h).as_bool() {
            return false;
        }
        let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
        let app = ex.contains(WS_EX_APPWINDOW);
        if !app && (ex.contains(WS_EX_TOOLWINDOW) || ex.contains(WS_EX_NOACTIVATE)) {
            return false;
        }
        if !app {
            if let Ok(owner) = GetWindow(h, GW_OWNER) {
                if !owner.is_invalid() {
                    return false;
                }
            }
        }
        if is_cloaked(h) || GetWindowTextLengthW(h) == 0 {
            return false;
        }
        // aroot's own dialogs (confirmations, message boxes, Get Info) are not apps in the dock.
        let pid = window_pid(h);
        if pid == GetCurrentProcessId() || crate::system::properties::is_helper(pid) {
            return false;
        }
    }
    !matches!(
        class_name(h).as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow" | "arootWnd"
    )
}

/// All app windows in z-order (topmost first).
pub fn enum_app_windows() -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<HWND>);
        if is_app_window(h) {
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

/// System.AppUserModel.ID
const PKEY_APPUSERMODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

unsafe fn aumid_prop(store: &IPropertyStore) -> Option<String> {
    let v = store.GetValue(&PKEY_APPUSERMODEL_ID).ok()?;
    let p = PropVariantToStringAlloc(&v).ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as *const _));
    s.filter(|s| !s.is_empty())
}

/// The AppUserModelID set on a window (used by UWP apps via ApplicationFrameHost).
pub fn window_aumid(hwnd: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        aumid_prop(&store)
    }
}

/// AppUserModelID of a browser web-app (PWA) window, e.g. "Chrome._crx_<app id>", so it groups
/// like on the Windows taskbar (and with its pinned shortcut). Only asked of Chromium browsers:
/// reading another window's property store may open its process.
pub fn web_app_aumid(hwnd: HWND, exe_lower: &str) -> Option<String> {
    const BROWSERS: [&str; 5] = ["chrome.exe", "msedge.exe", "brave.exe", "vivaldi.exe", "chromium.exe"];
    if !BROWSERS.contains(&exe_lower) {
        return None;
    }
    window_aumid(hwnd).filter(|a| a.contains("_crx_"))
}

thread_local! {
    static DESC_CACHE: RefCell<HashMap<String, Option<String>>> = RefCell::new(HashMap::new());
}

/// FileDescription from the version resource (e.g. "Google Chrome"), cached.
pub fn file_description(path: &str) -> Option<String> {
    let key = path.to_lowercase();
    if let Some(v) = DESC_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return v;
    }
    let v = unsafe { read_description(path) };
    DESC_CACHE.with(|c| c.borrow_mut().insert(key, v.clone()));
    v
}

unsafe fn read_description(path: &str) -> Option<String> {
    let hp = HSTRING::from(path);
    let size = GetFileVersionInfoSizeW(&hp, None);
    if size == 0 {
        return None;
    }
    let mut data = vec![0u8; size as usize];
    GetFileVersionInfoW(&hp, None, size, data.as_mut_ptr() as *mut _).ok()?;
    let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut len = 0u32;
    let mut langs: Vec<(u16, u16)> = Vec::new();
    if VerQueryValueW(data.as_ptr() as *const _, w!("\\VarFileInfo\\Translation"), &mut ptr, &mut len).as_bool() && len >= 4 {
        let n = len as usize / 4;
        let arr = std::slice::from_raw_parts(ptr as *const u16, n * 2);
        for i in 0..n {
            langs.push((arr[i * 2], arr[i * 2 + 1]));
        }
    }
    langs.push((0x0409, 0x04B0));
    langs.push((0x0409, 0x04E4));
    for (lang, cp) in langs {
        let q = HSTRING::from(format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\FileDescription"));
        if VerQueryValueW(data.as_ptr() as *const _, &q, &mut ptr, &mut len).as_bool() && len > 1 {
            let s = std::slice::from_raw_parts(ptr as *const u16, len as usize);
            let s = from_wide(s).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

/// The AppUserModelID a shortcut carries.
pub fn lnk_aumid(path: &str) -> Option<String> {
    unsafe {
        let pf: IPersistFile = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        pf.Load(&HSTRING::from(path), STGM_READ).ok()?;
        aumid_prop(&pf.cast::<IPropertyStore>().ok()?)
    }
}

/// What a .lnk pin is matched by against running windows: the target exe path, or the
/// AppUserModelID for Store apps and browser web apps (the key running UWP / PWA windows get).
/// Never calls Resolve, so it never touches the network or triggers an MSI repair.
pub fn resolve_lnk(path: &str) -> Option<String> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        pf.Load(&HSTRING::from(path), STGM_READ).ok()?;
        if let Some(p) = msi_target(&link, path) {
            return Some(p);
        }
        let aumid = link.cast::<IPropertyStore>().ok().and_then(|s| aumid_prop(&s));
        let mut buf = [0u16; 1024];
        let target = link
            .GetPath(&mut buf, std::ptr::null_mut(), 0)
            .ok()
            .map(|_| from_wide(&buf))
            .filter(|s| !s.is_empty());
        match target {
            // Chromium web apps start via <browser>_proxy.exe; their windows carry the AUMID.
            Some(t) if aumid.is_some() && t.to_lowercase().ends_with("_proxy.exe") => aumid,
            Some(t) => Some(t),
            None => aumid.or_else(|| idlist_target(&link)),
        }
    }
}

/// Target of a shortcut that only holds an ID list (e.g. a Store app dragged from Start):
/// the AUMID for Apps-folder items, else the item's file system path.
unsafe fn idlist_target(link: &IShellLinkW) -> Option<String> {
    let pidl = link.GetIDList().ok()?;
    if pidl.is_null() {
        return None;
    }
    let name = SHGetNameFromIDList(pidl, SIGDN_DESKTOPABSOLUTEPARSING);
    CoTaskMemFree(Some(pidl as *const _));
    let p = name.ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as *const _));
    let s = s?;
    for pre in ["shell:AppsFolder\\", "::{4234D49B-0245-4DF3-B780-3893943456E1}\\"] {
        if s.get(..pre.len()).is_some_and(|h| h.eq_ignore_ascii_case(pre)) {
            return Some(s[pre.len()..].to_string()).filter(|a| !a.is_empty());
        }
    }
    // Other virtual items (Control Panel, This PC, ...) have no running-window equivalent.
    (!s.is_empty() && !s.starts_with("::")).then_some(s)
}

/// Installed exe behind an advertised (MSI "Darwin") shortcut. msi.dll is only loaded for these.
unsafe fn msi_target(link: &IShellLinkW, path: &str) -> Option<String> {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
    type GetShortcutTarget = unsafe extern "system" fn(PCWSTR, PWSTR, PWSTR, PWSTR) -> u32;
    type GetComponentPath = unsafe extern "system" fn(PCWSTR, PCWSTR, PWSTR, *mut u32) -> i32;
    let data: IShellLinkDataList = link.cast().ok()?;
    if data.GetFlags().ok()? & SLDF_HAS_DARWINID.0 as u32 == 0 {
        return None;
    }
    let msi = LoadLibraryExW(w!("msi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
    let out = (|| {
        let get_target: GetShortcutTarget = std::mem::transmute(GetProcAddress(msi, s!("MsiGetShortcutTargetW"))?);
        let get_path: GetComponentPath = std::mem::transmute(GetProcAddress(msi, s!("MsiGetComponentPathW"))?);
        // GUID strings are 38 chars; feature ids are at most 38 (MAX_FEATURE_CHARS).
        let (mut product, mut feature, mut component) = ([0u16; 39], [0u16; 39], [0u16; 39]);
        let lnk = HSTRING::from(path);
        let r = get_target(
            PCWSTR(lnk.as_ptr()),
            PWSTR(product.as_mut_ptr()),
            PWSTR(feature.as_mut_ptr()),
            PWSTR(component.as_mut_ptr()),
        );
        if r != 0 {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        // MsiGetComponentPath only reports where the component is; it never installs or repairs.
        let state = get_path(PCWSTR(product.as_ptr()), PCWSTR(component.as_ptr()), PWSTR(buf.as_mut_ptr()), &mut len);
        const INSTALLSTATE_LOCAL: i32 = 3;
        const INSTALLSTATE_SOURCE: i32 = 4;
        if state == INSTALLSTATE_LOCAL || state == INSTALLSTATE_SOURCE {
            Some(from_wide(&buf)).filter(|s| !s.is_empty())
        } else {
            None
        }
    })();
    // Advertised shortcuts are rare: msi.dll (and what it pulls in) isn't kept loaded for them.
    let _ = FreeLibrary(msi);
    out
}

/// Display name of a shell item (e.g. "Settings" for shell:AppsFolder\...).
pub fn shell_display_name(parsing: &str) -> Option<String> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(parsing), None).ok()?;
        let p = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

thread_local! {
    /// parsing name -> (display name, when resolved). UI thread only.
    static DISPLAY_NAMES: RefCell<HashMap<String, (Option<String>, Instant)>> = RefCell::new(HashMap::new());
}

/// `shell_display_name` with a small cache (it goes through the shell namespace: too slow for
/// every rescan). Misses are retried after 30 s (an app may get registered meanwhile).
pub fn shell_display_name_cached(parsing: &str) -> Option<String> {
    const MAX: usize = 256;
    const MISS_TTL: Duration = Duration::from_secs(30);
    let hit = DISPLAY_NAMES.with(|c| {
        c.borrow().get(parsing).and_then(|(name, at)| if name.is_some() || at.elapsed() < MISS_TTL { Some(name.clone()) } else { None })
    });
    if let Some(name) = hit {
        return name;
    }
    let name = shell_display_name(parsing);
    DISPLAY_NAMES.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= MAX && !c.contains_key(parsing) {
            c.clear();
        }
        c.insert(parsing.to_string(), (name.clone(), Instant::now()));
    });
    name
}

pub fn file_stem(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// A human-friendly name for an exe.
pub fn exe_display_name(path: &str) -> String {
    let lower = path.to_lowercase();
    if lower.ends_with("\\explorer.exe") {
        return "File Explorer".into();
    }
    file_description(path).unwrap_or_else(|| file_stem(path))
}
