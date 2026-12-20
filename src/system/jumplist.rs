//! An app's recent documents for its Dock menu (the Windows Jump List, HIG Dock menus), through
//! the documented `IApplicationDocumentLists`.
//!
//! Read only when a Dock menu is about to open, on a worker thread: the menu waits for it for a
//! moment at most and opens without them if Windows is slow. Nothing is kept or watched. Windows'
//! own switch ("Show recently opened items in … Jump Lists") empties these lists too.

use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::Common::IObjectArray;
use windows::Win32::UI::Shell::*;

use crate::system::sysinfo;

/// HIG Dock menus: a few, not a history.
pub const MAX: usize = 5;
/// The menu opens without them after this long (counted from the button press, which already
/// takes most of it).
const CAP: Duration = Duration::from_millis(150);
/// A list asked for longer ago than this is asked for again (the button went up elsewhere, and
/// the menu opens much later).
const FRESH: Duration = Duration::from_secs(3);

/// One recent document.
#[derive(Clone, Debug, PartialEq)]
pub struct Doc {
    pub name: String,
    pub path: String,
    /// A link the app put in the list itself: opened as it is, with these arguments.
    pub args: Option<String>,
}

/// Who to ask for: what the worker needs to find the app's id.
#[derive(Clone, Default)]
pub struct App {
    /// The id the Dock already knows (Store apps, web apps).
    pub aumid: Option<String>,
    /// The shortcut it is pinned by.
    pub lnk: Option<String>,
    pub exe: Option<String>,
    /// One of its windows (never a protected app's or a game's).
    pub window: Option<isize>,
}

/// A list on its way.
pub struct Pending {
    /// The dock item it is for.
    key: String,
    since: Instant,
    rx: Receiver<Vec<Doc>>,
}

/// Start reading the list for dock item `key`.
pub fn start(key: &str, app: App) -> Option<Pending> {
    let (tx, rx) = channel();
    crate::system::spawn_com("aroot-recents", true, move || {
        let _ = tx.send(read(&app));
    })
    .ok()?;
    Some(Pending { key: key.to_string(), since: Instant::now(), rx })
}

impl Pending {
    /// Still the list for dock item `key` as it is now.
    pub fn is_for(&self, key: &str) -> bool {
        self.key == key && self.since.elapsed() < FRESH
    }

    /// The list, if it comes in time.
    pub fn take(self) -> Vec<Doc> {
        self.rx.recv_timeout(CAP.saturating_sub(self.since.elapsed())).unwrap_or_default()
    }
}

fn read(app: &App) -> Vec<Doc> {
    let mut ids: Vec<String> = Vec::new();
    let mut add = |id: Option<String>| ids.extend(id.filter(|i| !i.is_empty()));
    add(app.aumid.clone());
    add(app.window.and_then(|h| sysinfo::window_aumid(HWND(h as *mut _))));
    add(app.lnk.as_deref().and_then(sysinfo::lnk_aumid));
    if let Some(exe) = &app.exe {
        add(Some(derived_id(exe, &known_folders())));
    }
    for (i, id) in ids.iter().enumerate() {
        if ids[..i].contains(id) {
            continue;
        }
        for kind in [ADLT_RECENT, ADLT_FREQUENT] {
            let docs = unsafe { list(id, kind) }.unwrap_or_default();
            if !docs.is_empty() {
                return tell_apart(docs);
            }
        }
    }
    Vec::new()
}

unsafe fn list(id: &str, kind: APPDOCLISTTYPE) -> Option<Vec<Doc>> {
    let lists: IApplicationDocumentLists = CoCreateInstance(&ApplicationDocumentLists, None, CLSCTX_INPROC_SERVER).ok()?;
    lists.SetAppID(&HSTRING::from(id)).ok()?;
    let a: IObjectArray = lists.GetList(kind, MAX as u32).ok()?;
    let n = a.GetCount().ok()?.min(MAX as u32);
    Some((0..n).filter_map(|i| a.GetAt::<IShellItem>(i).ok().and_then(|it| item(&it)).or_else(|| a.GetAt::<IShellLinkW>(i).ok().and_then(|l| link(&l)))).collect())
}

unsafe fn item(it: &IShellItem) -> Option<Doc> {
    let text = |k: SIGDN| {
        let p = it.GetDisplayName(k).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.is_empty())
    };
    let path = text(SIGDN_FILESYSPATH).or_else(|| text(SIGDN_DESKTOPABSOLUTEPARSING))?;
    Some(Doc { name: text(SIGDN_NORMALDISPLAY)?, path, args: None })
}

unsafe fn link(l: &IShellLinkW) -> Option<Doc> {
    let mut buf = [0u16; 1024];
    l.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
    let path = crate::util::from_wide(&buf);
    let mut args = [0u16; 1024];
    let args = l.GetArguments(&mut args).map(|_| crate::util::from_wide(&args)).unwrap_or_default();
    let mut title = [0u16; 260];
    let name = l.GetDescription(&mut title).map(|_| crate::util::from_wide(&title)).unwrap_or_default();
    let name = if name.trim().is_empty() { sysinfo::file_stem(&path) } else { name };
    (!path.is_empty() && !name.is_empty()).then_some(Doc { name, path, args: Some(args) })
}

