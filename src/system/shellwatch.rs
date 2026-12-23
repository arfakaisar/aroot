//! Changes the shell announces: something went into or out of the Recycle Bin, an icon changed,
//! an app was installed or updated. `SHChangeNotifyRegister` posts them as `WM_APP_SHELLWATCH`;
//! nothing is asked in between.

use windows::Win32::Foundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::WM_APP;

pub const WM_APP_SHELLWATCH: u32 = WM_APP + 440;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Change {
    /// In the Recycle Bin.
    Trash,
    /// An icon in the shell's icon cache (also the Recycle Bin's, when it fills or empties).
    Icon,
    /// What opens what: an app was installed, updated or removed.
    Apps,
}

const TRASH_EVENTS: u32 = SHCNE_CREATE.0 | SHCNE_DELETE.0 | SHCNE_MKDIR.0 | SHCNE_RMDIR.0 | SHCNE_RENAMEITEM.0 | SHCNE_RENAMEFOLDER.0 | SHCNE_UPDATEDIR.0 | SHCNE_UPDATEITEM.0;

/// The registrations; dropped = no more messages.
pub struct Watch {
    trash: u32,
    icons: u32,
}

impl Watch {
    pub fn start(hwnd: HWND) -> Watch {
        let register = |pidl: *mut ITEMIDLIST, events: u32| unsafe {
            let entry = SHChangeNotifyEntry { pidl, fRecursive: TRUE };
            SHChangeNotifyRegister(hwnd, SHCNRF_ShellLevel | SHCNRF_NewDelivery, events as i32, WM_APP_SHELLWATCH, 1, &entry)
        };
        let bin = unsafe { SHGetKnownFolderIDList(&FOLDERID_RecycleBinFolder, 0, None) };
        let trash = bin.map_or(0, |p| {
            let id = register(p, TRASH_EVENTS);
            unsafe { CoTaskMemFree(Some(p as *const _)) };
            id
        });
        // (No folder: the whole namespace. These two events name no place anyway.)
        Watch { trash, icons: register(std::ptr::null_mut(), SHCNE_UPDATEIMAGE.0 | SHCNE_ASSOCCHANGED.0) }
    }

    /// Windows says when the Recycle Bin changes.
    pub fn trash(&self) -> bool {
        self.trash != 0
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        for id in [self.trash, self.icons].into_iter().filter(|&id| id != 0) {
            unsafe {
                let _ = SHChangeNotifyDeregister(id);
            }
        }
    }
}

/// What a `WM_APP_SHELLWATCH` message says. To be called once for each: it frees the message's
/// memory.
pub fn change(wp: WPARAM, lp: LPARAM) -> Option<Change> {
    let mut event = 0i32;
    unsafe {
        let lock = SHChangeNotification_Lock(HANDLE(wp.0 as *mut _), lp.0 as u32, None, Some(&mut event));
        if lock.is_invalid() {
            return None;
        }
        let _ = SHChangeNotification_Unlock(lock);
    }
    kind(event as u32)
}

fn kind(event: u32) -> Option<Change> {
    // (The top bit only says that an interrupt caused it.)
    match event & !SHCNE_INTERRUPT.0 {
        e if e == SHCNE_ASSOCCHANGED.0 => Some(Change::Apps),
        e if e == SHCNE_UPDATEIMAGE.0 => Some(Change::Icon),
        e if e & TRASH_EVENTS != 0 => Some(Change::Trash),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_told_apart() {
        assert_eq!(kind(SHCNE_ASSOCCHANGED.0), Some(Change::Apps));
        assert_eq!(kind(SHCNE_UPDATEIMAGE.0), Some(Change::Icon));
        for e in [SHCNE_CREATE, SHCNE_DELETE, SHCNE_UPDATEDIR, SHCNE_RENAMEITEM] {
            assert_eq!(kind(e.0), Some(Change::Trash));
            assert_eq!(kind(e.0 | SHCNE_INTERRUPT.0), Some(Change::Trash));
        }
        assert_eq!(kind(SHCNE_FREESPACE.0), None);
        assert_eq!(kind(0), None);
    }
}
