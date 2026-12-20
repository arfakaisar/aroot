//! The startup runner (shell mode only): without Explorer nobody starts the user's login items.
//! Once per logon (not when Aroot restarts) it starts, a few seconds after Aroot is ready:
//!  - HKLM and HKCU `...\CurrentVersion\Run`, HKLM `WOW6432Node\...\Run`;
//!  - HKCU `RunOnce` (each value is deleted before it runs, as Explorer does; HKLM `RunOnce` is
//!    skipped: a user can't delete it, so it would run at every logon);
//!  - the user's and the common Startup folders.
//!
//! Items switched off in Task Manager's "Startup apps" (`Explorer\StartupApproved\Run`, `Run32`,
//! `StartupFolder`, in HKCU or HKLM: odd first byte = off) are skipped, and so is anything whose
//! program is on the games list (by exe name; no process is opened) and Aroot itself.
//!
//! Each item starts with `ShellExecuteExW` from a background-mode thread, 400 ms apart; no
//! handle to the started process is kept. The thread ends when the list is done.

use std::collections::HashSet;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::util::{from_wide, log};

const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN32: &str = "Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_ONCE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce";
const APPROVED: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\";

/// Where a startup item comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    HklmRun,
    HklmRun32,
    HkcuRun,
    HkcuRunOnce,
    UserStartup,
    CommonStartup,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::HklmRun => "HKLM Run",
            Source::HklmRun32 => "HKLM Run (32-bit)",
            Source::HkcuRun => "HKCU Run",
            Source::HkcuRunOnce => "HKCU RunOnce",
            Source::UserStartup => "Startup folder",
            Source::CommonStartup => "Common Startup folder",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub source: Source,
    /// The registry value name or the file name (what StartupApproved is keyed by).
    pub name: String,
    pub file: String,
    pub args: String,
    /// Switched off in Task Manager (StartupApproved).
    pub disabled: bool,
    /// Never started: a listed game, or Aroot itself.
    pub skip: Option<&'static str>,
}

impl Item {
    pub fn will_run(&self) -> bool {
        !self.disabled && self.skip.is_none()
    }
}

// ---------------------------------------------------------------- parsing (pure)

/// A StartupApproved value: the first byte is odd when the item is switched off (Task Manager
/// writes 02 / 06 for on, 03 / 07 for off). No data = on.
pub fn approved_disabled(data: &[u8]) -> bool {
    data.first().is_some_and(|b| b & 1 == 1)
}

/// The names (lowercase) a StartupApproved key switches off.
pub fn disabled_names(values: &[(String, Vec<u8>)]) -> HashSet<String> {
    values.iter().filter(|(_, d)| approved_disabled(d)).map(|(n, _)| n.to_lowercase()).collect()
}

/// A Run command split into program and arguments: `"C:\a b\x.exe" -y`, `C:\a b\x.exe -y`
/// (unquoted, up to ".exe"), or the first word.
pub fn split_command(cmd: &str) -> (String, String) {
    let cmd = cmd.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        return match rest.find('"') {
            Some(i) => (rest[..i].trim().to_string(), rest[i + 1..].trim().to_string()),
            None => (rest.trim().to_string(), String::new()),
        };
    }
    // ASCII lowering keeps byte positions valid in `cmd`.
    // The first ".exe" that ends a word ("C:\my.exes\tool.exe" ends at tool.exe).
    let lower = cmd.to_ascii_lowercase();
    for (i, _) in lower.match_indices(".exe") {
        let end = i + 4;
        if cmd[end..].chars().next().is_none_or(|c| c.is_whitespace()) {
            return (cmd[..end].trim().to_string(), cmd[end..].trim().to_string());
        }
    }
    match cmd.split_once(char::is_whitespace) {
        Some((a, b)) => (a.to_string(), b.trim().to_string()),
        None => (cmd.to_string(), String::new()),
    }
}

