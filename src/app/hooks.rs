//! System callbacks (out-of-context WinEvent hooks, network hint) and the flags they share
//! with the UI thread. They only post messages to the control window.

use super::*;

pub(super) static CTRL_HWND: AtomicIsize = AtomicIsize::new(0);

/// A WM_APP_BARCHECK is already queued.
pub(super) static FILL_PENDING: AtomicBool = AtomicBool::new(false);

/// A WM_APP_LOCATION is already queued (window drags fire hundreds of events per second).
pub(super) static LOC_PENDING: AtomicBool = AtomicBool::new(false);

/// The window in its move/size loop (MOVESIZESTART .. MOVESIZEEND), 0 = none: it can't be
/// minimized meanwhile, so the genie's capture view isn't re-placed on every step.
pub(super) static MOVING: AtomicIsize = AtomicIsize::new(0);

/// Game mode, for the hook callbacks: while it lasts they post nothing that only leads to work.
pub(super) static GAME: AtomicBool = AtomicBool::new(false);

/// A window was cloaked / uncloaked / minimized during game mode: rescan once it ends.
pub(super) static RESCAN_PENDING: AtomicBool = AtomicBool::new(false);

pub fn ctrl_hwnd() -> HWND {
    HWND(CTRL_HWND.load(Ordering::Relaxed) as *mut _)
}

/// A window is being dragged (its move/size loop). A window that died mid-drag never sends
/// MOVESIZEEND: it no longer counts.
pub(super) fn moving() -> bool {
    let h = MOVING.load(Ordering::Relaxed);
    if h == 0 {
        return false;
    }
    if unsafe { !IsWindow(Some(HWND(h as *mut _))).as_bool() } {
        MOVING.store(0, Ordering::Relaxed);
        return false;
    }
    true
}

/// An event after which a game window may no longer (or again) fill its display: hidden or closed,
/// minimized, away with or back on its virtual desktop. Events about its parts don't count.
fn watched_change(event: u32, object: i32, child: i32) -> bool {
    object == OBJID_WINDOW.0 && child == 0 && matches!(event, EVENT_OBJECT_HIDE | EVENT_OBJECT_CLOAKED | EVENT_OBJECT_UNCLOAKED | EVENT_SYSTEM_MINIMIZESTART)
}

