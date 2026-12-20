//! The padlock (macOS asks for an administrator's password before some settings change): one
//! fixed operation run by a short-lived elevated copy of aroot.exe, then it exits.
//!
//! `aroot --admin <verb> <args…>`, with a fixed verb list and every argument checked before
//! anything runs: no paths, no registry keys and no command text ever come from the caller.
//!
//! | verb | arguments | what it does |
//! |---|---|---|
//! | `dns` | `<interface-luid> auto\|<ip>[,<ip>…]` | `SetInterfaceDnsSettings` (IPv4 and IPv6 lists) |
//! | `time-sync` | – | starts the Windows Time service, `w32tm /resync` |
//! | `set-time-auto` | `on\|off` | W32Time `Parameters\Type` = NTP / NoSync |
//! | `tz-auto` | `on\|off` | `tzautoupdate` service start type 3 / 4 |
//! | `privacy` | `camera\|microphone\|location allow\|deny` | HKLM ConsentStore `Value` (whole PC) |
//! | `natural-scroll` | `on\|off` | `FlipFlopWheel` of the HID mice that are present |
//! | `update-install` | – | Windows Update Agent: search, download, install software updates |
//! | `perf-users` | `<user SID>` | adds that account to Performance Log Users (FPS in the game stats panel, ADR-026) |
//!
//! The UI starts it with `ShellExecuteExW` verb `runas` (one UAC prompt per change) and waits for
//! the exit code on a worker thread (`start`). Every run is logged.
//!
//! Per-user values (`explorer-policy`, and `--tune`'s backup) also get `--for <SID> <folder>`:
//! with a standard account, UAC runs the helper as an administrator's account, whose HKCU and
//! %APPDATA% are not the user's (`for_user`).

use std::net::IpAddr;

use crate::util::log;

/// Exit codes. Update installs report their count instead (`UPDATES`).
pub const EXIT_OK: u32 = 0;
pub const EXIT_FAILED: u32 = 1;
pub const EXIT_BAD_ARGS: u32 = 2;
pub const EXIT_NOT_ADMIN: u32 = 3;
/// `update-install` succeeded: `UPDATES | REBOOT? | count`.
pub const UPDATES: u32 = 0x0001_0000;
pub const REBOOT: u32 = 0x0000_8000;

/// A device whose access can be turned off for the whole PC.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Device {
    Camera,
    Microphone,
    Location,
}

impl Device {
    pub const ALL: [Device; 3] = [Device::Camera, Device::Microphone, Device::Location];

    pub fn arg(self) -> &'static str {
        match self {
            Device::Camera => "camera",
            Device::Microphone => "microphone",
            Device::Location => "location",
        }
    }

    /// Its key under `CapabilityAccessManager\ConsentStore`.
    pub fn store(self) -> &'static str {
        match self {
            Device::Camera => "webcam",
            Device::Microphone => "microphone",
            Device::Location => "location",
        }
    }

    fn parse(s: &str) -> Option<Device> {
        Device::ALL.into_iter().find(|d| d.arg() == s)
    }
}

/// What a padlock row changes (the row's identity while it runs).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Key {
    Dns,
    TimeSync,
    TimeAuto,
    TzAuto,
    Privacy(Device),
    NaturalScroll,
    Update,
    ExplorerPolicy,
    PerfUsers,
}

/// One validated operation.
#[derive(Clone, PartialEq, Debug)]
pub enum Op {
    /// The interface's LUID; no servers = automatic (DHCP).
    Dns { luid: u64, servers: Vec<IpAddr> },
    TimeSync,
    SetTimeAuto(bool),
    TzAuto(bool),
    Privacy(Device, bool),
    NaturalScroll(bool),
    UpdateInstall,
    /// "Take over Windows" (ADR-023): one of Explorer's two per-user policies on (=1), off
    /// (value deleted) or zero (=0, for who had it like that). HKCU `Software\Policies` is writable by administrators only.
    ExplorerPolicy(PolicyValue, PolicyTo),
    /// The account (a user SID, `S-1-5-21-…`) into Performance Log Users: ETW present events
    /// for the game stats panel's FPS (ADR-026).
    PerfUsers(String),
}

/// What `explorer-policy` writes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PolicyTo {
    One,
    Zero,
    Gone,
}

impl PolicyTo {
    const ALL: [(PolicyTo, &'static str); 3] = [(PolicyTo::One, "on"), (PolicyTo::Zero, "zero"), (PolicyTo::Gone, "off")];

    fn arg(self) -> &'static str {
        PolicyTo::ALL.iter().find(|t| t.0 == self).map_or("off", |t| t.1)
    }

    pub fn data(self) -> crate::system::reg::Data {
        use crate::system::reg::Data;
        match self {
            PolicyTo::One => Data::Dword(1),
            PolicyTo::Zero => Data::Dword(0),
            PolicyTo::Gone => Data::None,
        }
    }

    /// The one that writes `d`. None = not a value Aroot puts there.
    pub fn from_data(d: &crate::system::reg::Data) -> Option<PolicyTo> {
        PolicyTo::ALL.iter().map(|t| t.0).find(|t| t.data() == *d)
    }
}

/// The only policy values `explorer-policy` may touch (HKCU `Software\Policies\Microsoft\Windows\Explorer`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PolicyValue {
    /// `DisableControlCenter`: Quick Settings gone, Win+A free.
    ControlCenter,
    /// `DisableNotificationCenter`: Windows' Notification Center gone, Win+N free.
    NotificationCenter,
}

