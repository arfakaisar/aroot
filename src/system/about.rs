//! About This PC: what the window shows (model, chip, graphics, memory, startup disk, serial
//! number, Windows version). Read on a worker thread when the window opens, never at idle:
//! registry (BIOS + CPU + Windows version), the SMBIOS table (`GetSystemFirmwareTable`, no
//! driver, no WMI), DXGI adapter names (a factory only: no device, nothing on the GPU), the
//! internal panel's EDID (size + year) and the system volume.

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::*;

#[derive(Clone, Default, Debug)]
pub struct Info {
    /// "Legion 5 15IRX10"
    pub model: String,
    /// Secondary line: "15-inch, 2025 · Lenovo"
    pub subtitle: String,
    /// Portable chassis (SMBIOS type 3): the window draws a laptop, otherwise a monitor.
    pub laptop: bool,
    /// (label, value) rows: Chip, Graphics, Memory, Startup disk, Serial number, Windows.
    pub rows: Vec<(String, String)>,
}

fn reg_sz(sub: &str, name: &str) -> String {
    let mut buf = vec![0u16; 512];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, &HSTRING::from(sub), &HSTRING::from(name), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size)) };
    if r != ERROR_SUCCESS {
        return String::new();
    }
    crate::util::from_wide(&buf).trim().to_string()
}

fn bios(name: &str) -> String {
    reg_sz("HARDWARE\\DESCRIPTION\\System\\BIOS", name)
}

fn reg_bin(sub: &str, name: &str) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 1024];
    let mut size = buf.len() as u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, &HSTRING::from(sub), &HSTRING::from(name), RRF_RT_REG_BINARY, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size)) };
    if r != ERROR_SUCCESS {
        return None;
    }
    buf.truncate(size as usize);
    Some(buf)
}

/// Firmware placeholder strings ("To be filled by O.E.M.", "System Product Name", ...).
fn junk(s: &str) -> bool {
    let l = s.trim().to_lowercase();
    l.is_empty()
        || l.contains("to be filled")
        || l.contains("o.e.m")
        || l.contains("system product")
        || l.contains("system version")
        || l.contains("system serial")
        || l.contains("default string")
        || l.contains("not applicable")
        || l.contains("not specified")
        || l == "none"
        || l == "invalid"
        || l.starts_with("type1")
        || l.chars().all(|c| matches!(c, '0' | 'x' | '.' | ' ' | '-' | '_' | 'f'))
}

/// "LENOVO" -> "Lenovo", "ASUSTeK COMPUTER INC." -> "ASUS".
fn vendor_name(raw: &str) -> String {
    let t = raw.trim();
    let l = t.to_lowercase();
    const KNOWN: [(&str, &str); 24] = [
        ("lenovo", "Lenovo"),
        ("asustek", "ASUS"),
        ("asus", "ASUS"),
        ("hewlett", "HP"),
        ("hp", "HP"),
        ("dell", "Dell"),
        ("alienware", "Alienware"),
        ("micro-star", "MSI"),
        ("msi", "MSI"),
        ("microsoft", "Microsoft"),
        ("acer", "Acer"),
        ("gigabyte", "Gigabyte"),
        ("razer", "Razer"),
        ("samsung", "Samsung"),
        ("lg electronics", "LG"),
        ("huawei", "Huawei"),
        ("honor", "Honor"),
        ("xiaomi", "Xiaomi"),
        ("toshiba", "Toshiba"),
        ("dynabook", "Dynabook"),
        ("framework", "Framework"),
        ("fujitsu", "Fujitsu"),
        ("medion", "Medion"),
        ("vmware", "VMware"),
    ];
    for (k, v) in KNOWN {
        if l == k || l.starts_with(&format!("{k} ")) || l.starts_with(&format!("{k},")) || (k.len() > 3 && l.starts_with(k)) {
            return v.to_string();
        }
    }
    let mut s = t.to_string();
    for suffix in [", Ltd.", " Co., Ltd.", " Co.,Ltd.", " Corporation", " Corp.", " Inc.", " Inc", " Ltd.", " GmbH", " Technology", " Computer"] {
        if let Some(x) = s.strip_suffix(suffix) {
            s = x.trim_end_matches(',').trim().to_string();
        }
    }
    // ALL CAPS words read as shouting: "MEDION" -> "Medion" (short ones like "HP" stay).
    if s.len() > 3 && s.chars().all(|c| !c.is_lowercase()) {
        let mut out = String::new();
        for (i, c) in s.chars().enumerate() {
            out.extend(if i == 0 { c.to_uppercase().collect::<Vec<_>>() } else { c.to_lowercase().collect() });
        }
        s = out;
    }
    s
}