/// Event time of the last minimize event (debug: how late the genie reacts).
pub(super) static MIN_EVENT_TICK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub(super) unsafe extern "system" fn win_event(_h: HWINEVENTHOOK, event: u32, _hwnd: HWND, id_object: i32, _child: i32, _thread: u32, _time: u32) {
    super::msgstats::event(match event {
        EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE => 0,
        EVENT_SYSTEM_FOREGROUND => 2,
        _ => 3,
    });
    // (Glass that holds its picture with nobody there: somebody may be back. Else one flag.)
    crate::ui::liquid::input_back();
    let ctrl = ctrl_hwnd();
    // Game mode: only what can end it (foreground, minimize) is posted; window list changes
    // are noted for one rescan afterwards. No flyouts, fill checks or desktop-switch reveals.
    let game = GAME.load(Ordering::Relaxed);
    // The game window that keeps game mode on, or the menu bar and Dock beside it, went away
    // behind another window (own fullscreen detection): nothing else looks then.
    if watched_change(event, id_object, _child) && crate::system::fullscreen::is_watched(_hwnd) {
        let _ = PostMessageW(Some(ctrl), WM_APP_FULLSCREEN, WPARAM(0), LPARAM(0));
    }
    if event == EVENT_OBJECT_SHOW || event == EVENT_OBJECT_HIDE {
        if game {
            return;
        }
        if id_object == OBJID_WINDOW.0 && _child == 0 && !_hwnd.is_invalid() {
            // SHOW fires for every child control system-wide: only top-level windows (flyouts)
            // and children of the desktop (a live wallpaper) concern us.
            let parent = GetAncestor(_hwnd, GA_PARENT);
            let top = parent == GetDesktopWindow();
            if event == EVENT_OBJECT_SHOW && (top || crate::ui::lens::desktop_child(_hwnd)) {
                let _ = PostMessageW(Some(ctrl), WM_APP_FLYOUT, WPARAM(0), LPARAM(_hwnd.0 as isize));
            }
            if !top {
                return;
            }
            // Traffic light plates (ADR-024): a top-level window came or went (coalesced).
            if !PLATES_PENDING.swap(true, Ordering::Relaxed) && PostMessageW(Some(ctrl), WM_APP_PLATES, WPARAM(0), LPARAM(0)).is_err() {
                PLATES_PENDING.store(false, Ordering::Relaxed);
            }
            // Desktop switch: Windows' switcher covers every window of ours while the desktops
            // slide (it is created already visible; its HIDE often never comes).
            if sysinfo::is_desktop_switcher(_hwnd) {
                let on = event == EVENT_OBJECT_SHOW;
                let _ = PostMessageW(Some(ctrl), WM_APP_VDSWITCH, WPARAM(on as usize), LPARAM(_hwnd.0 as isize));
                return;
            }
            // Unibody bar: only big top-level windows that reach the bar (not tooltips, menus).
            let mut r = RECT::default();
            if GetWindowRect(_hwnd, &mut r).is_ok() && r.bottom - r.top > 200 && r.right - r.left > 200 && crate::ui::bar::reaches_bar(&r) {
                // A failed post (full queue) must not leave the flag set forever.
                if !FILL_PENDING.swap(true, Ordering::Relaxed) && PostMessageW(Some(ctrl), WM_APP_BARCHECK, WPARAM(0), LPARAM(0)).is_err() {
                    FILL_PENDING.store(false, Ordering::Relaxed);
                }
            }
        }
        return;
    }
    if event == EVENT_SYSTEM_MOVESIZESTART {
        // The dragged window itself (top level): a drag whose window dies never ends.
        if !game && !_hwnd.is_invalid() {
            let root = GetAncestor(_hwnd, GA_ROOT);
            let root = if root.is_invalid() { _hwnd } else { root };
            MOVING.store(root.0 as isize, Ordering::Relaxed);
            // The window may be dragged under the glass: follow at full rate from the start.
            crate::ui::liquid::hurry(root);
        }
        return;
    }
    if event == EVENT_SYSTEM_MOVESIZEEND {
        MOVING.store(0, Ordering::Relaxed);
        if !game && id_object == OBJID_WINDOW.0 && !_hwnd.is_invalid() {
            let _ = PostMessageW(Some(ctrl), WM_APP_MOVESIZE, WPARAM(0), LPARAM(_hwnd.0 as isize));
        }
        return;
    }
    if event == EVENT_SYSTEM_MINIMIZESTART || event == EVENT_SYSTEM_MINIMIZEEND {
        let start = (event == EVENT_SYSTEM_MINIMIZESTART) as usize;
        MIN_EVENT_TICK.store(_time, Ordering::Relaxed);
        if start == 1 && !game {
            // Cover the spot the window just left right now, before any message hop.
            crate::ui::genie::reveal_prepared(_hwnd);
        }
        let _ = PostMessageW(Some(ctrl), WM_APP_MINIMIZE, WPARAM(start), LPARAM(_hwnd.0 as isize));
        if game {
            RESCAN_PENDING.store(true, Ordering::Relaxed);
        } else {
            let _ = PostMessageW(Some(ctrl), WM_APP_RESCAN, WPARAM(0), LPARAM(0));
        }
        return;
    }
    if event == EVENT_SYSTEM_FOREGROUND {
        if !game {
            crate::ui::liquid::hurry(_hwnd);
        }
        let _ = PostMessageW(Some(ctrl), WM_APP_FOREGROUND, WPARAM(0), LPARAM(0));
    } else if id_object == OBJID_WINDOW.0 && game {
        RESCAN_PENDING.store(true, Ordering::Relaxed);
    } else if id_object == OBJID_WINDOW.0 {
        let _ = PostMessageW(Some(ctrl), WM_APP_RESCAN, WPARAM(0), LPARAM(0));
        if event == EVENT_OBJECT_UNCLOAKED {
            // Windows flyouts (Quick Settings etc.) appear by being uncloaked.
            let _ = PostMessageW(Some(ctrl), WM_APP_FLYOUT, WPARAM(0), LPARAM(_hwnd.0 as isize));
        }
    }
}

