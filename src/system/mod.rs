//! Windows integration: system controls, shell, flyouts, and process/window info.

pub mod about; // About This PC data: model, chip, graphics, memory, disk, serial, Windows version
pub mod apptitle; // Native title bars: other apps' own switch for the system title bar, with exact backup
pub mod backup; // what the backup files share: registry values as JSON, read and saved safely
#[cfg(test)]
mod backup_fixtures;
pub mod admin; // the padlock: one fixed, validated operation run elevated (`aroot --admin`), and its launcher
pub mod controls; // audio, brightness, Wi-Fi, radios, battery, power mode, dark mode
pub mod btbattery; // battery levels of connected Bluetooth devices (device properties, event-driven)
pub mod btpair; // Control Center Bluetooth: nearby devices, pairing, forgetting
pub mod devices; // Control Center: Bluetooth devices, audio outputs, hotspot, Focus, artwork
pub mod media; // Now Playing: which media session is shown, its position, commands, the players to choose from
pub mod mixer; // Control Center Sound: apps' volumes on the default output, the microphone's mute
pub mod display; // Control Center: Night Shift, display mode (Win+P), HDR, wireless displays
pub mod properties; // Get Info: Windows' Properties sheet in a short-lived helper process (ADR-030)
pub mod radio; // why Windows refused to switch Wi-Fi or Bluetooth, in words
pub mod pick; // choosing a note: Windows' Open dialog in a short-lived helper process
pub mod quick; // Spotlight's instant answers: calculator, units, developer helpers
pub mod reg; // registry values: one reader (missing is not an error), one writer
pub mod search; // Spotlight sources: apps, System Settings, the Windows Search index, calculator
pub mod netlink; // which link reaches the internet: Ethernet, Wi-Fi or other (menu bar icon)
pub mod perf; // game stats panel numbers (ADR-026): CPU/GPU load and temperature, FPS from ETW presents
pub mod prefs; // System Settings: keyboard/mouse/motion/screen saver (SPI), time zone, drives, adapters, displays, touchpad, security
pub mod locale; // day and month names in Windows' display language (clock, calendar)
pub mod jumplist; // an app's recent documents for its Dock menu (IApplicationDocumentLists)
pub mod look; // macOS look for Windows (ADR-020): light/dark, accent, our pointers and wallpaper, Restore
pub mod json; // small JSON reader (other apps' settings files, messages)
pub mod http; // one bounded HTTPS GET through WinHTTP (ADR-034)
pub mod inputlang; // keyboard layouts: the installed ones, the front app's, switching it (menu bar input menu)
pub mod inuse; // which apps use the camera, microphone or location now (menu bar privacy indicator)
pub mod guard; // gives the taskbar back when Aroot dies without doing it (ADR-030): `aroot --guard <pid>`
pub mod identity; // package identity for aroot.exe (sparse package, ADR-023): register, remove, status
pub mod fullscreen; // own fullscreen detection (both shell modes): does a window fill its monitor
pub mod flyout;// moves Windows flyouts (Quick Settings, Notifications, Search) to the top
pub mod shell; // taskbar, autostart, power, EcoQoS
pub mod shellwatch; // the shell's own notices: Recycle Bin, icons, installed apps (the Dock's icons follow)
pub mod solo; // one display alone while a game runs (ADR-051): the others off, and back as they were
pub mod spaces; // virtual desktops for Mission Control (ADR-035): the list, its changes, Windows' shortcuts
pub mod sysinfo; // window & process enumeration
pub mod toast_wire; // what Aroot and its notification helper (aroot-notify.exe) send each other
pub mod toasts; // notification takeover (ADR-023): every app's toasts as Aroot banners, Windows' banners off
pub mod update; // "Check for Updates" (ADR-031): asks GitHub for the latest release, only after a click
pub mod users; // System Settings › Users & Groups: local accounts, administrators (read only)
pub mod vpn; // System Settings › VPN: RAS phonebook entries, status, Connect / Disconnect
pub mod taskband; // badges and progress apps send the taskbar, for the Dock (ADR-027)
pub mod appbar; // reserved screen space, asked for on a thread of its own (ADR-038)
pub mod health; // our own threads, handles, GDI and USER objects: a log line when they grew
pub mod topology; // the displays as they are now, each with an id that outlives a restart (ADR-038)
pub mod tray; // tray host: notification area icons in the menu bar (ADR-009)
pub mod tune; // "Optimize Windows" (ADR-023): reversible registry tweaks with exact backup, `--tune`
pub mod wifisignal; // how strong the joined Wi-Fi is (menu bar icon arcs)
pub mod weather; // the Weather widgets' forecasts (Open-Meteo, opt-in: ADR-034)
pub mod winmenu; // read-only mirror of the front window's Win32 menu bar
pub mod winstyle; // Window style (ADR-021): DWM corners, title bars, border, backdrop of other apps' windows
pub mod zones; // world clock: cities and their time from Windows' time zones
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

type SerialJob = Box<dyn FnOnce() + Send>;

/// Jobs that must not overlap and must run in the order they were asked for (a switch turned on
/// and off again quickly), off the UI thread. A thread runs while jobs wait and ends with the
/// last one; nothing stays up between them.
pub(crate) struct Serial {
    name: &'static str,
    sta: bool,
    /// The jobs waiting, and whether a thread is running them.
    q: std::sync::Mutex<(std::collections::VecDeque<SerialJob>, bool)>,
}

impl Serial {
    pub(crate) const fn new(name: &'static str, sta: bool) -> Serial {
        Serial { name, sta, q: std::sync::Mutex::new((std::collections::VecDeque::new(), false)) }
    }

    pub(crate) fn run(&'static self, job: impl FnOnce() + Send + 'static) {
        {
            let mut q = self.q.lock().unwrap_or_else(|e| e.into_inner());
            q.0.push_back(Box::new(job));
            if q.1 {
                return;
            }
            q.1 = true;
        }
        let started = spawn_com(self.name, self.sta, move || loop {
            let next = {
                let mut q = self.q.lock().unwrap_or_else(|e| e.into_inner());
                let j = q.0.pop_front();
                if j.is_none() {
                    q.1 = false;
                }
                j
            };
            match next {
                Some(j) => j(),
                None => break,
            }
        });
        if started.is_err() {
            crate::util::log(&format!("could not start worker {}", self.name));
            let mut q = self.q.lock().unwrap_or_else(|e| e.into_inner());
            q.0.clear();
            q.1 = false;
        }
    }
}