/// Two documents of the same name get their folder's name behind it.
fn tell_apart(mut docs: Vec<Doc>) -> Vec<Doc> {
    let names: Vec<String> = docs.iter().map(|d| d.name.to_lowercase()).collect();
    for (i, d) in docs.iter_mut().enumerate() {
        if names.iter().filter(|n| **n == names[i]).count() > 1 {
            if let Some(dir) = std::path::Path::new(&d.path).parent().and_then(|p| p.file_name()) {
                d.name = format!("{} — {}", d.name, dir.to_string_lossy());
            }
        }
    }
    docs
}

/// The folders Windows writes as their GUID in the id of an app that sets none, most specific
/// first.
fn known_folders() -> Vec<(GUID, String)> {
    [FOLDERID_SystemX86, FOLDERID_System, FOLDERID_Windows, FOLDERID_ProgramFilesX86, FOLDERID_ProgramFilesX64]
        .into_iter()
        .filter_map(|id| unsafe {
            let p = SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None).ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const _));
            s.map(|s| (id, s))
        })
        .collect()
}

/// The id Windows gives an app that sets none itself: its exe path, a known folder at its start
/// as that folder's GUID (what the Apps folder lists it by).
fn derived_id(exe: &str, folders: &[(GUID, String)]) -> String {
    for (id, dir) in folders {
        if let Some(rest) = exe.get(dir.len()..).filter(|r| r.starts_with('\\') && exe[..dir.len()].eq_ignore_ascii_case(dir)) {
            return format!("{{{id:?}}}{rest}");
        }
    }
    exe.to_string()
}

/// Open `d` with the app whose list it was in (`exe`, or a Store app's id), else with the
/// program Windows has for it. Off the UI thread.
pub fn open(d: Doc, exe: Option<String>, aumid: Option<String>) {
    if let Some(args) = &d.args {
        return crate::system::shell::open_async(&d.path, (!args.is_empty()).then_some(args.as_str()));
    }
    // An updater starts the real app: it would not pass the document on.
    if let Some(exe) = exe.filter(|e| !e.to_lowercase().ends_with("\\update.exe")) {
        return crate::system::shell::open_async(&exe, Some(&format!("\"{}\"", d.path)));
    }
    let Some(id) = aumid.filter(|a| a.contains('!')) else { return crate::system::shell::open_async(&d.path, None) };
    let started = crate::system::spawn_com("aroot-open", true, move || {
        if let Err(e) = unsafe { activate(&id, &d.path) } {
            crate::util::log(&format!("recent document: {e}; opening it with Windows' program for it"));
            crate::system::shell::open_async(&d.path, None);
        }
    });
    if let Err(e) = started {
        crate::util::log(&format!("cannot start a thread to open a document ({e})"));
    }
}

unsafe fn activate(aumid: &str, path: &str) -> Result<()> {
    use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
    let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
    let items: IShellItemArray = SHCreateShellItemArrayFromShellItem(&item)?;
    let mgr: IApplicationActivationManager = CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)?;
    let _ = AllowSetForegroundWindow(ASFW_ANY);
    mgr.ActivateForFile(&HSTRING::from(aumid), &items, None)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_list_is_asked_for_again() {
        let p = |age: Duration| Pending { key: "a".into(), since: Instant::now().checked_sub(age).unwrap(), rx: channel().1 };
        assert!(p(Duration::ZERO).is_for("a") && !p(Duration::ZERO).is_for("b"));
        assert!(!p(FRESH).is_for("a"));
    }

    #[test]
    fn ids_of_apps_that_set_none() {
        let f = [(FOLDERID_System, r"C:\Windows\System32".to_string()), (FOLDERID_Windows, r"C:\Windows".to_string())];
        assert_eq!(derived_id(r"c:\windows\system32\mspaint.exe", &f), r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\mspaint.exe");
        assert_eq!(derived_id(r"C:\Windows\regedit.exe", &f), r"{F38BF404-1D43-42F2-9305-67DE0B28FC23}\regedit.exe");
        // Only whole folder names count; anything else is the path itself.
        assert_eq!(derived_id(r"C:\Windows2\é.exe", &f), r"C:\Windows2\é.exe");
        assert_eq!(derived_id(r"D:\é", &f), r"D:\é");
    }

    #[test]
    fn same_names_get_their_folder() {
        let d = |name: &str, path: &str| Doc { name: name.into(), path: path.into(), args: None };
        let v = tell_apart(vec![d("a.txt", r"C:\one\a.txt"), d("b.txt", r"C:\one\b.txt"), d("A.txt", r"C:\two\A.txt")]);
        assert_eq!(v.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["a.txt — one", "b.txt", "A.txt — two"]);
    }

    #[test]
    fn a_slow_list_does_not_hold_the_menu() {
        let (tx, rx) = channel();
        let t = Instant::now();
        assert!(Pending { key: String::new(), since: t, rx }.take().is_empty());
        assert!(t.elapsed() < CAP * 4);
        drop(tx);
    }
}