impl PolicyValue {
    pub fn arg(self) -> &'static str {
        match self {
            PolicyValue::ControlCenter => "control-center",
            PolicyValue::NotificationCenter => "notification-center",
        }
    }

    pub fn value(self) -> &'static str {
        match self {
            PolicyValue::ControlCenter => "DisableControlCenter",
            PolicyValue::NotificationCenter => "DisableNotificationCenter",
        }
    }

    pub fn from_value(v: &str) -> Option<PolicyValue> {
        [PolicyValue::ControlCenter, PolicyValue::NotificationCenter].into_iter().find(|p| p.value() == v)
    }
}

/// At most this many DNS servers (IPv4 and IPv6 together).
pub const MAX_DNS: usize = 4;

fn on_off(s: &str) -> Result<bool, String> {
    match s {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(format!("expected on or off, got {s:?}")),
    }
}

/// A DNS server list as typed: addresses split by commas or spaces. Only plain unicast
/// addresses (no zones, ports, names, broadcast, multicast or unspecified), no repeats.
pub fn parse_servers(text: &str) -> Result<Vec<IpAddr>, String> {
    let mut out: Vec<IpAddr> = Vec::new();
    for part in text.split([',', ' ']).filter(|p| !p.is_empty()) {
        if part.len() > 45 || !part.chars().all(|c| c.is_ascii_hexdigit() || c == '.' || c == ':') {
            return Err(format!("not an IP address: {part:?}"));
        }
        let ip: IpAddr = part.parse().map_err(|_| format!("not an IP address: {part:?}"))?;
        let bad = match ip {
            IpAddr::V4(a) => a.is_unspecified() || a.is_broadcast() || a.is_multicast(),
            IpAddr::V6(a) => a.is_unspecified() || a.is_multicast(),
        };
        if bad {
            return Err(format!("not a usable DNS server: {part}"));
        }
        if out.contains(&ip) {
            return Err(format!("listed twice: {part}"));
        }
        out.push(ip);
        if out.len() > MAX_DNS {
            return Err(format!("at most {MAX_DNS} DNS servers"));
        }
    }
    if out.is_empty() {
        return Err("no DNS server".into());
    }
    Ok(out)
}

/// The arguments after `--admin`, checked. Anything else is refused.
pub fn parse(args: &[&str]) -> Result<Op, String> {
    let (&verb, rest) = args.split_first().ok_or("no verb")?;
    let want = |n: usize| if rest.len() == n { Ok(()) } else { Err(format!("{verb}: expected {n} argument(s), got {}", rest.len())) };
    match verb {
        "dns" => {
            want(2)?;
            let l = rest[0];
            if l.is_empty() || l.len() > 20 || !l.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("dns: bad interface LUID {l:?}"));
            }
            let luid: u64 = l.parse().map_err(|_| format!("dns: bad interface LUID {l:?}"))?;
            if luid == 0 {
                return Err("dns: interface LUID 0".into());
            }
            let servers = if rest[1] == "auto" {
                Vec::new()
            } else {
                if rest[1].contains(' ') {
                    return Err("dns: servers are separated by commas".into());
                }
                parse_servers(rest[1]).map_err(|e| format!("dns: {e}"))?
            };
            Ok(Op::Dns { luid, servers })
        }
        "time-sync" => want(0).map(|_| Op::TimeSync),
        "update-install" => want(0).map(|_| Op::UpdateInstall),
        "set-time-auto" => {
            want(1)?;
            Ok(Op::SetTimeAuto(on_off(rest[0])?))
        }
        "tz-auto" => {
            want(1)?;
            Ok(Op::TzAuto(on_off(rest[0])?))
        }
        "natural-scroll" => {
            want(1)?;
            Ok(Op::NaturalScroll(on_off(rest[0])?))
        }
        "privacy" => {
            want(2)?;
            let d = Device::parse(rest[0]).ok_or_else(|| format!("privacy: unknown device {:?}", rest[0]))?;
            let allow = match rest[1] {
                "allow" => true,
                "deny" => false,
                o => return Err(format!("privacy: expected allow or deny, got {o:?}")),
            };
            Ok(Op::Privacy(d, allow))
        }
        "explorer-policy" => {
            want(2)?;
            let v = match rest[0] {
                "control-center" => PolicyValue::ControlCenter,
                "notification-center" => PolicyValue::NotificationCenter,
                o => return Err(format!("explorer-policy: unknown policy {o:?}")),
            };
            let to = PolicyTo::ALL.iter().find(|t| t.1 == rest[1]).ok_or_else(|| format!("explorer-policy: expected on, zero or off, got {:?}", rest[1]))?;
            Ok(Op::ExplorerPolicy(v, to.0))
        }
        "perf-users" => {
            want(1)?;
            if !crate::system::perf::etw::valid_user_sid(rest[0]) {
                return Err(format!("perf-users: not a user SID {:?}", rest[0]));
            }
            Ok(Op::PerfUsers(rest[0].to_string()))
        }
        o => Err(format!("unknown verb {o:?}")),
    }
}