/// A bare machine-type code ("83LY", "20XWCTO1WW") rather than a name.
fn is_code(s: &str) -> bool {
    !s.contains(' ') && s.len() <= 12 && s.chars().any(|c| c.is_ascii_digit())
}

/// Model name + vendor, from the BIOS keys. Lenovo keeps the friendly name in SystemVersion /
/// SystemFamily (SystemProductName is the machine type); most others in SystemProductName.
fn model() -> (String, String) {
    let maker = bios("SystemManufacturer");
    let vendor = if junk(&maker) { String::new() } else { vendor_name(&maker) };
    let product = bios("SystemProductName");
    let family = bios("SystemFamily");
    let version = bios("SystemVersion");
    let ok = |s: &String| !junk(s) && !s.is_empty();
    let mut name = if vendor == "Lenovo" {
        [&version, &family, &product].into_iter().find(|s| ok(s) && !is_code(s)).cloned().unwrap_or_default()
    } else {
        [&product, &family].into_iter().find(|s| ok(s) && !is_code(s)).or([&product].into_iter().find(|s| ok(s))).cloned().unwrap_or_default()
    };
    // ASUS repeats the code: "ROG Strix G614JV_G614JV".
    if let Some((a, b)) = name.split_once('_') {
        if a.ends_with(b) {
            name = a.to_string();
        }
    }
    // The vendor already sits on the second line ("HP Pavilion Laptop" -> "Pavilion Laptop").
    if !vendor.is_empty() {
        if let Some(rest) = name.strip_prefix(&format!("{vendor} ")).or_else(|| name.strip_prefix(&format!("{} ", vendor.to_uppercase()))) {
            if !rest.trim().is_empty() {
                name = rest.trim().to_string();
            }
        }
    }
    if name.is_empty() {
        // Self-built desktops: the board says more than "System Product Name".
        let board = bios("BaseBoardProduct");
        let board_maker = bios("BaseBoardManufacturer");
        if ok(&board) {
            let v = vendor_name(&board_maker);
            return (board, if vendor.is_empty() { v } else { vendor });
        }
        name = "Windows PC".into();
    }
    (name, vendor)
}

fn clean_name(s: &str) -> String {
    let mut t = s.replace("(R)", "").replace("(r)", "").replace("(TM)", "").replace("(tm)", "").replace("®", "").replace("™", "");
    if let Some(i) = t.find(" @ ") {
        t.truncate(i);
    }
    for cut in [" w/ ", " with Radeon"] {
        if let Some(i) = t.find(cut) {
            t.truncate(i);
        }
    }
    let mut words: Vec<&str> = t.split_whitespace().collect();
    // "... 12-Core Processor", "... CPU", "... Processor"
    while let Some(last) = words.last() {
        let l = last.to_lowercase();
        if l == "processor" || l == "cpu" || l.ends_with("-core") {
            words.pop();
        } else {
            break;
        }
    }
    words.join(" ")
}

fn chip() -> String {
    clean_name(&reg_sz("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0", "ProcessorNameString"))
}

/// Adapter names from a DXGI factory (no device is created), without the Basic Render Driver;
/// the one with the most dedicated memory (the discrete GPU of a hybrid laptop) first.
fn graphics() -> Vec<String> {
    let mut found: Vec<(usize, String)> = Vec::new();
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return Vec::new() };
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            i += 1;
            let Ok(d) = a.GetDesc1() else { continue };
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || d.VendorId == 0x1414 {
                continue;
            }
            let n = clean_name(&crate::util::from_wide(&d.Description));
            if !n.is_empty() && !found.iter().any(|(_, x)| *x == n) {
                found.push((d.DedicatedVideoMemory, n));
            }
        }
    }
    found.sort_by_key(|a| std::cmp::Reverse(a.0));
    found.into_iter().map(|(_, n)| n).collect()
}

/// The SMBIOS structure table (after the 8-byte RawSMBIOSData header).
fn smbios() -> Option<Vec<u8>> {
    unsafe {
        let n = GetSystemFirmwareTable(RSMB, 0, None);
        if n <= 8 {
            return None;
        }
        let mut buf = vec![0u8; n as usize];
        let got = GetSystemFirmwareTable(RSMB, 0, Some(&mut buf));
        if got as usize != buf.len() {
            return None;
        }
        let len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
        Some(buf[8..(8 + len).min(buf.len())].to_vec())
    }
}

