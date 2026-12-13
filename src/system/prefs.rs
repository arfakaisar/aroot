//! System Settings' own reads and writes of per-user Windows values, all through documented APIs
//! and never polled: read when a pane opens (or after a change), written once per change.
//!
//!  - Keyboard repeat, pointer speed, primary button, wheel lines, animation effects, screen
//!    saver: `SystemParametersInfoW` (`SPI_*`, the same values the Control Panel writes), saved to
//!    the user profile and broadcast on a short-lived thread so a hung window elsewhere never
//!    blocks the UI.
//!  - Time zone (registry, read only), fixed drives (`GetDiskFreeSpaceExW`), network adapters
//!    (`GetAdaptersAddresses`), displays (`EnumDisplaySettingsW`), a precision touchpad (Raw Input
//!    device list), apps with notification settings (HKCU, read only), Windows Security health
//!    (`WscGetSecurityProviderHealth`, wscapi.dll, read only).
//!
//! Nothing here opens another process or needs elevation.

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::from_wide;

/// Input, motion and screen saver values (`SPI_GET*`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Input {
    /// Delay until repeat: 0 (short, 250 ms) ..= 3 (long, 1 s).
    pub key_delay: u32,
    /// Key repeat rate: 0 (slow, ~2.5/s) ..= 31 (fast, ~30/s).
    pub key_speed: u32,
    /// Pointer speed: 1 ..= 20 (10 = Windows' default).
    pub mouse_speed: u32,
    /// The right button is the primary one.
    pub swap: bool,
    /// Lines per wheel notch (u32::MAX = a screen at a time).
    pub wheel: u32,
    /// Windows' animation effects (`SPI_GETCLIENTAREAANIMATION`).
    pub animations: bool,
    /// A contrast theme is on.
    pub high_contrast: bool,
    /// Screen saver timeout (seconds) and whether it is on.
    pub ss_timeout: u32,
    pub ss_active: bool,
    /// Transparency effects (HKCU Personalize, read only).
    pub transparency: bool,
}

impl Default for Input {
    fn default() -> Input {
        Input { key_delay: 1, key_speed: 31, mouse_speed: 10, swap: false, wheel: 3, animations: true, high_contrast: false, ss_timeout: 0, ss_active: false, transparency: true }
    }
}