impl Op {
    /// Its command line after `--admin` (what `parse` reads back).
    pub fn args(&self) -> Vec<String> {
        let oo = |b: bool| if b { "on" } else { "off" }.to_string();
        match self {
            Op::Dns { luid, servers } => {
                let list = if servers.is_empty() { "auto".to_string() } else { servers.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(",") };
                vec!["dns".into(), luid.to_string(), list]
            }
            Op::TimeSync => vec!["time-sync".into()],
            Op::SetTimeAuto(b) => vec!["set-time-auto".into(), oo(*b)],
            Op::TzAuto(b) => vec!["tz-auto".into(), oo(*b)],
            Op::Privacy(d, a) => vec!["privacy".into(), d.arg().into(), if *a { "allow" } else { "deny" }.into()],
            Op::NaturalScroll(b) => vec!["natural-scroll".into(), oo(*b)],
            Op::UpdateInstall => vec!["update-install".into()],
            Op::ExplorerPolicy(v, to) => vec!["explorer-policy".into(), v.arg().into(), to.arg().into()],
            Op::PerfUsers(sid) => vec!["perf-users".into(), sid.clone()],
        }
    }

    /// It writes the caller's own HKCU (gets `--for`).
    fn per_user(&self) -> bool {
        matches!(self, Op::ExplorerPolicy(..))
    }

    pub fn key(&self) -> Key {
        match self {
            Op::Dns { .. } => Key::Dns,
            Op::TimeSync => Key::TimeSync,
            Op::SetTimeAuto(_) => Key::TimeAuto,
            Op::TzAuto(_) => Key::TzAuto,
            Op::Privacy(d, _) => Key::Privacy(*d),
            Op::NaturalScroll(_) => Key::NaturalScroll,
            Op::UpdateInstall => Key::Update,
            Op::ExplorerPolicy(..) => Key::ExplorerPolicy,
            Op::PerfUsers(_) => Key::PerfUsers,
        }
    }
}

// ---------------------------------------------------------------- the elevated side

/// `aroot --admin …`: run one operation, log it, return the exit code.
pub fn cli(args: &[String]) -> i32 {
    let checked = split_for(args).and_then(|(rest, who)| {
        let a: Vec<&str> = rest.iter().map(|s| s.as_str()).collect();
        parse(&a).map(|op| (op, who))
    });
    let (op, who) = match checked {
        Ok(v) => v,
        Err(e) => {
            log(&format!("admin: refused ({e})"));
            return EXIT_BAD_ARGS as i32;
        }
    };
    let line = op.args().join(" ");
    if !elevated() {
        log(&format!("admin: {line}: not running as administrator"));
        return EXIT_NOT_ADMIN as i32;
    }
    if let Some((sid, dir)) = who {
        if let Err(e) = set_for(&sid, &dir) {
            log(&format!("admin: {line}: refused ({e})"));
            return EXIT_BAD_ARGS as i32;
        }
    }
    let r = run(&op);
    match &r {
        Ok(code) => log(&format!("admin: {line}: done (exit {code:#x})")),
        Err(e) => log(&format!("admin: {line}: failed: {e}")),
    }
    r.unwrap_or(EXIT_FAILED) as i32
}

fn elevated() -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).is_err() {
            return false;
        }
        let mut e = TOKEN_ELEVATION::default();
        let mut n = 0u32;
        let ok = GetTokenInformation(tok, TokenElevation, Some(&mut e as *mut _ as *mut _), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut n).is_ok();
        let _ = CloseHandle(tok);
        ok && e.TokenIsElevated != 0
    }
}

fn run(op: &Op) -> Result<u32, String> {
    match op {
        Op::Dns { luid, servers } => set_dns(*luid, servers).map(|_| EXIT_OK),
        Op::TimeSync => {
            start_time_service()?;
            w32tm(&["/resync"]).map(|_| EXIT_OK)
        }
        Op::SetTimeAuto(on) => {
            reg_set_sz("SYSTEM\\CurrentControlSet\\Services\\W32Time\\Parameters", "Type", if *on { "NTP" } else { "NoSync" })?;
            if *on {
                start_time_service()?;
                let _ = w32tm(&["/config", "/update"]);
                let _ = w32tm(&["/resync"]);
            } else {
                let _ = w32tm(&["/config", "/update"]);
            }
            Ok(EXIT_OK)
        }
        Op::TzAuto(on) => reg_set_dword("SYSTEM\\CurrentControlSet\\Services\\tzautoupdate", "Start", if *on { 3 } else { 4 }).map(|_| EXIT_OK),
        Op::Privacy(d, allow) => {
            let key = format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\{}", d.store());
            reg_set_sz(&key, "Value", if *allow { "Allow" } else { "Deny" }).map(|_| EXIT_OK)
        }
        Op::NaturalScroll(on) => {
            let n = crate::system::prefs::hid_mice(true, |key| unsafe {
                use windows::Win32::System::Registry::*;
                let v: u32 = *on as u32;
                RegSetValueExW(key, windows::core::w!("FlipFlopWheel"), None, REG_DWORD, Some(&v.to_le_bytes())) == windows::Win32::Foundation::ERROR_SUCCESS
            });
            if n == 0 {
                Err("no mouse that supports it".into())
            } else {
                log(&format!("admin: natural-scroll: {n} mouse/mice"));
                Ok(EXIT_OK)
            }
        }
        Op::UpdateInstall => install_updates(),
        Op::PerfUsers(sid) => crate::system::perf::etw::add_to_group(sid).map(|_| EXIT_OK),
        Op::ExplorerPolicy(v, to) => {
            // The caller's own HKCU: this process's, or `HKEY_USERS\<SID>` when UAC ran it as
            // another account (`for_user`).
            let e = crate::system::look::entry_for_policy(v.value(), to.data());
            if crate::system::reg::write_in(hkcu(), &e.key, &e.name, &e.data) {
                Ok(EXIT_OK)
            } else {
                Err(format!("{} could not be written", v.value()))
            }
        }
    }
}