/// `%VAR%`s expanded (REG_EXPAND_SZ values); unknown ones stay as written.
pub fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(a) = rest.find('%') {
        let Some(len) = rest[a + 1..].find('%') else { break };
        let var = &rest[a + 1..a + 1 + len];
        out.push_str(&rest[..a]);
        match std::env::var(var) {
            Ok(v) if !var.is_empty() => out.push_str(&v),
            _ => out.push_str(&rest[a..a + len + 2]),
        }
        rest = &rest[a + len + 2..];
    }
    out.push_str(rest);
    out
}

/// Lowercase file name of a path.
fn exe_of(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or("").trim().to_lowercase()
}

/// Why an item must never start (pure: unit tested): a listed game, or Aroot itself (Winlogon
/// already started it).
pub fn skip_reason(program: &str, protect: &dyn Fn(&str) -> bool) -> Option<&'static str> {
    let exe = exe_of(program);
    if exe == "aroot.exe" {
        Some("Aroot itself")
    } else if !exe.is_empty() && protect(&exe) {
        Some("on the games list")
    } else {
        None
    }
}

// ---------------------------------------------------------------- reading

/// Every value of a key: (name, type, data).
fn reg_values(root: HKEY, path: &str) -> Vec<(String, u32, Vec<u8>)> {
    let mut out = Vec::new();
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(root, &HSTRING::from(path), None, KEY_READ, &mut key) != ERROR_SUCCESS {
            return out;
        }
        let mut name = vec![0u16; 256];
        let mut data = vec![0u8; 2048];
        let mut i = 0;
        loop {
            let mut nlen = name.len() as u32;
            let mut dlen = data.len() as u32;
            let mut ty = 0u32;
            let r = RegEnumValueW(key, i, Some(PWSTR(name.as_mut_ptr())), &mut nlen, None, Some(&mut ty), Some(data.as_mut_ptr()), Some(&mut dlen));
            if r == ERROR_MORE_DATA {
                if data.len() >= 1 << 20 {
                    i += 1;
                    continue;
                }
                name.resize(16384, 0);
                data.resize((dlen as usize).max(data.len() * 2).min(1 << 20), 0);
                continue;
            }
            if r != ERROR_SUCCESS {
                break;
            }
            i += 1;
            out.push((String::from_utf16_lossy(&name[..nlen as usize]), ty, data[..dlen as usize].to_vec()));
        }
        let _ = RegCloseKey(key);
    }
    out
}

fn reg_text(ty: u32, data: &[u8]) -> Option<String> {
    if ty != REG_SZ.0 && ty != REG_EXPAND_SZ.0 {
        return None;
    }
    let w: Vec<u16> = data.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
    let s = from_wide(&w);
    Some(if ty == REG_EXPAND_SZ.0 { expand_env(&s) } else { s })
}

/// What StartupApproved\<sub> switches off, in HKCU and HKLM together.
fn disabled_in(sub: &str) -> HashSet<String> {
    let path = format!("{APPROVED}{sub}");
    let mut set = HashSet::new();
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let v: Vec<(String, Vec<u8>)> = reg_values(root, &path).into_iter().filter(|(_, ty, _)| *ty == REG_BINARY.0).map(|(n, _, d)| (n, d)).collect();
        set.extend(disabled_names(&v));
    }
    set
}

/// The target of a .lnk (for the games check); COM must be up on this thread.
fn lnk_target(path: &std::path::Path) -> Option<String> {
    use windows::Win32::System::Com::*;
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        pf.Load(&HSTRING::from(path.as_os_str()), STGM_READ).ok()?;
        let mut buf = [0u16; 520];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let s = from_wide(&buf);
        (!s.is_empty()).then_some(s)
    }
}