fn spi_u32(action: SYSTEM_PARAMETERS_INFO_ACTION) -> Option<u32> {
    let mut v = 0u32;
    unsafe { SystemParametersInfoW(action, 0, Some(&mut v as *mut u32 as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) }.ok()?;
    Some(v)
}

/// The values as Windows has them now (a handful of `SPI_GET*` calls: microseconds).
pub fn read() -> Input {
    let d = Input::default();
    let hc = unsafe {
        let mut h = windows::Win32::UI::Accessibility::HIGHCONTRASTW { cbSize: std::mem::size_of::<windows::Win32::UI::Accessibility::HIGHCONTRASTW>() as u32, ..Default::default() };
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, h.cbSize, Some(&mut h as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_ok() && h.dwFlags.0 & windows::Win32::UI::Accessibility::HCF_HIGHCONTRASTON.0 != 0
    };
    Input {
        key_delay: spi_u32(SPI_GETKEYBOARDDELAY).unwrap_or(d.key_delay).min(3),
        key_speed: spi_u32(SPI_GETKEYBOARDSPEED).unwrap_or(d.key_speed).min(31),
        mouse_speed: spi_u32(SPI_GETMOUSESPEED).unwrap_or(d.mouse_speed).clamp(1, 20),
        swap: unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0,
        wheel: spi_u32(SPI_GETWHEELSCROLLLINES).unwrap_or(d.wheel),
        animations: spi_u32(SPI_GETCLIENTAREAANIMATION).map(|v| v != 0).unwrap_or(true),
        high_contrast: hc,
        ss_timeout: spi_u32(SPI_GETSCREENSAVETIMEOUT).unwrap_or(0),
        ss_active: spi_u32(SPI_GETSCREENSAVEACTIVE).map(|v| v != 0).unwrap_or(false),
        transparency: reg_dword(HKEY_CURRENT_USER, w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"), w!("EnableTransparency")).is_none_or(|v| v != 0),
    }
}

/// One change to write.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pref {
    KeyDelay(u32),
    KeySpeed(u32),
    MouseSpeed(u32),
    Swap(bool),
    Wheel(u32),
    Animations(bool),
    /// Screen saver after this many seconds; 0 = never.
    ScreenSaver(u32),
}

/// Write one value to the user profile and tell the other windows, on a short-lived thread
/// (`SPIF_SENDCHANGE` broadcasts and waits on every top-level window).
pub fn set(p: Pref) {
    let job = move || unsafe {
        let save = SPIF_UPDATEINIFILE | SPIF_SENDCHANGE;
        let r = match p {
            Pref::KeyDelay(v) => SystemParametersInfoW(SPI_SETKEYBOARDDELAY, v.min(3), None, save),
            Pref::KeySpeed(v) => SystemParametersInfoW(SPI_SETKEYBOARDSPEED, v.min(31), None, save),
            // pvParam carries the value itself (documented).
            Pref::MouseSpeed(v) => SystemParametersInfoW(SPI_SETMOUSESPEED, 0, Some(v.clamp(1, 20) as usize as *mut _), save),
            Pref::Swap(on) => SystemParametersInfoW(SPI_SETMOUSEBUTTONSWAP, on as u32, None, save),
            Pref::Wheel(v) => SystemParametersInfoW(SPI_SETWHEELSCROLLLINES, v, None, save),
            Pref::Animations(on) => SystemParametersInfoW(SPI_SETCLIENTAREAANIMATION, 0, Some(on as usize as *mut _), save),
            Pref::ScreenSaver(secs) => {
                let a = SystemParametersInfoW(SPI_SETSCREENSAVEACTIVE, (secs > 0) as u32, None, save);
                if secs > 0 {
                    SystemParametersInfoW(SPI_SETSCREENSAVETIMEOUT, secs, None, save)
                } else {
                    a
                }
            }
        };
        if let Err(e) = r {
            crate::util::log(&format!("settings: {p:?} not written: {e}"));
        }
    };
    if std::thread::Builder::new().name("aroot-pref".into()).spawn(job).is_err() {
        crate::util::log("settings: no thread to write a preference");
    }
}

// ---------------------------------------------------------------- registry

fn reg_dword(root: HKEY, sub: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut v = 0u32;
    let mut n = 4u32;
    let r = unsafe { RegGetValueW(root, sub, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut _), Some(&mut n)) };
    (r == ERROR_SUCCESS).then_some(v)
}

fn reg_sz(root: HKEY, sub: &str, name: &str) -> Option<String> {
    let mut buf = vec![0u16; 512];
    let mut n = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(root, &HSTRING::from(sub), &HSTRING::from(name), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut n)) };
    (r == ERROR_SUCCESS).then(|| from_wide(&buf).trim().to_string()).filter(|s| !s.is_empty())
}

fn subkeys(root: HKEY, sub: &str) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(root, &HSTRING::from(sub), None, KEY_READ, &mut key) != ERROR_SUCCESS {
            return out;
        }
        let mut name = vec![0u16; 512];
        for i in 0..2000u32 {
            let mut n = name.len() as u32;
            if RegEnumKeyExW(key, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None) != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&name[..n as usize]));
        }
        let _ = RegCloseKey(key);
    }
    out
}