/// Run `op` elevated and wait (one UAC prompt). For callers already off the UI thread or
/// where a short wait is fine; `start` is the asynchronous form. True = done.
pub fn run_now(op: &Op) -> bool {
    let d = run_elevated(op);
    log(&format!("admin: {} → {d:?}", op.args().join(" ")));
    matches!(d, Done::Ok)
}

fn reg_set_sz(sub: &str, name: &str, v: &str) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::*;
    let data: Vec<u8> = crate::util::wide(v).iter().flat_map(|c| c.to_le_bytes()).collect();
    let r = unsafe { RegSetKeyValueW(HKEY_LOCAL_MACHINE, &HSTRING::from(sub), &HSTRING::from(name), REG_SZ.0, Some(data.as_ptr() as *const _), data.len() as u32) };
    if r.is_ok() {
        Ok(())
    } else {
        Err(format!("registry {name}: {}", r.0))
    }
}

fn reg_set_dword(sub: &str, name: &str, v: u32) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::*;
    let r = unsafe { RegSetKeyValueW(HKEY_LOCAL_MACHINE, &HSTRING::from(sub), &HSTRING::from(name), REG_DWORD.0, Some(&v as *const u32 as *const _), 4) };
    if r.is_ok() {
        Ok(())
    } else {
        Err(format!("registry {name}: {}", r.0))
    }
}

fn set_dns(luid: u64, servers: &[IpAddr]) -> Result<(), String> {
    use windows::core::{GUID, PWSTR};
    use windows::Win32::NetworkManagement::IpHelper::*;
    use windows::Win32::NetworkManagement::Ndis::NET_LUID_LH;
    let l = NET_LUID_LH { Value: luid };
    let mut guid = GUID::zeroed();
    let r = unsafe { ConvertInterfaceLuidToGuid(&l, &mut guid) };
    if r.0 != 0 {
        return Err(format!("no interface with this LUID ({})", r.0));
    }
    for v6 in [false, true] {
        let list: Vec<String> = servers.iter().filter(|s| s.is_ipv6() == v6).map(|s| s.to_string()).collect();
        let mut text = crate::util::wide(&list.join(","));
        let s = DNS_INTERFACE_SETTINGS { Version: DNS_INTERFACE_SETTINGS_VERSION1, Flags: DNS_SETTING_NAMESERVER as u64 | if v6 { DNS_SETTING_IPV6 as u64 } else { 0 }, NameServer: PWSTR(text.as_mut_ptr()), ..Default::default() };
        let r = unsafe { SetInterfaceDnsSettings(guid, &s) };
        if r.0 != 0 {
            return Err(format!("SetInterfaceDnsSettings ({}): {}", if v6 { "IPv6" } else { "IPv4" }, r.0));
        }
    }
    Ok(())
}

/// `%SystemRoot%\System32\w32tm.exe` with fixed arguments, no window.
fn w32tm(args: &[&str]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let mut buf = [0u16; 260];
    let n = unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return Err("no system folder".into());
    }
    let exe = std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n])).join("w32tm.exe");
    let st = std::process::Command::new(exe).args(args).creation_flags(0x0800_0000).status().map_err(|e| format!("w32tm: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("w32tm {}: exit {:?}", args.join(" "), st.code()))
    }
}

/// The Windows Time service running (it may be set to start on demand only).
fn start_time_service() -> Result<(), String> {
    use windows::core::{w, PCWSTR};
    use windows::Win32::System::Services::*;
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).map_err(|e| format!("service manager: {e}"))?;
        let r = (|| {
            let svc = OpenServiceW(scm, w!("w32time"), SERVICE_START | SERVICE_QUERY_STATUS).map_err(|e| format!("w32time: {e}"))?;
            let started = StartServiceW(svc, None);
            if let Err(e) = &started {
                if e.code() != windows::Win32::Foundation::ERROR_SERVICE_ALREADY_RUNNING.to_hresult() {
                    let _ = CloseServiceHandle(svc);
                    return Err(format!("w32time start: {e}"));
                }
            }
            // Up to five seconds for it to come up.
            for _ in 0..25 {
                let mut st = SERVICE_STATUS::default();
                if QueryServiceStatus(svc, &mut st).is_ok() && st.dwCurrentState == SERVICE_RUNNING {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            let _ = CloseServiceHandle(svc);
            Ok(())
        })();
        let _ = CloseServiceHandle(scm);
        r
    }
}