/// (type, formatted area, strings) for every SMBIOS structure.
fn structures(t: &[u8]) -> Vec<(u8, &[u8], Vec<String>)> {
    let mut v = Vec::new();
    let mut i = 0usize;
    while i + 4 <= t.len() {
        let ty = t[i];
        let len = t[i + 1] as usize;
        if len < 4 || i + len > t.len() {
            break;
        }
        let area = &t[i..i + len];
        // Strings: NUL-terminated, the set ends with an extra NUL.
        let mut j = i + len;
        let mut strings = Vec::new();
        if j + 1 < t.len() && t[j] == 0 && t[j + 1] == 0 {
            j += 2;
        } else {
            while j < t.len() {
                let start = j;
                while j < t.len() && t[j] != 0 {
                    j += 1;
                }
                strings.push(String::from_utf8_lossy(&t[start..j]).trim().to_string());
                j += 1;
                if j < t.len() && t[j] == 0 {
                    j += 1;
                    break;
                }
            }
        }
        v.push((ty, area, strings));
        if ty == 127 {
            break;
        }
        i = j;
    }
    v
}

fn string_at(area: &[u8], strings: &[String], off: usize) -> String {
    match area.get(off) {
        Some(&k) if k > 0 => strings.get(k as usize - 1).cloned().unwrap_or_default(),
        _ => String::new(),
    }
}

struct Smbios {
    serial: String,
    laptop: Option<bool>,
    mem_type: String,
}

fn read_smbios() -> Smbios {
    let mut s = Smbios { serial: String::new(), laptop: None, mem_type: String::new() };
    let Some(t) = smbios() else { return s };
    for (ty, area, strings) in structures(&t) {
        match ty {
            1 => s.serial = string_at(area, &strings, 0x07),
            3 => {
                if let Some(&c) = area.get(0x05) {
                    // Portable, Laptop, Notebook, Sub Notebook, Tablet, Convertible, Detachable
                    s.laptop = Some(matches!(c & 0x7F, 0x08 | 0x09 | 0x0A | 0x0E | 0x1E | 0x1F | 0x20));
                }
            }
            17 if s.mem_type.is_empty() => {
                let size = area.get(0x0C..0x0E).map(|b| u16::from_le_bytes([b[0], b[1]])).unwrap_or(0);
                if size != 0 {
                    s.mem_type = match area.get(0x12) {
                        Some(0x18) => "DDR3",
                        Some(0x1A) => "DDR4",
                        Some(0x1B) => "LPDDR",
                        Some(0x1C) => "LPDDR2",
                        Some(0x1D) => "LPDDR3",
                        Some(0x1E) => "LPDDR4",
                        Some(0x22) => "DDR5",
                        Some(0x23) => "LPDDR5",
                        _ => "",
                    }
                    .to_string();
                }
            }
            _ => {}
        }
    }
    s
}

fn memory(kind: &str) -> String {
    let mut kb = 0u64;
    if unsafe { GetPhysicallyInstalledSystemMemory(&mut kb) }.is_err() || kb == 0 {
        return String::new();
    }
    let gb = (kb as f64 / 1024.0 / 1024.0).round() as u64;
    if kind.is_empty() {
        format!("{gb} GB")
    } else {
        format!("{gb} GB {kind}")
    }
}

fn size_text(bytes: u64) -> String {
    let gb = bytes as f64 / 1e9;
    if gb >= 1000.0 {
        let tb = gb / 1000.0;
        if (tb - tb.round()).abs() < 0.05 {
            format!("{} TB", tb.round() as u64)
        } else {
            format!("{tb:.1} TB")
        }
    } else {
        format!("{} GB", gb.round() as u64)
    }
}

/// "Windows (C:), 954 GB"
fn startup_disk() -> String {
    unsafe {
        let mut buf = [0u16; 260];
        let n = GetSystemWindowsDirectoryW(Some(&mut buf)) as usize;
        if n < 2 || n >= buf.len() {
            return String::new();
        }
        let drive = String::from_utf16_lossy(&buf[..2]);
        let root = HSTRING::from(format!("{drive}\\"));
        let mut label = [0u16; 261];
        let name = if GetVolumeInformationW(&root, Some(&mut label), None, None, None, None).is_ok() {
            crate::util::from_wide(&label)
        } else {
            String::new()
        };
        let name = if name.trim().is_empty() { "Local Disk".to_string() } else { name.trim().to_string() };
        let mut total = 0u64;
        let size = if GetDiskFreeSpaceExW(&root, None, Some(&mut total), None).is_ok() && total > 0 {
            format!(", {}", size_text(total))
        } else {
            String::new()
        };
        format!("{name} ({drive}){size}")
    }
}