/// "(UTC+07:00) Bangkok, Hanoi, Jakarta", or the key name when Windows has no display text.
pub fn time_zone() -> String {
    let key = reg_sz(HKEY_LOCAL_MACHINE, "SYSTEM\\CurrentControlSet\\Control\\TimeZoneInformation", "TimeZoneKeyName").unwrap_or_default();
    if key.is_empty() {
        return String::new();
    }
    reg_sz(HKEY_LOCAL_MACHINE, &format!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Time Zones\\{key}"), "Display").unwrap_or(key)
}

/// Windows sets the time zone by itself (`tzautoupdate` service start type 3 = on demand = on).
pub fn time_zone_auto() -> Option<bool> {
    reg_dword(HKEY_LOCAL_MACHINE, w!("SYSTEM\\CurrentControlSet\\Services\\tzautoupdate"), w!("Start")).map(|v| v == 3)
}

/// An app Windows keeps notification settings for.
#[derive(Clone, Debug, PartialEq)]
pub struct NotifyApp {
    pub name: String,
    pub on: bool,
}

/// Every app under HKCU `Notifications\Settings` with a readable name, sorted; and whether
/// notifications are on at all (`PushNotifications\ToastEnabled`).
pub fn notification_apps() -> (bool, Vec<NotifyApp>) {
    const SUB: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings";
    let all = reg_dword(HKEY_CURRENT_USER, w!("Software\\Microsoft\\Windows\\CurrentVersion\\PushNotifications"), w!("ToastEnabled")).is_none_or(|v| v != 0);
    let mut out: Vec<NotifyApp> = Vec::new();
    for k in subkeys(HKEY_CURRENT_USER, SUB) {
        let Some(name) = app_name(&k) else { continue };
        let sub = HSTRING::from(format!("{SUB}\\{k}"));
        let on = reg_dword(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), w!("Enabled")).is_none_or(|v| v != 0);
        if !out.iter().any(|a| a.name.eq_ignore_ascii_case(&name)) {
            out.push(NotifyApp { name, on });
        }
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    (all, out)
}

/// A readable name from an AppUserModelID: "Microsoft.WindowsStore_8wekyb3d8bbwe!App" ->
/// "Windows Store", "Discord.Discord" -> "Discord", "Windows.SystemToast.BthQuickPair" ->
/// "Bth Quick Pair". GUID-led ids (paths of desktop apps) have no name to show.
pub fn app_name(aumid: &str) -> Option<String> {
    if aumid.starts_with('{') || aumid.contains('\\') {
        return None;
    }
    let pkg = aumid.split('!').next().unwrap_or(aumid);
    let pkg = pkg.split('_').next().unwrap_or(pkg);
    let last = pkg.rsplit('.').find(|p| !p.is_empty() && !p.eq_ignore_ascii_case("app") && !p.chars().all(|c| c.is_ascii_digit()))?;
    let mut out = String::new();
    let chars: Vec<char> = last.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        // Split camel case: "WindowsStore" -> "Windows Store" (not inside runs of capitals).
        if i > 0 && c.is_uppercase() && (chars[i - 1].is_lowercase() || chars.get(i + 1).is_some_and(|n| n.is_lowercase()) && chars[i - 1].is_uppercase()) {
            out.push(' ');
        }
        out.push(*c);
    }
    let out = out.trim().to_string();
    (out.chars().count() >= 2).then_some(out)
}

// ---------------------------------------------------------------- storage

#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    /// "Local Disk (C:)"
    pub name: String,
    pub free: u64,
    pub total: u64,
}

/// Fixed drives with their free space.
pub fn drives() -> Vec<Drive> {
    use windows::Win32::Storage::FileSystem::*;
    let mut out = Vec::new();
    let mut buf = vec![0u16; 512];
    let n = unsafe { GetLogicalDriveStringsW(Some(&mut buf)) } as usize;
    for root in buf[..n.min(buf.len())].split(|&c| c == 0).filter(|s| !s.is_empty()) {
        let mut z = root.to_vec();
        z.push(0);
        let p = PCWSTR(z.as_ptr());
        if unsafe { GetDriveTypeW(p) } != 3 {
            continue; // DRIVE_FIXED only
        }
        let (mut free, mut total) = (0u64, 0u64);
        if unsafe { GetDiskFreeSpaceExW(p, Some(&mut free), Some(&mut total), None) }.is_err() || total == 0 {
            continue;
        }
        let mut label = vec![0u16; 261];
        let _ = unsafe { GetVolumeInformationW(p, Some(&mut label), None, None, None, None) };
        let label = from_wide(&label);
        let letter = String::from_utf16_lossy(root).trim_end_matches('\\').to_string();
        let name = if label.is_empty() { format!("Local Disk ({letter})") } else { format!("{label} ({letter})") };
        out.push(Drive { name, free, total });
    }
    out
}

/// "512 GB", "1.2 TB" (decimal units, as Windows' Settings and macOS show them).
pub fn bytes_text(b: u64) -> String {
    let gb = b as f64 / 1e9;
    if gb >= 1000.0 {
        format!("{:.1} TB", gb / 1000.0)
    } else if gb >= 10.0 {
        format!("{} GB", gb.round() as u64)
    } else {
        format!("{gb:.1} GB")
    }
}

