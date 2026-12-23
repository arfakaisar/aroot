//! What lies on the desktop: the items of the user's and the Public Desktop folders, read on a
//! short-lived thread; a watcher thread that blocks on the folders' change notifications (no
//! polling: it sleeps in `WaitForMultipleObjects` until a file is added, removed or renamed);
//! and what can be done with an item (open, show in File Explorer, rename, new folder). Shell
//! context-menu extensions are never loaded: Aroot's own menu offers the actions.

use std::sync::atomic::{AtomicU64, Ordering};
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
    /// When the file was last written (100 ns since 1601; 0 = unknown): a changed file's icon
    /// is read again.
    pub stamp: u64,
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
#[cfg_attr(not(aroot_dev), allow(dead_code))]
pub fn scan(dirs: &[String]) -> Vec<Item> {
    scan_read(dirs).0
}

/// `scan`, and the folders that could be read (an unreachable one says nothing about the
/// positions of its items).
pub fn scan_read(dirs: &[String]) -> (Vec<Item>, Vec<String>) {
    let mut v = Vec::new();
    let mut read = Vec::new();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        read.push(d.clone());
        for e in rd.flatten() {
            let path = e.path().to_string_lossy().into_owned();
            let attrs = unsafe { GetFileAttributesW(&HSTRING::from(path.as_str())) };
            if attrs == INVALID_FILE_ATTRIBUTES || attrs & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0) != 0 {
                continue;
            }
            let folder = attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
            let name = display_name(&path);
            // From the folder listing itself (no extra file access).
            let stamp = e.metadata().map(|m| std::os::windows::fs::MetadataExt::last_write_time(&m)).unwrap_or(0);
            v.push(Item { key: path.to_lowercase(), path, name, folder, stamp });
        }
    }
    v.sort_by(|a, b| natural(&a.name, &b.name).then_with(|| a.key.cmp(&b.key)));
    (v, read)
}

/// `key` (a lower-case path) is an item of one of `dirs`.
pub fn under(key: &str, dirs: &[String]) -> bool {
    dirs.iter().any(|d| {
        let d = d.trim_end_matches('\\').to_lowercase();
        key.len() > d.len() && key.starts_with(&d) && key[d.len()..].starts_with('\\')
    })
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

/// The last finished scan: (generation, items, folders read).
type Scanned = (u64, Vec<Item>, Vec<String>);
static SCANNED: Mutex<Option<Scanned>> = Mutex::new(None);

/// A scan's generation: one count for the whole run, not per desktop (a desktop closed and
/// opened again must not take the old one's last scan for its own).
pub fn next_scan() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Keep `new` unless a later scan is already waiting (an old desktop's slow scan landing late).
fn keep_newer(slot: &mut Option<Scanned>, new: Scanned) {
    if slot.as_ref().is_none_or(|s| s.0 < new.0) {
        *slot = Some(new);
    }
}

/// Read the folders on a short-lived thread; `notify` gets `msg` when done. false = no thread.
pub fn spawn_scan(gen: u64, dirs: Vec<String>, notify: HWND, msg: u32) -> bool {
    let target = notify.0 as isize;
    crate::system::spawn_com("aroot-desktop-scan", true, move || {
        let (items, read) = scan_read(&dirs);
        if let Ok(mut s) = SCANNED.lock() {
            keep_newer(&mut s, (gen, items, read));
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(target as *mut _)), msg, WPARAM(0), LPARAM(0));
        }
    })
    .is_ok()
}

