//! What lies on the desktop: the items of the user's and the Public Desktop folders, read on a
//! short-lived thread; a watcher thread that blocks on the folders' change notifications (no
//! polling: it sleeps in `WaitForMultipleObjects` until a file is added, removed or renamed);
//! and what can be done with an item (open, show in File Explorer, rename, new folder). Shell
//! context-menu extensions are never loaded: Aroot's own menu offers the actions.

use std::sync::Mutex;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::log;

/// One thing on the desktop.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub path: String,
    /// What Explorer shows (no `.lnk`; extensions as the user has them).
    pub name: String,
    /// The path in lower case: where its position is kept.
    pub key: String,
    pub folder: bool,
}

fn known_folder(id: &GUID) -> Option<String> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.is_empty())
    }
}

/// The user's Desktop folder (wherever it was moved to; OneDrive included).
pub fn user_desktop() -> Option<String> {
    known_folder(&FOLDERID_Desktop)
}

/// The folders the desktop shows: the user's, then the Public one.
pub fn desktop_dirs() -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for d in [user_desktop(), known_folder(&FOLDERID_PublicDesktop)].into_iter().flatten() {
        if !v.iter().any(|x| x.eq_ignore_ascii_case(&d)) {
            v.push(d);
        }
    }
    v
}

/// The name Explorer shows for `path` (hides `.lnk` and, as the user set it, known extensions).
fn display_name(path: &str) -> String {
    let fallback = || std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string());
    unsafe {
        let mut info = SHFILEINFOW::default();
        let p = HSTRING::from(path);
        if SHGetFileInfoW(&p, FILE_FLAGS_AND_ATTRIBUTES(0), Some(&mut info), std::mem::size_of::<SHFILEINFOW>() as u32, SHGFI_DISPLAYNAME) != 0 {
            let n = crate::util::from_wide(&info.szDisplayName);
            if !n.trim().is_empty() {
                return n;
            }
        }
    }
    fallback()
}

/// Every visible item of `dirs`, folders and files mixed, by name (Explorer's "Sort by Name").
/// Hidden and system files (`desktop.ini`) are left out. Needs COM (display names).
pub fn scan(dirs: &[String]) -> Vec<Item> {
    let mut v = Vec::new();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let path = e.path().to_string_lossy().into_owned();
            let attrs = unsafe { GetFileAttributesW(&HSTRING::from(path.as_str())) };
            if attrs == INVALID_FILE_ATTRIBUTES || attrs & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0) != 0 {
                continue;
            }
            let folder = attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
            let name = display_name(&path);
            v.push(Item { key: path.to_lowercase(), path, name, folder });
        }
    }
    v.sort_by(|a, b| natural(&a.name, &b.name).then_with(|| a.key.cmp(&b.key)));
    v
}

/// Explorer's name order: case-insensitive, numbers by value ("2" before "10").
pub fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let (a, b) = (HSTRING::from(a), HSTRING::from(b));
    match unsafe { StrCmpLogicalW(&a, &b) } {
        x if x < 0 => std::cmp::Ordering::Less,
        0 => std::cmp::Ordering::Equal,
        _ => std::cmp::Ordering::Greater,
    }
}

/// The last finished scan: (generation, items).
static SCANNED: Mutex<Option<(u64, Vec<Item>)>> = Mutex::new(None);

/// Read the folders on a short-lived thread; `notify` gets `msg` when done.
pub fn spawn_scan(gen: u64, dirs: Vec<String>, notify: HWND, msg: u32) {
    let target = notify.0 as isize;
    let _ = crate::system::spawn_com("aroot-desktop-scan", true, move || {
        let items = scan(&dirs);
        if let Ok(mut s) = SCANNED.lock() {
            *s = Some((gen, items));
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(target as *mut _)), msg, WPARAM(0), LPARAM(0));
        }
    });
}

pub fn take_scan() -> Option<(u64, Vec<Item>)> {
    SCANNED.lock().ok().and_then(|mut s| s.take())
}