// ---------------------------------------------------------------- network adapters

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Adapter {
    /// "Ethernet", "Wi-Fi"
    pub name: String,
    /// The hardware's name ("Realtek PCIe GbE Family Controller").
    pub desc: String,
    pub wifi: bool,
    pub up: bool,
    pub ipv4: Vec<String>,
    pub dns: Vec<String>,
    pub mac: String,
    /// The interface's LUID (the padlock's DNS change names it).
    pub luid: u64,
    /// DNS servers typed in by hand (else they come from the network).
    pub dns_manual: bool,
}

fn sockaddr_text(sa: &windows::Win32::Networking::WinSock::SOCKET_ADDRESS) -> Option<String> {
    use windows::Win32::Networking::WinSock::*;
    unsafe {
        let p = sa.lpSockaddr;
        if p.is_null() {
            return None;
        }
        match (*p).sa_family {
            AF_INET => {
                let a = &*(p as *const SOCKADDR_IN);
                let b = a.sin_addr.S_un.S_un_b;
                Some(format!("{}.{}.{}.{}", b.s_b1, b.s_b2, b.s_b3, b.s_b4))
            }
            AF_INET6 => {
                let a = &*(p as *const SOCKADDR_IN6);
                let w = a.sin6_addr.u.Word;
                let parts: Vec<String> = w.iter().map(|x| format!("{:x}", u16::from_be(*x))).collect();
                Some(parts.join(":"))
            }
            _ => None,
        }
    }
}

/// Physical adapters (Ethernet, Wi‑Fi) and what they have now; virtual and loopback ones are left out.
pub fn adapters() -> Vec<Adapter> {
    use windows::Win32::NetworkManagement::IpHelper::*;
    use windows::Win32::Networking::WinSock::AF_UNSPEC;
    let mut out = Vec::new();
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    let mut size = 16 * 1024u32;
    let mut buf: Vec<u64> = Vec::new();
    for _ in 0..3 {
        buf = vec![0u64; size as usize / 8 + 1];
        let r = unsafe { GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH), &mut size) };
        if r == ERROR_BUFFER_OVERFLOW.0 {
            continue;
        }
        if r != 0 {
            return out;
        }
        break;
    }
    unsafe {
        let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !p.is_null() {
            let a = &*p;
            p = a.Next;
            // Ethernet (6) and IEEE 802.11 (71) only: no loopback, tunnels or PPP.
            if a.IfType != 6 && a.IfType != 71 {
                continue;
            }
            let desc = a.Description.to_string().unwrap_or_default();
            let lower = desc.to_lowercase();
            if ["virtual", "hyper-v", "vmware", "virtualbox", "loopback", "tap-", "wan miniport", "bluetooth"].iter().any(|k| lower.contains(k)) {
                continue;
            }
            let mut ipv4 = Vec::new();
            let mut u = a.FirstUnicastAddress;
            while !u.is_null() {
                if let Some(t) = sockaddr_text(&(*u).Address).filter(|t| !t.contains(':')) {
                    ipv4.push(t);
                }
                u = (*u).Next;
            }
            let mut dns = Vec::new();
            let mut d = a.FirstDnsServerAddress;
            while !d.is_null() {
                if let Some(t) = sockaddr_text(&(*d).Address) {
                    if !t.starts_with("fec0") {
                        dns.push(t);
                    }
                }
                d = (*d).Next;
            }
            let n = (a.PhysicalAddressLength as usize).min(8);
            let mac = a.PhysicalAddress[..n].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":");
            out.push(Adapter {
                name: a.FriendlyName.to_string().unwrap_or_default(),
                desc,
                wifi: a.IfType == 71,
                up: a.OperStatus == windows::Win32::NetworkManagement::Ndis::IfOperStatusUp,
                ipv4,
                dns,
                mac,
                luid: a.Luid.Value,
                dns_manual: dns_manual(a.Luid.Value),
            });
        }
    }
    out.sort_by_key(|a| (!a.up, a.wifi));
    out
}

/// Are this interface's IPv4 DNS servers set by hand (`GetInterfaceDnsSettings`)?
fn dns_manual(luid: u64) -> bool {
    use windows::Win32::NetworkManagement::IpHelper::*;
    use windows::Win32::NetworkManagement::Ndis::NET_LUID_LH;
    unsafe {
        let mut guid = GUID::zeroed();
        if ConvertInterfaceLuidToGuid(&NET_LUID_LH { Value: luid }, &mut guid).0 != 0 {
            return false;
        }
        let mut s = DNS_INTERFACE_SETTINGS { Version: DNS_INTERFACE_SETTINGS_VERSION1, ..Default::default() };
        if GetInterfaceDnsSettings(guid, &mut s).0 != 0 {
            return false;
        }
        let manual = !s.NameServer.is_null() && !s.NameServer.to_string().unwrap_or_default().trim().is_empty();
        FreeInterfaceDnsSettings(&mut s);
        manual
    }
}