/// Windows Update Agent: every pending software update that needs no input of its own.
fn install_updates() -> Result<u32, String> {
    use windows::core::BSTR;
    use windows::Win32::System::Com::*;
    use windows::Win32::System::UpdateAgent::*;
    let f = |w: &'static str| move |e: windows::core::Error| format!("{w}: {e}");
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let session: IUpdateSession = CoCreateInstance(&UpdateSession, None, CLSCTX_INPROC_SERVER).map_err(f("update session"))?;
        let _ = session.SetClientApplicationID(&BSTR::from("Aroot"));
        let found = session.CreateUpdateSearcher().map_err(f("searcher"))?.Search(&BSTR::from("IsInstalled=0 and Type='Software' and IsHidden=0")).map_err(f("search"))?.Updates().map_err(f("updates"))?;
        let todo: IUpdateCollection = CoCreateInstance(&UpdateCollection, None, CLSCTX_INPROC_SERVER).map_err(f("collection"))?;
        for i in 0..found.Count().unwrap_or(0) {
            let Ok(u) = found.get_Item(i) else { continue };
            if u.InstallationBehavior().and_then(|b| b.CanRequestUserInput()).is_ok_and(|v| v.0 != 0) {
                continue;
            }
            if u.EulaAccepted().is_ok_and(|v| v.0 == 0) {
                let _ = u.AcceptEula();
            }
            let _ = todo.Add(&u);
        }
        let n = todo.Count().unwrap_or(0);
        log(&format!("admin: update-install: {n} update(s) to install"));
        if n == 0 {
            return Ok(UPDATES);
        }
        let dl = session.CreateUpdateDownloader().map_err(f("downloader"))?;
        dl.SetUpdates(&todo).map_err(f("downloader"))?;
        dl.Download().map_err(f("download"))?;
        let inst = session.CreateUpdateInstaller().map_err(f("installer"))?;
        inst.SetUpdates(&todo).map_err(f("installer"))?;
        let res = inst.Install().map_err(f("install"))?;
        let mut ok = 0u32;
        for i in 0..n {
            if let Ok(r) = res.GetUpdateResult(i).and_then(|r| r.ResultCode()) {
                if r == orcSucceeded || r == orcSucceededWithErrors {
                    ok += 1;
                }
            }
        }
        let reboot = res.RebootRequired().is_ok_and(|v| v.0 != 0);
        if ok == 0 {
            return Err(format!("none of {n} update(s) installed"));
        }
        Ok(UPDATES | if reboot { REBOOT } else { 0 } | ok.min(0x7FFF))
    }
}

// ---------------------------------------------------------------- the UI side

/// How a padlock action ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Done {
    Ok,
    /// Updates installed, and whether a restart finishes them.
    Updates { count: u32, reboot: bool },
    /// The UAC prompt was declined (ShellExecuteExW: ERROR_CANCELLED, 1223).
    Cancelled,
    /// The helper's exit code (or the Windows error that kept it from starting).
    Failed(u32),
}

impl Done {
    pub fn from_exit(code: u32) -> Done {
        if code == EXIT_OK {
            Done::Ok
        } else if code & UPDATES != 0 && code & !(UPDATES | REBOOT | 0x7FFF) == 0 {
            Done::Updates { count: code & 0x7FFF, reboot: code & REBOOT != 0 }
        } else {
            Done::Failed(code)
        }
    }

    /// The row's quiet note (None = nothing to say).
    pub fn note(self) -> Option<String> {
        match self {
            Done::Ok => None,
            Done::Updates { count: 0, .. } => Some("No updates to install".into()),
            Done::Updates { count, reboot } => Some(format!("{count} update{} installed{}", if count == 1 { "" } else { "s" }, if reboot { " · Restart to finish" } else { "" })),
            Done::Cancelled => Some("Not changed: administrator permission was declined".into()),
            Done::Failed(EXIT_BAD_ARGS) => Some("Not changed: Aroot couldn’t use these values".into()),
            Done::Failed(_) => Some("Couldn’t change this setting".into()),
        }
    }
}

static DONE: std::sync::Mutex<Vec<(Key, Done)>> = std::sync::Mutex::new(Vec::new());

/// Finished padlock actions since the last call.
pub fn take_done() -> Vec<(Key, Done)> {
    std::mem::take(&mut *DONE.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Run `op` elevated on a worker: one UAC prompt, a blocking wait for the helper (no polling),
/// then `msg` is posted to `to` and `take_done` has the result.
pub fn start(op: Op, to: windows::Win32::Foundation::HWND, msg: u32) -> bool {
    let to = to.0 as isize;
    let key = op.key();
    crate::system::spawn_com("aroot-admin", true, move || {
        let d = run_elevated(&op);
        log(&format!("admin: {} → {d:?}", op.args().join(" ")));
        DONE.lock().unwrap_or_else(|e| e.into_inner()).push((key, d));
        unsafe {
            use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(HWND(to as *mut _)), msg, WPARAM(0), LPARAM(0));
        }
    })
    .is_ok()
}

fn run_elevated(op: &Op) -> Done {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    let Ok(exe) = std::env::current_exe() else { return Done::Failed(EXIT_FAILED) };
    // Every argument is a fixed word, a number or a validated address list: no quoting needed.
    // Only the `--for` folder may hold spaces (it never holds a quote or ends in a backslash).
    let mut args = vec!["--admin".to_string()];
    args.extend(op.args());
    if op.per_user() {
        args.extend(for_args());
    }
    let params = args.iter().map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.clone() }).collect::<Vec<_>>().join(" ");
    let (file, params) = (HSTRING::from(exe.as_os_str()), HSTRING::from(params));
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: 0,
        ..Default::default()
    };
    unsafe {
        if let Err(e) = ShellExecuteExW(&mut sei) {
            return if e.code() == windows::Win32::Foundation::ERROR_CANCELLED.to_hresult() { Done::Cancelled } else { Done::Failed(e.code().0 as u32) };
        }
        if sei.hProcess.is_invalid() {
            return Done::Failed(EXIT_FAILED);
        }
        WaitForSingleObject(sei.hProcess, INFINITE);
        let mut code = EXIT_FAILED;
        let _ = GetExitCodeProcess(sei.hProcess, &mut code);
        let _ = CloseHandle(sei.hProcess);
        Done::from_exit(code)
    }
}

