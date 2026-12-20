---
tags: [architecture, windows-api]
---
# System Controls

`src/system/controls.rs` — all official APIs, called only while a panel is open or on user input.

| Control | API | Notes |
|---|---|---|
| Volume / mute | Core Audio `IAudioEndpointVolume` (default render endpoint) | setting volume > 0 un-mutes |
| Brightness | WMI `ROOT\WMI`: `WmiMonitorBrightness`, `WmiMonitorBrightnessMethods.WmiSetBrightness` | laptop panels only; path + in-params cached in `Brightness::connect()` |
| Brightness changed elsewhere | WMI event `WmiMonitorBrightnessEvent` through an async sink (`WmiEvents`, `brightness_watch`) | only while Control Center or System Settings > Displays is open; cancelled when the last of them closes (also by game mode); no thread of ours waits and nothing polls. Our own sets come back as events too: during a set and 600 ms after it an event only leads to one re-read |
| Wi-Fi list / connect | WLAN API: `WlanEnumInterfaces`, `WlanScan`, `WlanGetAvailableNetworkList`, `WlanConnect` (profile mode) | connect needs an existing profile, otherwise opens `ms-availablenetworks:` |
| Wi-Fi / Bluetooth radio | `Windows.Devices.Radios` (`.join()` on the async ops) | on failure the reason is worked out (`system/radio.rs`) and shown in place, see [[Status Panels]]; airplane mode comes from an undocumented value, [[ADR-033 Reading the airplane mode value]] |
| Battery | `GetSystemPowerStatus` | `battery_read` tells "no battery" from a failed read |
| Power mode | `powrprof` `PowerGetEffectiveOverlayScheme` / `PowerSetActiveOverlayScheme` (loaded dynamically) | Efficiency `961cc777-…`, Balanced = zero GUID, Performance `ded574b5-…` |
| Dark mode | `HKCU\…\Themes\Personalize` `AppsUseLightTheme` + `SystemUsesLightTheme`, then `WM_SETTINGCHANGE "ImmersiveColorSet"` broadcast on a separate thread | |

Cargo features needed beyond the basics: `Win32_System_Ole` + `Win32_System_Variant` (VARIANT for WMI),
`Devices_Radios`, `Win32_NetworkManagement_WiFi`, `Win32_Media_Audio(_Endpoints)`, `Win32_System_Wmi`.

> [!warning] Not yet verified on hardware
> Radio toggling, Wi-Fi connect, dark-mode toggle and power-mode switching were not exercised during development
> (to avoid cutting the connection). See [[Testing Checklist]].
