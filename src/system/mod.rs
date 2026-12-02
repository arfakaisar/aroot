//! Windows integration: system controls, shell, flyouts, and process/window info.

pub mod about; // About This PC data: model, chip, graphics, memory, disk, serial, Windows version
pub mod controls; // audio, brightness, Wi-Fi, radios, battery, power mode, dark mode
pub mod btpair; // Control Center Bluetooth: nearby devices, pairing, forgetting
pub mod devices; // Control Center: Bluetooth devices, audio outputs, hotspot, Focus, artwork
pub mod display; // Control Center: Night Shift, display mode (Win+P), HDR, wireless displays
pub mod quick; // Spotlight's instant answers: calculator, units, developer helpers
pub mod search; // Spotlight sources: apps, System Settings, the Windows Search index, calculator
pub mod flyout; // moves Windows flyouts (Quick Settings, Notifications, Search) to the top
pub mod shell; // taskbar, autostart, power, EcoQoS
pub mod sysinfo; // window & process enumeration
pub mod tray; // tray host: notification area icons in the menu bar (ADR-009)
pub mod winmenu; // read-only mirror of the front window's Win32 menu bar
pub mod wlan; // Wi-Fi joins in aroot's own UI: profiles, hidden networks, Forget, Auto-Join, details