/// LOCATIONCHANGE of the foreground process (hooked per process, out-of-context).
/// Top-level windows only; coalesced so a window drag queues at most one message.
pub(super) unsafe extern "system" fn loc_event(_h: HWINEVENTHOOK, _event: u32, hwnd: HWND, id_object: i32, child: i32, _thread: u32, _time: u32) {
    super::msgstats::event(1);
    if id_object != OBJID_WINDOW.0 || child != 0 || hwnd.is_invalid() {
        return;
    }
    if GetAncestor(hwnd, GA_PARENT) != GetDesktopWindow() {
        return;
    }
    // Hidden helper windows of the front app move too: they change nothing on screen.
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return;
    }
    if !LOC_PENDING.swap(true, Ordering::Relaxed) && PostMessageW(Some(ctrl_hwnd()), WM_APP_LOCATION, WPARAM(0), LPARAM(0)).is_err() {
        LOC_PENDING.store(false, Ordering::Relaxed);
    }
}

/// A WM_APP_PLATES is already queued.
pub(super) static PLATES_PENDING: AtomicBool = AtomicBool::new(false);

/// A WM_APP_NETIF is already queued or its settle timer runs (cleared when the link is read).
pub(super) static NETIF_PENDING: AtomicBool = AtomicBool::new(false);

/// Network changes come in bursts (a cable plugged in: up, address, route): one read after.
fn netif_changed() {
    if !NETIF_PENDING.swap(true, Ordering::Relaxed) && unsafe { PostMessageW(Some(ctrl_hwnd()), WM_APP_NETIF, WPARAM(0), LPARAM(0)) }.is_err() {
        NETIF_PENDING.store(false, Ordering::Relaxed);
    }
}

pub(super) unsafe extern "system" fn netif_cb(_ctx: *const core::ffi::c_void, _row: *const MIB_IPINTERFACE_ROW, _kind: MIB_NOTIFICATION_TYPE) {
    netif_changed();
}

/// A route came or went (the default route leaves with a pulled cable or a dropped Wi-Fi link).
/// Parameter changes are skipped: router advertisements refresh lifetimes all day long.
pub(super) unsafe extern "system" fn route_cb(_ctx: *const core::ffi::c_void, _row: *const MIB_IPFORWARD_ROW2, kind: MIB_NOTIFICATION_TYPE) {
    if kind == MibAddInstance || kind == MibDeleteInstance {
        netif_changed();
    }
}

/// An address came or went (DHCP lease on a new network, addresses dropped with the link).
pub(super) unsafe extern "system" fn addr_cb(_ctx: *const core::ffi::c_void, _row: *const MIB_UNICASTIPADDRESS_ROW, kind: MIB_NOTIFICATION_TYPE) {
    if kind == MibAddInstance || kind == MibDeleteInstance {
        netif_changed();
    }
}

/// The level itself is read on the UI thread (`update_link`), together with the route.
pub(super) unsafe extern "system" fn net_cb(_ctx: *const core::ffi::c_void, _hint: NL_NETWORK_CONNECTIVITY_HINT) {
    let _ = PostMessageW(Some(ctrl_hwnd()), WM_APP_NET, WPARAM(0), LPARAM(0));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_can_end_a_game_behind_another_window() {
        for e in [EVENT_OBJECT_HIDE, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_MINIMIZESTART] {
            assert!(watched_change(e, OBJID_WINDOW.0, 0));
            assert!(!watched_change(e, OBJID_CARET.0, 0), "a part of the window");
            assert!(!watched_change(e, OBJID_WINDOW.0, 3));
        }
        // These have a look of their own.
        for e in [EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MOVESIZEEND] {
            assert!(!watched_change(e, OBJID_WINDOW.0, 0));
        }
    }
}