// ---------------------------------------------------------------- padlock values (read only)

/// "Set time automatically": W32Time `Parameters\Type` is anything but NoSync.
pub fn time_auto() -> Option<bool> {
    reg_sz(HKEY_LOCAL_MACHINE, "SYSTEM\\CurrentControlSet\\Services\\W32Time\\Parameters", "Type").map(|t| !t.eq_ignore_ascii_case("NoSync"))
}

/// The time server ("time.windows.com"), without its flags.
pub fn time_server() -> String {
    let s = reg_sz(HKEY_LOCAL_MACHINE, "SYSTEM\\CurrentControlSet\\Services\\W32Time\\Parameters", "NtpServer").unwrap_or_default();
    s.split_whitespace().next().unwrap_or("").split(',').next().unwrap_or("").to_string()
}

/// A device's access for the whole PC (HKLM ConsentStore): None = not set (allowed).
pub fn device_access(d: crate::system::admin::Device) -> bool {
    let key = format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\{}", d.store());
    reg_sz(HKEY_LOCAL_MACHINE, &key, "Value").is_none_or(|v| !v.eq_ignore_ascii_case("Deny"))
}

/// Calls `f` with the `Device Parameters` key of every HID mouse that is present (read, or
/// read and write for the elevated helper); returns how many `f` accepted.
pub fn hid_mice(write: bool, mut f: impl FnMut(HKEY) -> bool) -> usize {
    use windows::Win32::Devices::DeviceAndDriverInstallation::*;
    let mut n = 0;
    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(Some(&GUID_DEVCLASS_MOUSE), PCWSTR::null(), None, DIGCF_PRESENT) else { return 0 };
        for i in 0..64u32 {
            let mut d = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInfo(set, i, &mut d).is_err() {
                break;
            }
            let mut id = [0u16; 400];
            if SetupDiGetDeviceInstanceIdW(set, &d, Some(&mut id), None).is_err() || !from_wide(&id).to_ascii_uppercase().starts_with("HID\\") {
                continue;
            }
            let access = if write { KEY_READ.0 | KEY_SET_VALUE.0 } else { KEY_READ.0 };
            if let Ok(key) = SetupDiOpenDevRegKey(set, &d, DICS_FLAG_GLOBAL.0, 0, DIREG_DEV, access) {
                if f(key) {
                    n += 1;
                }
                let _ = RegCloseKey(key);
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    n
}

/// Natural scrolling: None = no HID mouse; else whether every one has `FlipFlopWheel` = 1.
pub fn natural_scroll() -> Option<bool> {
    let (mut on, mut off) = (0, 0);
    hid_mice(false, |key| {
        let mut v = 0u32;
        let mut n = 4u32;
        let r = unsafe { RegGetValueW(key, PCWSTR::null(), w!("FlipFlopWheel"), RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut _), Some(&mut n)) };
        if r == ERROR_SUCCESS && v == 1 {
            on += 1;
        } else {
            off += 1;
        }
        true
    });
    (on + off > 0).then_some(off == 0)
}

// ---------------------------------------------------------------- displays

#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    /// The monitor's name ("Generic PnP Monitor" becomes "Display 2").
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    pub primary: bool,
}