/// "Windows 11 Home 25H2 (26200)". ProductName still says "Windows 10" on Windows 11.
fn windows_version() -> String {
    const NT: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
    let mut name = reg_sz(NT, "ProductName");
    let build = reg_sz(NT, "CurrentBuild");
    let display = reg_sz(NT, "DisplayVersion");
    if build.parse::<u32>().unwrap_or(0) >= 22000 {
        name = name.replace("Windows 10", "Windows 11");
    }
    let name = name.replace(" Single Language", "");
    let name = if name.is_empty() { "Windows".to_string() } else { name };
    let mut s = name;
    if !display.is_empty() {
        s.push(' ');
        s.push_str(&display);
    }
    if !build.is_empty() {
        s.push_str(&format!(" ({build})"));
    }
    s
}

/// The built-in panel of a laptop: (diagonal inches, year of manufacture) from the EDID of the
/// active monitor that is laptop-sized. Registry + EnumDisplayDevices only.
fn panel() -> Option<(f32, u32)> {
    let mut best: Option<(f32, u32)> = None;
    unsafe {
        let mut a = 0u32;
        loop {
            let mut ad = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
            if !EnumDisplayDevicesW(PCWSTR::null(), a, &mut ad, 0).as_bool() {
                break;
            }
            a += 1;
            let adapter = HSTRING::from(crate::util::from_wide(&ad.DeviceName));
            let mut m = 0u32;
            loop {
                let mut md = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
                if !EnumDisplayDevicesW(&adapter, m, &mut md, 1 /* EDD_GET_DEVICE_INTERFACE_NAME */).as_bool() {
                    break;
                }
                m += 1;
                if (md.StateFlags & DISPLAY_DEVICE_ACTIVE).0 == 0 {
                    continue;
                }
                // \\?\DISPLAY#BOE0B8F#4&2d6f...&UID8388688#{e6f07b5f-...}
                let id = crate::util::from_wide(&md.DeviceID);
                let parts: Vec<&str> = id.trim_start_matches("\\\\?\\").split('#').collect();
                if parts.len() < 3 {
                    continue;
                }
                let sub = format!("SYSTEM\\CurrentControlSet\\Enum\\{}\\{}\\{}\\Device Parameters", parts[0], parts[1], parts[2]);
                let Some(e) = reg_bin(&sub, "EDID") else { continue };
                if e.len() < 23 || e[0..8] != [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0] {
                    continue;
                }
                let (wcm, hcm) = (e[21] as f32, e[22] as f32);
                if wcm <= 0.0 || hcm <= 0.0 {
                    continue;
                }
                let inch = (wcm * wcm + hcm * hcm).sqrt() / 2.54;
                let year = if e[17] > 0 && e[17] != 0xFF { 1990 + e[17] as u32 } else { 0 };
                if (10.0..=18.5).contains(&inch) && best.is_none_or(|b| inch < b.0) {
                    best = Some((inch, year));
                }
            }
        }
    }
    best
}

/// Everything the window shows. Takes tens of milliseconds: call it on a worker.
pub fn read() -> Info {
    let (model, vendor) = model();
    let sm = read_smbios();
    let laptop = sm.laptop.unwrap_or(false);
    let mut sub = Vec::new();
    if laptop {
        if let Some((inch, year)) = panel() {
            let mut s = format!("{}-inch", inch.round() as u32);
            if year >= 2010 {
                s.push_str(&format!(", {year}"));
            }
            sub.push(s);
        }
    }
    if !vendor.is_empty() {
        sub.push(vendor);
    }
    let mut rows = Vec::new();
    let c = chip();
    if !c.is_empty() {
        rows.push(("Chip".to_string(), c));
    }
    let g = graphics();
    if !g.is_empty() {
        rows.push(("Graphics".to_string(), g.join("\n")));
    }
    let m = memory(&sm.mem_type);
    if !m.is_empty() {
        rows.push(("Memory".to_string(), m));
    }
    let d = startup_disk();
    if !d.is_empty() {
        rows.push(("Startup disk".to_string(), d));
    }
    if !junk(&sm.serial) {
        rows.push(("Serial number".to_string(), sm.serial.clone()));
    }
    rows.push(("Windows".to_string(), windows_version()));
    Info { model, subtitle: sub.join(" · "), laptop, rows }
}