fn folder_items(dir: &std::path::Path, source: Source, off: &HashSet<String>, protect: &dyn Fn(&str) -> bool, out: &mut Vec<Item>) {
    use std::os::windows::fs::MetadataExt;
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<_> = rd.flatten().collect();
    files.sort_by_key(|e| e.file_name());
    for e in files {
        let Ok(md) = e.metadata() else { continue };
        // Hidden or system files (desktop.ini) are not startup items.
        if md.is_dir() || md.file_attributes() & 0x6 != 0 {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        let file = path.to_string_lossy().into_owned();
        let target = if name.to_lowercase().ends_with(".lnk") { lnk_target(&path).unwrap_or_default() } else { file.clone() };
        let skip = skip_reason(&target, protect).or_else(|| skip_reason(&file, protect));
        out.push(Item { source, disabled: off.contains(&name.to_lowercase()), name, file, args: String::new(), skip });
    }
}

/// Every startup item and what the runner would do with it. Reads only.
pub fn collect(protect: &dyn Fn(&str) -> bool) -> Vec<Item> {
    let mut out = Vec::new();
    let run_off = disabled_in("Run");
    let run32_off = disabled_in("Run32");
    for (root, path, source, off) in [
        (HKEY_LOCAL_MACHINE, RUN, Source::HklmRun, &run_off),
        (HKEY_LOCAL_MACHINE, RUN32, Source::HklmRun32, &run32_off),
        (HKEY_CURRENT_USER, RUN, Source::HkcuRun, &run_off),
        (HKEY_CURRENT_USER, RUN_ONCE, Source::HkcuRunOnce, &run_off),
    ] {
        for (name, ty, data) in reg_values(root, path) {
            let Some(cmd) = reg_text(ty, &data) else { continue };
            if cmd.trim().is_empty() {
                continue;
            }
            let (file, args) = split_command(&cmd);
            // RunOnce names may start with '!' (delete after running) or '*' (safe mode too).
            let key = name.trim_start_matches(['!', '*']).to_lowercase();
            let disabled = source != Source::HkcuRunOnce && off.contains(&key);
            out.push(Item { source, skip: skip_reason(&file, protect), name, file, args, disabled });
        }
    }
    let folder_off = disabled_in("StartupFolder");
    if let Some(a) = std::env::var_os("APPDATA") {
        let d = std::path::Path::new(&a).join("Microsoft\\Windows\\Start Menu\\Programs\\Startup");
        folder_items(&d, Source::UserStartup, &folder_off, protect, &mut out);
    }
    if let Some(p) = std::env::var_os("ProgramData") {
        let d = std::path::Path::new(&p).join("Microsoft\\Windows\\Start Menu\\Programs\\Startup");
        folder_items(&d, Source::CommonStartup, &folder_off, protect, &mut out);
    }
    out
}

// ---------------------------------------------------------------- Login Items (Settings)

/// A login item as System Settings › General › Login Items lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct LoginItem {
    /// What the list shows (".lnk" dropped).
    pub label: String,
    /// The registry value name or file name (what StartupApproved is keyed by).
    pub name: String,
    pub source: Source,
    pub on: bool,
}

impl LoginItem {
    /// For this user only (HKCU or the user's Startup folder).
    pub fn user(&self) -> bool {
        matches!(self.source, Source::HkcuRun | Source::HkcuRunOnce | Source::UserStartup)
    }

    /// Aroot may switch it (HKCU StartupApproved, no administrator). RunOnce items run once and
    /// are gone; HKLM and common-folder items need an administrator (Task Manager).
    pub fn toggleable(&self) -> bool {
        approved_sub(self.source).is_some()
    }
}

/// The HKCU StartupApproved key that switches items of `source`.
fn approved_sub(source: Source) -> Option<&'static str> {
    match source {
        Source::HkcuRun => Some("Run"),
        Source::UserStartup => Some("StartupFolder"),
        _ => None,
    }
}

/// Every login item (reads only; nothing is started).
pub fn login_items() -> Vec<LoginItem> {
    collect(&|_| false)
        .into_iter()
        .map(|i| LoginItem { label: i.name.trim_end_matches(".lnk").to_string(), on: !i.disabled, source: i.source, name: i.name })
        .collect()
}

/// A StartupApproved value as Task Manager writes it: 02 (on) or 03 (off) in the first DWORD,
/// then a FILETIME (when it was switched off; zero when on).
pub fn approved_data(on: bool, filetime: u64) -> Vec<u8> {
    let mut d = vec![if on { 2 } else { 3 }, 0, 0, 0];
    d.extend_from_slice(&if on { 0 } else { filetime }.to_le_bytes());
    d
}

