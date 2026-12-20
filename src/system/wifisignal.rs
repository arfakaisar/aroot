//! How strong the joined Wi-Fi is, for the arcs of the menu bar icon.
//!
//! Event-driven: while the bar shows and Wi-Fi is the link its icon stands for, one WLAN handle
//! listens to the driver's signal-quality notifications. They come often, so the callback (on a
//! WLAN service thread) only compares: the UI thread hears of it when the number of lit arcs
//! changes, and a dead band keeps a signal on the edge from flickering. A thread owns the handle
//! and sleeps on two events; game mode, full screen, a cable and quitting end it.
//!
//! Windows counts these notifications as Wi-Fi access (location consent). Aroot never asks for
//! it on its own: without consent nothing is registered and the icon keeps all its arcs.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;

use windows::core::*;
use windows::Security::Authorization::AppCapabilityAccess::{AppCapability, AppCapabilityAccessStatus};
use windows::Win32::Foundation::*;
use windows::Win32::NetworkManagement::WiFi::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::controls::Wlan;

/// Posted to the window given to `watch` when `arcs` changed.
pub const WM_APP_SIGNAL: u32 = WM_APP + 210;

/// Signal quality (0..=100) from which the second and the third arc light (the same steps as
/// the list in the Wi-Fi panel).
const STEPS: [u32; 2] = [34, 67];
/// An arc changes only once the quality is this far past its step.
const BAND: u32 = 5;

/// The arcs lit now (1..=3), 0 = not known.
static ARCS: AtomicU8 = AtomicU8::new(0);

/// The running watch: its stop and wake events, the window to tell and the adapter it reads.
struct Watch {
    stop: isize,
    wake: isize,
    to: isize,
    iface: Option<GUID>,
}

static WATCH: Mutex<Option<Watch>> = Mutex::new(None);

fn lock() -> std::sync::MutexGuard<'static, Option<Watch>> {
    WATCH.lock().unwrap_or_else(|e| e.into_inner())
}

/// The arcs to light for the joined network (3 while its strength isn't known).
pub fn arcs() -> u8 {
    match ARCS.load(Ordering::Relaxed) {
        0 => 3,
        n => n,
    }
}

/// The arcs for `quality`, coming from `now` lit arcs (0 = none known yet: the plain steps).
fn step(quality: u32, now: u8) -> u8 {
    if now == 0 {
        return 1 + STEPS.iter().filter(|&&s| quality >= s).count() as u8;
    }
    let mut n = now.clamp(1, 3);
    while n < 3 && quality >= STEPS[n as usize - 1] + BAND {
        n += 1;
    }
    while n > 1 && quality + BAND < STEPS[n as usize - 2] {
        n -= 1;
    }
    n
}

/// Signal quality of a received strength, as Windows maps it: -100 dBm = 0, -50 dBm = 100.
fn quality(rssi: i32) -> u32 {
    (2 * (rssi.clamp(-100, -50) + 100)) as u32
}

/// A new reading; the window hears of it only when the arcs change.
fn note(quality: u32, fresh: bool) {
    let now = ARCS.load(Ordering::Relaxed);
    let next = step(quality, if fresh { 0 } else { now });
    if next == now {
        return;
    }
    ARCS.store(next, Ordering::Relaxed);
    if let Some(w) = lock().as_ref() {
        unsafe {
            let _ = PostMessageW(Some(HWND(w.to as *mut _)), WM_APP_SIGNAL, WPARAM(0), LPARAM(0));
        }
    }
}

/// On a WLAN service thread: compare and leave.
unsafe extern "system" fn on_notify(d: *mut L2_NOTIFICATION_DATA, _ctx: *mut core::ffi::c_void) {
    let Some(d) = d.as_ref() else { return };
    if d.NotificationSource != WLAN_NOTIFICATION_SOURCE_MSM {
        return;
    }
    let code = d.NotificationCode as i32;
    if code == wlan_notification_msm_signal_quality_change.0 {
        if d.pData.is_null() || (d.dwDataSize as usize) < std::mem::size_of::<u32>() {
            return;
        }
        let ours = lock().as_ref().is_some_and(|w| w.iface == Some(d.InterfaceGuid));
        if ours {
            note((d.pData as *const u32).read_unaligned().min(100), false);
        }
    } else if code == wlan_notification_msm_connected.0 || code == wlan_notification_msm_roaming_end.0 {
        // Another network or access point: its strength is read afresh (not from in here).
        if let Some(w) = lock().as_ref() {
            let _ = SetEvent(HANDLE(w.wake as *mut _));
        }
    }
}

