//! Windows integration: system controls, shell, flyouts, and process/window info.

pub mod about; // About This PC data: model, chip, graphics, memory, disk, serial, Windows version
pub mod controls; // audio, brightness, Wi-Fi, radios, battery, power mode, dark mode
pub mod btpair; // Control Center Bluetooth: nearby devices, pairing, forgetting
pub mod devices; // Control Center: Bluetooth devices, audio outputs, hotspot, Focus, artwork
pub mod display; // Control Center: Night Shift, display mode (Win+P), HDR, wireless displays
pub mod quick; // Spotlight's instant answers: calculator, units, developer helpers
pub mod search; // Spotlight sources: apps, System Settings, the Windows Search index, calculator
pub mod netlink; // which link reaches the internet: Ethernet, Wi-Fi or other (menu bar icon)
pub mod json; // small JSON reader (other apps' settings files, messages)
pub mod flyout;// moves Windows flyouts (Quick Settings, Notifications, Search) to the top
pub mod shell; // taskbar, autostart, power, EcoQoS
pub mod sysinfo; // window & process enumeration
pub mod tray; // tray host: notification area icons in the menu bar (ADR-009)
pub mod winmenu; // read-only mirror of the front window's Win32 menu bar
pub mod wlan; // Wi-Fi joins in aroot's own UI: profiles, hidden networks, Forget, Auto-Join, details

/// Run `f` on a new thread named `name` with COM set up for it: `sta` = a single-threaded
/// apartment (shell dialogs and file operations need one), else the multithreaded one (kept up
/// for the process, so a WinRT operation still in flight survives the thread). COM is torn down
/// again for the thread when `f` returns.
pub(crate) fn spawn_com<T: Send + 'static>(name: &str, sta: bool, f: impl FnOnce() -> T + Send + 'static) -> std::io::Result<std::thread::JoinHandle<T>> {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED};
    if !sta {
        controls::keep_mta();
    }
    std::thread::Builder::new().name(name.into()).spawn(move || {
        let mode = if sta { COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE } else { COINIT_MULTITHREADED };
        let com = unsafe { CoInitializeEx(None, mode) }.is_ok();
        let r = f();
        if com {
            unsafe { CoUninitialize() };
        }
        r
    })
}