// ---------------------------------------------------------------- for another account

/// The account an elevated run works for when UAC ran it as another account (a standard user
/// approving with an administrator's password): per-user values go to `HKEY_USERS\<sid>` and
/// backups into the user's Aroot folder, never into the administrator's own.
pub(crate) struct ForUser {
    pub sid: String,
    /// `HKEY_USERS\<sid>`, open for the rest of the run.
    hive: isize,
    /// The user's Aroot folder (checked, canonical).
    pub dir: std::path::PathBuf,
}

static FOR: std::sync::OnceLock<ForUser> = std::sync::OnceLock::new();

/// Set by `set_for` when the caller is another account (None: this process's own account).
pub(crate) fn for_user() -> Option<&'static ForUser> {
    FOR.get()
}

/// The caller's HKCU: its hive under `HKEY_USERS` for another account, else `HKEY_CURRENT_USER`.
pub(crate) fn hkcu() -> windows::Win32::System::Registry::HKEY {
    for_user().map(|u| windows::Win32::System::Registry::HKEY(u.hive as *mut _)).unwrap_or(windows::Win32::System::Registry::HKEY_CURRENT_USER)
}

/// The caller's Aroot folder (`config::dir` for this process's own account).
pub(crate) fn user_dir() -> std::path::PathBuf {
    for_user().map(|u| u.dir.clone()).unwrap_or_else(crate::config::dir)
}

/// The UI side: `--for <SID> <Aroot folder>` for an elevated command line. Empty when the SID is
/// unknown or the folder can't be passed as one argument (the helper then uses its own account).
pub(crate) fn for_args() -> Vec<String> {
    let Some(sid) = crate::system::perf::etw::user_sid() else { return Vec::new() };
    let dir = crate::config::dir().to_string_lossy().into_owned();
    if dir.is_empty() || dir.contains('"') || dir.ends_with('\\') {
        return Vec::new();
    }
    vec!["--for".into(), sid, dir]
}

/// `--for`'s SID and folder, as given.
pub(crate) type ForArgs = (String, String);

/// The elevated side, before anything else: `args` without `--for <SID> <folder>`, and those two
/// (format checked only; `set_for` checks the rest once elevated).
pub(crate) fn split_for(args: &[String]) -> Result<(Vec<String>, Option<ForArgs>), String> {
    let Some(i) = args.iter().position(|a| a == "--for") else { return Ok((args.to_vec(), None)) };
    let (Some(sid), Some(dir)) = (args.get(i + 1), args.get(i + 2)) else { return Err("--for: expected <SID> <folder>".into()) };
    if !crate::system::perf::etw::valid_user_sid(sid) {
        return Err(format!("--for: not a user SID {sid:?}"));
    }
    let who = (sid.clone(), dir.clone());
    let mut rest = args.to_vec();
    rest.drain(i..i + 3);
    if rest.iter().any(|a| a == "--for") {
        return Err("--for given twice".into());
    }
    Ok((rest, Some(who)))
}

/// Check the account and folder `--for` named and, when it is not this process's own account,
/// work for it from now on. Strict: its hive must be loaded (it is signed in), and the folder
/// must be an existing, plain (no link) folder named `aroot` in that account's roaming AppData,
/// owned by that account. Err = refuse the whole run.
pub(crate) fn set_for(sid: &str, dir: &str) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::*;
    if !crate::system::perf::etw::valid_user_sid(sid) {
        return Err(format!("--for: not a user SID {sid:?}"));
    }
    let own = crate::system::perf::etw::user_sid().ok_or("--for: this process's account is unknown")?;
    if own.eq_ignore_ascii_case(sid) {
        return Ok(());
    }
    let mut h = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_USERS, &HSTRING::from(sid), None, KEY_READ | KEY_WRITE, &mut h) } != ERROR_SUCCESS {
        return Err(format!("--for: {sid} is not signed in"));
    }
    match check_user_dir(sid, h, std::path::Path::new(dir)) {
        Ok(dir) => {
            log(&format!("admin: working for {sid} (UAC ran this as {own}), folder {}", dir.display()));
            let _ = FOR.set(ForUser { sid: sid.into(), hive: h.0 as isize, dir });
            Ok(())
        }
        Err(e) => {
            let _ = unsafe { RegCloseKey(h) };
            Err(e)
        }
    }
}