/// Switch a user login item on or off (HKCU StartupApproved, the format Task Manager uses).
pub fn set_login_item(item: &LoginItem, on: bool) -> std::result::Result<(), String> {
    let Some(sub) = approved_sub(item.source) else {
        return Err(format!("{} needs Task Manager (an administrator)", item.label));
    };
    let now = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    let ft = (now.dwHighDateTime as u64) << 32 | now.dwLowDateTime as u64;
    let e = crate::system::reg::Entry { key: format!("{APPROVED}{sub}"), name: item.name.clone(), data: crate::system::reg::Data::Binary(approved_data(on, ft)) };
    if crate::system::reg::write(&e) {
        log(&format!("login items: {} {}", item.label, if on { "on" } else { "off" }));
        Ok(())
    } else {
        Err(format!("{} could not be switched", item.label))
    }
}

// ---------------------------------------------------------------- once per logon

const VOLATILE: PCWSTR = w!("Software\\aroot\\Volatile");

/// Has the runner already run in this logon? (A volatile key: Windows drops it at sign-out.)
pub fn ran_this_logon() -> bool {
    let Some(id) = super::services::logon_id() else { return false };
    let mut v = 0u64;
    let mut len = 8u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, VOLATILE, w!("StartupLogon"), RRF_RT_REG_QWORD, None, Some(&mut v as *mut _ as *mut _), Some(&mut len)) };
    r == ERROR_SUCCESS && v == id
}

fn mark_ran() {
    let Some(id) = super::services::logon_id() else { return };
    unsafe {
        let mut key = HKEY::default();
        if RegCreateKeyExW(HKEY_CURRENT_USER, VOLATILE, None, PCWSTR::null(), REG_OPTION_VOLATILE, KEY_SET_VALUE, None, &mut key, None) == ERROR_SUCCESS {
            let b = id.to_le_bytes();
            let _ = RegSetValueExW(key, w!("StartupLogon"), None, REG_QWORD, Some(&b));
            let _ = RegCloseKey(key);
        }
    }
}

fn delete_run_once(name: &str) {
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(RUN_ONCE), &HSTRING::from(name));
    }
}

fn start(it: &Item) -> windows::core::Result<()> {
    let file = HSTRING::from(it.file.as_str());
    let args = HSTRING::from(it.args.as_str());
    // Programs start in their own folder (as Explorer does); shortcuts carry their own.
    let dir = std::path::Path::new(&it.file)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        .then(|| std::path::Path::new(&it.file).parent())
        .flatten()
        .filter(|d| d.is_absolute())
        .map(|d| HSTRING::from(d.as_os_str()));
    unsafe {
        let mut sei: SHELLEXECUTEINFOW = std::mem::zeroed();
        sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC;
        sei.lpFile = PCWSTR(file.as_ptr());
        sei.lpParameters = if it.args.is_empty() { PCWSTR::null() } else { PCWSTR(args.as_ptr()) };
        sei.lpDirectory = dir.as_ref().map(|d| PCWSTR(d.as_ptr())).unwrap_or(PCWSTR::null());
        sei.nShow = SW_SHOWNORMAL.0;
        ShellExecuteExW(&mut sei)
    }
}