/// The user lets desktop apps use Wi-Fi details: registering asks nothing and fails for nothing.
fn allowed() -> bool {
    AppCapability::Create(h!("wiFiControl")).and_then(|c| c.CheckAccess()).is_ok_and(|s| s == AppCapabilityAccessStatus::Allowed)
}

/// The strength of the joined network now. (`current_connection` would also name it, which
/// counts as a use of the location; the received strength alone doesn't.)
fn rssi(w: &Wlan, iface: &GUID) -> Option<i32> {
    unsafe {
        let (mut size, mut data) = (0u32, std::ptr::null_mut());
        if WlanQueryInterface(w.0, iface, wlan_intf_opcode_rssi, None, &mut size, &mut data, None) != 0 || data.is_null() {
            return None;
        }
        let v = (size as usize >= std::mem::size_of::<i32>()).then(|| (data as *const i32).read_unaligned());
        WlanFreeMemory(data);
        // 0 = nothing joined.
        v.filter(|v| *v < 0)
    }
}

/// Follow the signal (`on`) and tell `to` with `WM_APP_SIGNAL`, or stop. Cheap to call again.
pub fn watch(on: bool, to: HWND) {
    let mut g = lock();
    if !on {
        // The thread sees it and closes the events itself.
        if let Some(w) = g.take() {
            unsafe {
                let _ = SetEvent(HANDLE(w.stop as *mut _));
            }
        }
        return;
    }
    if g.is_some() {
        return;
    }
    let (Ok(stop), Ok(wake)) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }, unsafe { CreateEventW(None, false, false, PCWSTR::null()) }) else { return };
    let (stop, wake) = (stop.0 as isize, wake.0 as isize);
    *g = Some(Watch { stop, wake, to: to.0 as isize, iface: None });
    drop(g);
    if std::thread::Builder::new().name("aroot-signal".into()).spawn(move || run(stop, wake)).is_err() {
        end(stop, wake);
    }
}

/// The watch `stop` belongs to is over: forget it (unless a newer one took its place) and close
/// its events. Under the lock, so no callback signals a closed handle.
fn end(stop: isize, wake: isize) {
    let mut g = lock();
    if g.as_ref().is_some_and(|w| w.stop == stop) {
        *g = None;
    }
    unsafe {
        let _ = CloseHandle(HANDLE(stop as *mut _));
        let _ = CloseHandle(HANDLE(wake as *mut _));
    }
}

fn run(stop: isize, wake: isize) {
    super::controls::keep_mta();
    // Closed (waiting for a callback under way) before the events go, never under the lock.
    let wlan = allowed().then(Wlan::open).flatten().filter(|w| unsafe { WlanRegisterNotification(w.0, WLAN_NOTIFICATION_SOURCE_MSM, true, Some(on_notify), None, None, None) } == 0);
    let Some(w) = wlan else {
        // No service, no consent: nothing to follow. Tried again when the link changes.
        end(stop, wake);
        return;
    };
    loop {
        let iface = w.iface();
        if let Some(cur) = lock().as_mut().filter(|c| c.stop == stop) {
            cur.iface = iface;
        }
        if let Some(v) = iface.and_then(|i| rssi(&w, &i)) {
            note(quality(v), true);
        }
        if unsafe { WaitForMultipleObjects(&[HANDLE(stop as *mut _), HANDLE(wake as *mut _)], false, INFINITE) }.0 != 1 {
            break;
        }
    }
    drop(w);
    end(stop, wake);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_steps_for_a_new_network() {
        assert_eq!([0, 33, 34, 66, 67, 100].map(|q| step(q, 0)), [1, 1, 2, 2, 3, 3]);
        assert_eq!([-120, -100, -75, -50, -20].map(quality), [0, 0, 50, 100, 100]);
    }

    /// Reads this PC's adapter (strength only, no network name): `--ignored`.
    #[test]
    #[ignore]
    fn strength_of_this_pc() {
        let w = Wlan::open().expect("WLAN service");
        let i = w.iface().expect("a Wi-Fi adapter");
        println!("{:?}", rssi(&w, &i).map(|v| (v, quality(v), step(quality(v), 0))));
    }

    #[test]
    fn dead_band_keeps_the_edge_still() {
        // Wavering around a step changes nothing, whichever side it came from.
        for q in 62..=71 {
            assert_eq!((step(q, 2), step(q, 3)), (2, 3), "quality {q}");
        }
        assert_eq!((step(72, 2), step(61, 3)), (3, 2));
        assert_eq!((step(39, 1), step(28, 2)), (2, 1));
        // A jump crosses both steps at once.
        assert_eq!((step(90, 1), step(5, 3)), (3, 1));
    }
}