/// Attached displays and their current mode.
pub fn screens() -> Vec<Screen> {
    use windows::Win32::Graphics::Gdi::*;
    let mut out = Vec::new();
    for i in 0..16u32 {
        let mut dd = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), i, &mut dd, 0) }.as_bool() {
            break;
        }
        if (dd.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP).0 == 0 {
            continue;
        }
        let dev = dd.DeviceName;
        let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
        if !unsafe { EnumDisplaySettingsW(PCWSTR(dev.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool() {
            continue;
        }
        // The monitor under the adapter output has the friendly name.
        let mut mon = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        let mut name = String::new();
        if unsafe { EnumDisplayDevicesW(PCWSTR(dev.as_ptr()), 0, &mut mon, 0) }.as_bool() {
            name = from_wide(&mon.DeviceString);
        }
        if name.is_empty() || name.to_lowercase().contains("generic") {
            name = format!("Display {}", out.len() + 1);
        }
        out.push(Screen { name, width: dm.dmPelsWidth, height: dm.dmPelsHeight, hz: dm.dmDisplayFrequency, primary: (dd.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE).0 != 0 });
    }
    out.sort_by_key(|s| !s.primary);
    out
}

// ---------------------------------------------------------------- touchpad

/// A precision touchpad is attached (HID usage page 0x0D Digitizer, usage 0x05 Touch Pad).
pub fn touchpad() -> bool {
    use windows::Win32::UI::Input::*;
    unsafe {
        let mut n = 0u32;
        let sz = std::mem::size_of::<RAWINPUTDEVICELIST>() as u32;
        if GetRawInputDeviceList(None, &mut n, sz) == u32::MAX || n == 0 {
            return false;
        }
        let mut list = vec![RAWINPUTDEVICELIST::default(); n as usize];
        let got = GetRawInputDeviceList(Some(list.as_mut_ptr()), &mut n, sz);
        if got == u32::MAX {
            return false;
        }
        list.truncate(got as usize);
        list.iter().filter(|d| d.dwType == RIM_TYPEHID).any(|d| {
            let mut info = RID_DEVICE_INFO { cbSize: std::mem::size_of::<RID_DEVICE_INFO>() as u32, ..Default::default() };
            let mut len = info.cbSize;
            let r = GetRawInputDeviceInfoW(Some(d.hDevice), RIDI_DEVICEINFO, Some(&mut info as *mut _ as *mut _), &mut len);
            r != u32::MAX && r > 0 && info.Anonymous.hid.usUsagePage == 0x0D && info.Anonymous.hid.usUsage == 0x05
        })
    }
}

// ---------------------------------------------------------------- Windows Security

/// How Windows Security rates one area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Good,
    NotMonitored,
    Poor,
    Snoozed,
}

impl Health {
    pub fn text(self) -> &'static str {
        match self {
            Health::Good => "On",
            Health::NotMonitored => "Not monitored",
            Health::Poor => "Needs attention",
            Health::Snoozed => "Snoozed",
        }
    }
}

/// Firewall, virus protection, spyware protection, Windows Update and UAC as Windows Security
/// sees them (`WscGetSecurityProviderHealth`, read only). Empty when wscapi.dll is missing.
pub fn security() -> Vec<(&'static str, Health)> {
    use windows::Win32::System::LibraryLoader::*;
    type Get = unsafe extern "system" fn(u32, *mut i32) -> HRESULT;
    let mut out = Vec::new();
    unsafe {
        let Ok(m) = LoadLibraryExW(w!("wscapi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return out };
        if let Some(p) = GetProcAddress(m, s!("WscGetSecurityProviderHealth")) {
            let f: Get = std::mem::transmute(p);
            for (name, prov) in [("Firewall", 1u32), ("Virus protection", 4), ("Spyware protection", 8), ("Windows Update", 2), ("User Account Control", 0x20)] {
                let mut h = 0i32;
                if f(prov, &mut h).is_ok() {
                    let v = match h {
                        0 => Health::Good,
                        2 => Health::Poor,
                        3 => Health::Snoozed,
                        _ => Health::NotMonitored,
                    };
                    out.push((name, v));
                }
            }
        }
        let _ = FreeLibrary(m);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_names() {
        assert_eq!(app_name("Microsoft.WindowsStore_8wekyb3d8bbwe!App").as_deref(), Some("Windows Store"));
        assert_eq!(app_name("Discord.Discord").as_deref(), Some("Discord"));
        assert_eq!(app_name("Windows.SystemToast.BthQuickPair").as_deref(), Some("Bth Quick Pair"));
        assert_eq!(app_name("{6D809377-6AF0-444B-8957-A3773F02200E}\\app.exe"), None);
        assert_eq!(app_name("Microsoft.Windows.Explorer").as_deref(), Some("Explorer"));
    }

    #[test]
    fn sizes() {
        assert_eq!(bytes_text(512_000_000_000), "512 GB");
        assert_eq!(bytes_text(1_200_000_000_000), "1.2 TB");
        assert_eq!(bytes_text(5_500_000_000), "5.5 GB");
    }
}