/// Start the login items (shell mode, once per logon). `games`: the games list (`all`: the
/// config is unreadable, so nothing whose name could be a game is started: nothing at all).
pub fn run_at_logon(games: Vec<String>, all: bool) {
    if ran_this_logon() {
        log("startup items: already started in this logon");
        return;
    }
    mark_ran();
    let spawned = crate::system::spawn_com("aroot-startup", true, move || {
        unsafe {
            let _ = windows::Win32::System::Threading::SetThreadPriority(windows::Win32::System::Threading::GetCurrentThread(), windows::Win32::System::Threading::THREAD_MODE_BACKGROUND_BEGIN);
        }
        let protect = |n: &str| all || games.iter().any(|g| g == n);
        let items = collect(&protect);
        let mut started = 0;
        for it in &items {
            if !it.will_run() {
                log(&format!("startup items: skipped {} ({}: {})", it.name, it.source.label(), if it.disabled { "off in Task Manager" } else { it.skip.unwrap_or("") }));
                continue;
            }
            // RunOnce: deleted before it starts, as Windows does; a '!' name only once it has
            // started (a failed start keeps an installer's next step for the next logon).
            let once = it.source == Source::HkcuRunOnce;
            let after = once && it.name.trim_start_matches('*').starts_with('!');
            if once && !after {
                delete_run_once(&it.name);
            }
            match start(it) {
                Ok(()) => {
                    started += 1;
                    if after {
                        delete_run_once(&it.name);
                    }
                }
                Err(e) => log(&format!("startup items: could not start {} ({}): {e}", it.name, it.file)),
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        log(&format!("startup items: {started} of {} started", items.len()));
    });
    if spawned.is_err() {
        log("startup items: cannot start the runner thread");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_approval_reads_back() {
        assert!(!approved_disabled(&approved_data(true, 0x0102_0304_0506_0708)));
        assert!(approved_disabled(&approved_data(false, 1)));
        assert_eq!(approved_data(true, 99), vec![2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(approved_data(false, 1).len(), 12);
    }

    #[test]
    fn approved_values() {
        assert!(!approved_disabled(&[0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(!approved_disabled(&[0x06, 0, 0, 0]));
        assert!(approved_disabled(&[0x03, 0, 0, 0, 0x10, 0x2c, 0x51, 0x9f, 0x12, 0x5a, 0xd9, 0x01]));
        assert!(approved_disabled(&[0x07]));
        assert!(approved_disabled(&[0x01]));
        assert!(!approved_disabled(&[]));
    }

    #[test]
    fn disabled_names_are_lowercase_and_only_the_off_ones() {
        let v = vec![("OneDrive".to_string(), vec![0x02]), ("Steam".to_string(), vec![0x03, 1, 2]), ("Discord".to_string(), vec![0x07]), ("Empty".to_string(), vec![])];
        let off = disabled_names(&v);
        assert!(off.contains("steam") && off.contains("discord"));
        assert!(!off.contains("onedrive") && !off.contains("empty"));
        assert_eq!(off.len(), 2);
    }

    #[test]
    fn commands_split_into_program_and_arguments() {
        assert_eq!(split_command("\"C:\\Program Files\\App\\app.exe\" --tray"), ("C:\\Program Files\\App\\app.exe".into(), "--tray".into()));
        assert_eq!(split_command("C:\\Program Files\\App\\app.exe /background"), ("C:\\Program Files\\App\\app.exe".into(), "/background".into()));
        assert_eq!(split_command("C:\\x\\a.exe"), ("C:\\x\\a.exe".into(), String::new()));
        assert_eq!(split_command("rundll32.exe shell32.dll,Control_RunDLL"), ("rundll32.exe".into(), "shell32.dll,Control_RunDLL".into()));
        assert_eq!(split_command("\"C:\\a.exe\""), ("C:\\a.exe".into(), String::new()));
        assert_eq!(split_command("  notepad  file.txt "), ("notepad".into(), "file.txt".into()));
        // ".exe" inside a folder name is not the end of the program.
        assert_eq!(split_command("C:\\Program Files\\my.exes\\tool.exe -q"), ("C:\\Program Files\\my.exes\\tool.exe".into(), "-q".into()));
    }

    #[test]
    fn games_and_aroot_never_start() {
        let protect = |n: &str| n == "valorant.exe";
        assert_eq!(skip_reason("C:\\Riot\\VALORANT.exe", &protect), Some("on the games list"));
        assert_eq!(skip_reason("C:\\Users\\a\\AppData\\Local\\Programs\\aroot\\aroot.exe", &protect), Some("Aroot itself"));
        assert_eq!(skip_reason("C:\\Program Files\\App\\app.exe", &protect), None);
        assert_eq!(skip_reason("", &protect), None);
    }

    #[test]
    fn env_vars_expand() {
        std::env::set_var("AROOT_TEST_VAR", "X");
        assert_eq!(expand_env("%AROOT_TEST_VAR%\\a %NOPE_NOT_SET% %"), "X\\a %NOPE_NOT_SET% %");
    }
}