fn check_user_dir(sid: &str, hive: windows::Win32::System::Registry::HKEY, dir: &std::path::Path) -> Result<std::path::PathBuf, String> {
    use std::os::windows::fs::MetadataExt;
    use std::path::{Component, PathBuf};
    use crate::system::reg::{read_exact_in, Data};
    let bad = |why: &str| Err(format!("--for: {} {why}", dir.display()));
    if !dir.is_absolute() || dir.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return bad("is not a plain absolute path");
    }
    if !dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("aroot")) {
        return bad("is not an Aroot folder");
    }
    let Ok(md) = std::fs::symlink_metadata(dir) else { return bad("does not exist") };
    // 0x400 = FILE_ATTRIBUTE_REPARSE_POINT (a link or junction).
    if !md.is_dir() || md.file_attributes() & 0x400 != 0 {
        return bad("is not a plain folder");
    }
    let Ok(real) = std::fs::canonicalize(dir) else { return bad("can't be resolved") };
    // That account's roaming AppData: its own shell folder, and its profile's default.
    let mut homes: Vec<PathBuf> = Vec::new();
    if let Ok(Data::Sz(s)) = read_exact_in(hive, "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Shell Folders", "AppData") {
        homes.push(PathBuf::from(s));
    }
    let list = format!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ProfileList\\{sid}");
    if let Ok(Data::Sz(s) | Data::ExpandSz(s)) = read_exact_in(windows::Win32::System::Registry::HKEY_LOCAL_MACHINE, &list, "ProfileImagePath") {
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let p = s.replace("%SystemDrive%", &drive).replace("%SYSTEMDRIVE%", &drive);
        if !p.contains('%') {
            homes.push(PathBuf::from(p).join("AppData").join("Roaming"));
        }
    }
    let same = |a: &std::path::Path| a.to_string_lossy().to_lowercase() == real.to_string_lossy().to_lowercase();
    if !homes.iter().any(|h| std::fs::canonicalize(h.join("aroot")).is_ok_and(|c| same(&c))) {
        return bad("is not that account's Aroot folder");
    }
    if owner_sid(&real).is_none_or(|o| !o.eq_ignore_ascii_case(sid)) {
        return bad("is not owned by that account");
    }
    Ok(real)
}