// ---------------------------------------------------------------- watching the folders

/// A thread that sleeps until one of the folders changes (names, folders, attributes), waits a
/// moment for the burst to settle, and posts `msg` once. Dropping it ends the thread.
pub struct Watcher {
    stop: HANDLE,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// After a change, more changes within this long are taken together (a copy of many files).
const SETTLE_MS: u32 = 250;

impl Watcher {
    pub fn start(dirs: &[String], notify: HWND, msg: u32) -> Option<Watcher> {
        unsafe {
            let stop = CreateEventW(None, true, false, None).ok()?;
            let filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_ATTRIBUTES;
            let mut handles: Vec<isize> = Vec::new();
            for d in dirs {
                match FindFirstChangeNotificationW(&HSTRING::from(d.as_str()), false, filter) {
                    Ok(h) if !h.is_invalid() => handles.push(h.0 as isize),
                    _ => log(&format!("desktop: cannot watch {d}")),
                }
            }
            if handles.is_empty() {
                let _ = CloseHandle(stop);
                return None;
            }
            let (stop_raw, target, owned) = (stop.0 as isize, notify.0 as isize, handles.clone());
            let thread = std::thread::Builder::new()
                .name("aroot-desktop-watch".into())
                .spawn(move || {
                    let stop = HANDLE(stop_raw as *mut _);
                    let hs: Vec<HANDLE> = owned.iter().map(|&h| HANDLE(h as *mut _)).collect();
                    let mut all = vec![stop];
                    all.extend(hs.iter().copied());
                    loop {
                        let r = WaitForMultipleObjects(&all, false, INFINITE);
                        let i = r.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
                        if i == 0 || i >= all.len() {
                            break;
                        }
                        let _ = FindNextChangeNotification(all[i]);
                        // Let the burst settle (re-arming whatever fired meanwhile).
                        if WaitForSingleObject(stop, SETTLE_MS) == WAIT_OBJECT_0 {
                            break;
                        }
                        for h in &hs {
                            if WaitForSingleObject(*h, 0) == WAIT_OBJECT_0 {
                                let _ = FindNextChangeNotification(*h);
                            }
                        }
                        let _ = PostMessageW(Some(HWND(target as *mut _)), msg, WPARAM(0), LPARAM(0));
                    }
                    for h in hs {
                        let _ = FindCloseChangeNotification(h);
                    }
                })
                .ok();
            if thread.is_none() {
                for h in handles {
                    let _ = FindCloseChangeNotification(HANDLE(h as *mut _));
                }
                let _ = CloseHandle(stop);
                return None;
            }
            Some(Watcher { stop, thread })
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        unsafe {
            let _ = SetEvent(self.stop);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        unsafe {
            let _ = CloseHandle(self.stop);
        }
    }
}

// ---------------------------------------------------------------- actions

/// `ShellExecuteExW` on a worker (a slow network target never holds up the UI thread).
fn execute(file: String, params: Option<String>, dir: Option<String>) {
    let _ = crate::system::spawn_com("aroot-desktop-open", true, move || unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let f = HSTRING::from(file.as_str());
        let p = params.as_deref().map(HSTRING::from);
        let d = dir.as_deref().map(HSTRING::from);
        let mut sei = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpFile: PCWSTR(f.as_ptr()),
            lpParameters: p.as_ref().map(|p| PCWSTR(p.as_ptr())).unwrap_or(PCWSTR::null()),
            lpDirectory: d.as_ref().map(|d| PCWSTR(d.as_ptr())).unwrap_or(PCWSTR::null()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        if ShellExecuteExW(&mut sei).is_err() {
            // Without the "no UI" flag Windows asks how to open it (no program for the type).
            sei.fMask = SEE_MASK_NOASYNC;
            if ShellExecuteExW(&mut sei).is_err() {
                log(&format!("desktop: cannot open {file}"));
            }
        }
    });
}

/// Open an item (its default action: a folder opens in File Explorer with its path).
pub fn open(path: &str) {
    let p = std::path::Path::new(path);
    let dir = p.parent().map(|d| d.to_string_lossy().into_owned());
    execute(path.to_string(), None, dir);
}

/// File Explorer with the item selected (always started with a path: it also works when
/// Explorer is not the shell).
pub fn reveal(path: &str) {
    let win = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    execute(format!("{win}\\explorer.exe"), Some(format!("/select,\"{path}\"")), None);
}

/// Get Info: the item's Properties (General page).
pub fn properties(path: &str) {
    unsafe {
        let p = HSTRING::from(path);
        let _ = SHObjectProperties(None, SHOP_FILEPATH, &p, PCWSTR::null());
    }
}

/// A name Windows accepts for a file (no path characters, not empty, no trailing dot/space).
pub fn valid_name(n: &str) -> bool {
    let t = n.trim_end_matches([' ', '.']);
    !t.trim().is_empty() && t.len() == n.len() && !n.chars().any(|c| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || (c as u32) < 32)
}

/// The new name of `path` when it is renamed to what the user typed: the extension Explorer
/// hid stays on (as Explorer does).
pub fn renamed_path(path: &str, shown: &str, typed: &str) -> Option<String> {
    let p = std::path::Path::new(path);
    let parent = p.parent()?;
    let file = p.file_name()?.to_string_lossy().into_owned();
    // What the shown name lacks of the file name (".lnk", ".txt" when extensions are hidden).
    let hidden = if file.len() > shown.len() && file.to_lowercase().starts_with(&shown.to_lowercase()) { file[shown.len()..].to_string() } else { String::new() };
    let typed = typed.trim();
    if !valid_name(typed) {
        return None;
    }
    Some(parent.join(format!("{typed}{hidden}")).to_string_lossy().into_owned())
}

/// Rename on a worker (`SHFileOperationW`, undoable; Windows asks on a clash).
pub fn rename(from: String, to: String) {
    let _ = crate::system::spawn_com("aroot-desktop-rename", true, move || unsafe {
        let a: Vec<u16> = from.encode_utf16().chain([0, 0]).collect();
        let b: Vec<u16> = to.encode_utf16().chain([0, 0]).collect();
        let mut op = SHFILEOPSTRUCTW { wFunc: FO_RENAME, pFrom: PCWSTR(a.as_ptr()), pTo: PCWSTR(b.as_ptr()), fFlags: FOF_ALLOWUNDO.0 as u16, ..Default::default() };
        let r = SHFileOperationW(&mut op);
        if r != 0 {
            log(&format!("desktop: rename failed ({r})"));
        }
    });
}

/// A new folder on the user's desktop ("untitled folder", "untitled folder 2", …, as the
/// Finder names them). Its path, or None.
pub fn new_folder() -> Option<String> {
    let d = user_desktop()?;
    for n in 1..1000 {
        let name = if n == 1 { "untitled folder".to_string() } else { format!("untitled folder {n}") };
        let p = std::path::Path::new(&d).join(&name);
        if p.exists() {
            continue;
        }
        return std::fs::create_dir(&p).ok().map(|_| p.to_string_lossy().into_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renaming_keeps_the_hidden_extension() {
        assert_eq!(renamed_path("C:\\D\\Notes.lnk", "Notes", "Ideas").as_deref(), Some("C:\\D\\Ideas.lnk"));
        assert_eq!(renamed_path("C:\\D\\a.txt", "a.txt", "b.md").as_deref(), Some("C:\\D\\b.md"));
        assert_eq!(renamed_path("C:\\D\\Folder", "Folder", "New").as_deref(), Some("C:\\D\\New"));
        assert_eq!(renamed_path("C:\\D\\a.txt", "a", "x/y"), None);
        assert_eq!(renamed_path("C:\\D\\a.txt", "a", "   "), None);
        assert!(!valid_name("name."));
        assert!(valid_name("report v2"));
    }
}