pub fn take_scan() -> Option<Scanned> {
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
                    // [stop, folders...]. A folder whose watch can't be re-armed (a share gone
                    // offline, the folder deleted) leaves the set: its handle may stay signalled
                    // and would wake this thread every `SETTLE_MS`.
                    let mut all = vec![stop];
                    all.extend(owned.iter().map(|&h| HANDLE(h as *mut _)));
                    let rearm = |all: &mut Vec<HANDLE>, i: usize| {
                        if FindNextChangeNotification(all[i]).is_err() {
                            let _ = FindCloseChangeNotification(all.remove(i));
                        }
                    };
                    while all.len() > 1 {
                        let r = WaitForMultipleObjects(&all, false, INFINITE);
                        let i = r.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
                        if i == 0 || i >= all.len() {
                            break;
                        }
                        rearm(&mut all, i);
                        // Let the burst settle (re-arming whatever fired meanwhile).
                        if WaitForSingleObject(stop, SETTLE_MS) == WAIT_OBJECT_0 {
                            break;
                        }
                        for i in (1..all.len()).rev() {
                            if WaitForSingleObject(all[i], 0) == WAIT_OBJECT_0 {
                                rearm(&mut all, i);
                            }
                        }
                        let _ = PostMessageW(Some(HWND(target as *mut _)), msg, WPARAM(0), LPARAM(0));
                    }
                    // Nothing left to watch: wait for the end.
                    if all.len() == 1 {
                        WaitForSingleObject(stop, INFINITE);
                    }
                    for h in all.into_iter().skip(1) {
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

/// Get Info: the items' Properties (General page), in a helper process.
pub fn properties(paths: Vec<String>) {
    crate::system::properties::open(paths, None);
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
    let hidden = if file.to_lowercase().starts_with(&shown.to_lowercase()) { file.get(shown.len()..).unwrap_or("") } else { "" };
    let typed = typed.trim();
    // A shortcut without its extension opens nothing: it stays on, also under a name of
    // Windows' own ("Editor" for "Notepad.lnk").
    let link = file.rfind('.').map(|k| &file[k..]).filter(|e| e.eq_ignore_ascii_case(".lnk") || e.eq_ignore_ascii_case(".url"));
    let hidden = match link {
        Some(e) if typed.to_lowercase().ends_with(&e.to_lowercase()) => "",
        Some(e) => e,
        None => hidden,
    };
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
    fn only_items_of_folders_that_were_read_count() {
        let read = vec!["C:\\Users\\A\\Desktop".to_string(), "C:\\Users\\Public\\Desktop\\".to_string()];
        assert!(under("c:\\users\\a\\desktop\\notes.txt", &read));
        assert!(under("c:\\users\\public\\desktop\\app.lnk", &read));
        assert!(!under("c:\\users\\a\\desktop2\\notes.txt", &read));
        assert!(!under("\\\\nas\\desktop\\notes.txt", &read));
        assert!(!under("c:\\users\\a\\desktop", &read));
    }

    #[test]
    fn an_older_scan_never_replaces_a_newer_one() {
        let (a, b) = (next_scan(), next_scan());
        assert!(a < b);
        let mut slot = None;
        keep_newer(&mut slot, (a, Vec::new(), vec!["first".into()]));
        keep_newer(&mut slot, (b, Vec::new(), vec!["second".into()]));
        keep_newer(&mut slot, (a, Vec::new(), vec!["late".into()]));
        assert_eq!(slot.as_ref().map(|s| (s.0, s.2[0].as_str())), Some((b, "second")));
    }

    #[test]
    fn renaming_keeps_the_hidden_extension() {
        assert_eq!(renamed_path("C:\\D\\Notes.lnk", "Notes", "Ideas").as_deref(), Some("C:\\D\\Ideas.lnk"));
        assert_eq!(renamed_path("C:\\D\\a.txt", "a.txt", "b.md").as_deref(), Some("C:\\D\\b.md"));
        assert_eq!(renamed_path("C:\\D\\Folder", "Folder", "New").as_deref(), Some("C:\\D\\New"));
        // Shown under a name of Windows' own; its extension typed as well.
        assert_eq!(renamed_path("C:\\D\\Notepad.lnk", "Editor", "Notes").as_deref(), Some("C:\\D\\Notes.lnk"));
        assert_eq!(renamed_path("C:\\D\\Site.url", "Site", "Home.URL").as_deref(), Some("C:\\D\\Home.URL"));
        assert_eq!(renamed_path("C:\\D\\a.txt", "a", "x/y"), None);
        assert_eq!(renamed_path("C:\\D\\a.txt", "a", "   "), None);
        assert!(!valid_name("name."));
        assert!(valid_name("report v2"));
    }
}