/// A file or folder's owner as a SID string.
fn owner_sid(p: &std::path::Path) -> Option<String> {
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HLOCAL};
    use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
    unsafe {
        let mut owner = PSID::default();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        if GetNamedSecurityInfoW(&HSTRING::from(p.as_os_str()), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, Some(&mut owner), None, None, None, &mut sd) != ERROR_SUCCESS {
            return None;
        }
        let mut s = PWSTR::null();
        let out = if !owner.is_invalid() && ConvertSidToStringSidW(owner, &mut s).is_ok() {
            let t = s.to_string().ok();
            let _ = LocalFree(Some(HLOCAL(s.0 as *mut _)));
            t
        } else {
            None
        };
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Op, String> {
        let v: Vec<&str> = s.split(' ').filter(|x| !x.is_empty()).collect();
        parse(&v)
    }

    #[test]
    fn accepts_the_fixed_verbs() {
        assert_eq!(p("time-sync"), Ok(Op::TimeSync));
        assert_eq!(p("update-install"), Ok(Op::UpdateInstall));
        assert_eq!(p("set-time-auto on"), Ok(Op::SetTimeAuto(true)));
        assert_eq!(p("set-time-auto off"), Ok(Op::SetTimeAuto(false)));
        assert_eq!(p("tz-auto on"), Ok(Op::TzAuto(true)));
        assert_eq!(p("natural-scroll off"), Ok(Op::NaturalScroll(false)));
        assert_eq!(p("explorer-policy control-center on"), Ok(Op::ExplorerPolicy(PolicyValue::ControlCenter, PolicyTo::One)));
        assert_eq!(p("explorer-policy notification-center off"), Ok(Op::ExplorerPolicy(PolicyValue::NotificationCenter, PolicyTo::Gone)));
        for (to, _) in PolicyTo::ALL {
            let op = Op::ExplorerPolicy(PolicyValue::ControlCenter, to);
            assert_eq!(p(&op.args().join(" ")), Ok(op));
            assert_eq!(PolicyTo::from_data(&to.data()), Some(to));
        }
        assert_eq!(PolicyTo::from_data(&crate::system::reg::Data::Dword(5)), None);
        assert_eq!(p("perf-users S-1-5-21-1-2-3-1001"), Ok(Op::PerfUsers("S-1-5-21-1-2-3-1001".into())));
        assert!(p("perf-users S-1-5-32-544").is_err());
        assert!(p("explorer-policy NoWinKeys on").is_err());
        assert!(p("explorer-policy control-center 1").is_err());
        assert_eq!(p("privacy camera deny"), Ok(Op::Privacy(Device::Camera, false)));
        assert_eq!(p("privacy microphone allow"), Ok(Op::Privacy(Device::Microphone, true)));
        assert_eq!(p("privacy location allow"), Ok(Op::Privacy(Device::Location, true)));
        assert_eq!(p("dns 1689399632855040 auto"), Ok(Op::Dns { luid: 1689399632855040, servers: vec![] }));
        assert_eq!(p("dns 42 1.1.1.1,8.8.8.8"), Ok(Op::Dns { luid: 42, servers: vec!["1.1.1.1".parse().unwrap(), "8.8.8.8".parse().unwrap()] }));
        assert_eq!(p("dns 42 2606:4700:4700::1111,9.9.9.9"), Ok(Op::Dns { luid: 42, servers: vec!["2606:4700:4700::1111".parse().unwrap(), "9.9.9.9".parse().unwrap()] }));
    }

    #[test]
    fn rejects_everything_else() {
        for bad in [
            "",
            "reg-set HKLM\\x 1",
            "TIME-SYNC",
            "time-sync now",
            "update-install all",
            "set-time-auto",
            "set-time-auto yes",
            "set-time-auto On",
            "set-time-auto on off",
            "tz-auto 1",
            "natural-scroll true",
            "privacy",
            "privacy camera",
            "privacy contacts deny",
            "privacy camera block",
            "privacy camera deny now",
            "dns",
            "dns 42",
            "dns 0 auto",
            "dns -1 auto",
            "dns +42 auto",
            "dns 0x2a auto",
            "dns 99999999999999999999999 auto",
            "dns 42 automatic",
            "dns 42 ",
            "dns 42 1.1.1",
            "dns 42 1.1.1.1.1",
            "dns 42 256.1.1.1",
            "dns 42 01.1.1.1",
            "dns 42 0.0.0.0",
            "dns 42 255.255.255.255",
            "dns 42 224.0.0.1",
            "dns 42 ::",
            "dns 42 ff02::1",
            "dns 42 fe80::1%12",
            "dns 42 1.1.1.1:53",
            "dns 42 dns.google",
            "dns 42 1.1.1.1;calc",
            "dns 42 1.1.1.1,1.1.1.1",
            "dns 42 1.1.1.1,8.8.8.8,9.9.9.9,1.0.0.1,8.8.4.4",
            "dns 42 \"1.1.1.1\"",
            "dns 42 1.1.1.1 extra",
            "--admin time-sync",
            "C:\\Windows\\System32\\cmd.exe",
        ] {
            assert!(p(bad).is_err(), "accepted {bad:?}");
        }
        assert!(parse(&["dns", "42", "1.1.1.1 8.8.8.8"]).is_err());
        assert!(parse(&["privacy", "camera ", "deny"]).is_err());
    }

    #[test]
    fn round_trips() {
        let ops = [
            Op::TimeSync,
            Op::UpdateInstall,
            Op::SetTimeAuto(false),
            Op::TzAuto(true),
            Op::NaturalScroll(true),
            Op::Privacy(Device::Location, false),
            Op::Dns { luid: 7, servers: vec![] },
            Op::Dns { luid: u64::MAX, servers: vec!["9.9.9.9".parse().unwrap(), "2620:fe::fe".parse().unwrap()] },
        ];
        for op in ops {
            let a = op.args();
            let v: Vec<&str> = a.iter().map(|s| s.as_str()).collect();
            assert_eq!(parse(&v), Ok(op));
        }
    }

    #[test]
    fn typed_server_lists() {
        assert_eq!(parse_servers("1.1.1.1, 8.8.8.8").map(|v| v.len()), Ok(2));
        assert_eq!(parse_servers(" 9.9.9.9 ").map(|v| v.len()), Ok(1));
        assert!(parse_servers("").is_err());
        assert!(parse_servers(" , ").is_err());
        assert!(parse_servers("1.1.1.1 router").is_err());
    }

    #[test]
    fn for_is_taken_out_and_checked() {
        let v = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        let (rest, who) = split_for(&v("explorer-policy control-center on --for S-1-5-21-1-2-3-1001 C:\\Users\\x\\AppData\\Roaming\\aroot")).unwrap();
        assert_eq!(rest, v("explorer-policy control-center on"));
        assert_eq!(who, Some(("S-1-5-21-1-2-3-1001".into(), "C:\\Users\\x\\AppData\\Roaming\\aroot".into())));
        assert_eq!(split_for(&v("time-sync")).unwrap(), (v("time-sync"), None));
        assert!(split_for(&v("time-sync --for S-1-5-21-1-2-3-1001")).is_err());
        assert!(split_for(&v("time-sync --for S-1-5-32-544 C:\\x\\aroot")).is_err());
        assert!(split_for(&v("time-sync --for S-1-5-21-1-2-3-1001 a --for S-1-5-21-1-2-3-1001 b")).is_err());
        // This process's own account: nothing changes.
        let me = crate::system::perf::etw::user_sid().unwrap();
        assert!(set_for(&me, "anything").is_ok());
        assert!(for_user().is_none());
        // A folder that isn't that account's is refused.
        let tmp = std::env::temp_dir();
        assert!(check_user_dir(&me, windows::Win32::System::Registry::HKEY_CURRENT_USER, &tmp).is_err());
    }

    #[test]
    fn exit_codes() {
        assert_eq!(Done::from_exit(0), Done::Ok);
        assert_eq!(Done::from_exit(UPDATES | 3), Done::Updates { count: 3, reboot: false });
        assert_eq!(Done::from_exit(UPDATES | REBOOT | 1), Done::Updates { count: 1, reboot: true });
        assert_eq!(Done::from_exit(EXIT_BAD_ARGS), Done::Failed(2));
        assert_eq!(Done::from_exit(0xC000_0005), Done::Failed(0xC000_0005));
        assert!(Done::Cancelled.note().is_some_and(|n| n.contains("declined")));
    }
}
